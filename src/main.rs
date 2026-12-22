mod apps;
mod auth;
mod clients;
mod clock;
mod config;
mod date;
mod db;
mod error;
mod export;
mod input;
mod paper;
mod money;
#[cfg(test)]
mod tests;
mod ui;

use axum::extract::{Request, State};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use config::{Config, Logo};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

/// Shared by every request handler and background job.
pub struct Inner {
    pub config: Config,
    pub logo: Option<Logo>,
    pub db: db::Db,
    pub limiter: auth::LoginLimiter,
    pub hash_slots: Semaphore,
    pub dummy_hash: String,
}

pub type App = Arc<Inner>;

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub fn build_app(config: Config, logo: Option<Logo>) -> Result<App, String> {
    let db = db::Db::open(&config.server.data_file)?;
    db.write(|w| {
        auth::create_tables(w)
    })
    .map_err(|e| e.message)?;
    Ok(Arc::new(Inner {
        config,
        logo,
        db,
        limiter: Default::default(),
        hash_slots: Semaphore::new(4),
        dummy_hash: auth::dummy_hash(),
    }))
}

pub fn router(app: App) -> Router {
    Router::new()
        .route("/logo", get(logo))
        .route("/theme.css", get(ui::theme))
        .route("/assets/app.css", get(stylesheet))
        .merge(auth::routes())
        .merge(apps::routes(&app.config))
        .layer(axum::middleware::from_fn(refuse_other_sites))
        .layer(axum::middleware::map_response(security_headers))
        .with_state(app)
}

async fn stylesheet() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], include_str!("../assets/app.css"))
}

/// Browsers say where a request came from. Another site must not be able to
/// submit our forms on behalf of someone who is signed in here.
fn is_from_here(request: &Request) -> bool {
    let text = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
    match (text("sec-fetch-site"), text("origin")) {
        (Some(site), _) => matches!(site, "same-origin" | "none"),
        (None, Some(origin)) => origin.split_once("://").is_some_and(|(_, host)| Some(host) == text("host")),
        (None, None) => true, // not a browser
    }
}

async fn refuse_other_sites(request: Request, next: Next) -> Response {
    if request.method().is_safe() || is_from_here(&request) {
        return next.run(request).await;
    }
    error::AppError::new(StatusCode::FORBIDDEN, "Request refused: it came from another website").into_response()
}

async fn logo(State(app): State<App>) -> Response {
    match &app.logo {
        Some(logo) => (
            [
                (header::CONTENT_TYPE, logo.content_type),
                // An SVG can hold scripts; opened directly, this one can't run them.
                (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; sandbox"),
            ],
            logo.bytes.clone(),
        )
            .into_response(),
        None => error::AppError::not_found("Logo").into_response(),
    }
}

async fn security_headers(mut response: Response) -> Response {
    const HEADERS: [(HeaderName, &str); 5] = [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; img-src 'self'; style-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "same-origin"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    for (name, value) in HEADERS {
        response.headers_mut().entry(name).or_insert(HeaderValue::from_static(value));
    }
    response
}

/// Tidies up every hour.
pub fn start_jobs(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        let mut hourly = tokio::time::interval(Duration::from_secs(3600));
        loop {
            hourly.tick().await;
            if let Err(e) = auth::remove_expired_sessions(&app) {
                eprintln!("hourly cleanup failed: {}", e.message);
            }
        }
    });
}

async fn run() -> Result<(), String> {
    let path = std::env::args().nth(1).map_or_else(|| PathBuf::from("client.toml"), PathBuf::from);
    let (config, logo) = Config::load(&path)?;
    let address = config.server.address.clone();
    let app = build_app(config, logo)?;
    let listener = tokio::net::TcpListener::bind(&address).await.map_err(|e| format!("cannot use {address}: {e}"))?;
    start_jobs(&app);
    println!("{} is running at http://{address}", app.config.client.name);
    axum::serve(listener, router(app))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() {
    if let Err(message) = run().await {
        eprintln!("Could not start: {message}");
        std::process::exit(1);
    }
}
