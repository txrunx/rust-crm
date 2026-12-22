//! Tests run the real server on a free port. Each app keeps its own tests in its folder.

use crate::{build_app, config::Config, router, App};
use axum::Router;
use reqwest::Method;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};

const PASSWORD: &str = "correct horse battery";
static NEXT: AtomicU16 = AtomicU16::new(0);

pub struct Server {
    pub url: String,
    pub app: App,
    folder: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        // Windows keeps the open file; the folder is in the temp directory either way.
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

pub async fn listen(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    address.to_string()
}

pub async fn server() -> Server {
    server_with("").await
}

pub async fn server_with(settings: &str) -> Server {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let folder = std::env::temp_dir().join(format!("client-starter-test-{}-{n}", std::process::id()));
    let mut config = Config::parse(&format!("[client]\nname = \"Test\"\n{settings}")).unwrap();
    config.server.data_file = folder.join("test.redb");
    let app = build_app(config, None).unwrap();
    let url = format!("http://{}", listen(router(app.clone())).await);
    Server { url, app, folder }
}

impl Server {
    pub async fn call(&self, cookie: &str, method: Method, path: &str, body: Value) -> (u16, Value, String) {
        let mut request = reqwest::Client::new().request(method, format!("{}{path}", self.url)).header("cookie", cookie);
        if !body.is_null() {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let cookie = response.headers().get("set-cookie").map_or("", |v| v.to_str().unwrap());
        let cookie = cookie.split(';').next().unwrap().to_owned();
        (status, response.json().await.unwrap_or(Value::Null), cookie)
    }
    /// Doesn't follow redirects, so tests see exactly what each address answers.
    pub fn request(&self, cookie: &str, method: Method, path: &str) -> reqwest::RequestBuilder {
        let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        client.request(method, format!("{}{path}", self.url)).header("cookie", cookie)
    }
    /// Opens a page the way a browser does, following redirects.
    pub async fn page(&self, cookie: &str, path: &str) -> (u16, String) {
        let response = reqwest::Client::new().get(format!("{}{path}", self.url)).header("cookie", cookie).send().await.unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }
    pub async fn send_form(&self, cookie: &str, path: &str, form: &'static str) -> (u16, String) {
        let response = self.request(cookie, Method::POST, path)
            .header("content-type", "application/x-www-form-urlencoded").body(form).send().await.unwrap();
        let cookie = response.headers().get("set-cookie").map_or("", |v| v.to_str().unwrap()).split(';').next().unwrap();
        (response.status().as_u16(), cookie.to_owned())
    }
    pub async fn setup(&self) -> String {
        let body = json!({ "name": "Ann", "email": "ann@example.com", "password": PASSWORD });
        let (status, _, cookie) = self.call("", Method::POST, "/api/setup", body).await;
        assert_eq!(status, 200);
        cookie
    }
    pub async fn login(&self, email: &str, password: &str) -> (u16, String) {
        let body = json!({ "email": email, "password": password });
        let (status, _, cookie) = self.call("", Method::POST, "/api/login", body).await;
        (status, cookie)
    }
    pub async fn add_user(&self, admin: &str, role: &str) -> String {
        let email = format!("{role}@example.com");
        let body = json!({ "name": role, "email": email, "role": role, "password": PASSWORD });
        assert_eq!(self.call(admin, Method::POST, "/api/users", body).await.0, 200);
        self.login(&email, PASSWORD).await.1
    }
}

#[test]
fn settings_have_defaults_and_reject_mistakes() {
    let config = Config::parse("[client]\nname = \"A\"").unwrap();
    assert_eq!((config.server.address.as_str(), config.server.secure_cookies), ("127.0.0.1:8080", false));
    for bad in ["", "[client]\nname = \" \"", "[client]\nname = \"A\"\ncolour = \"x\"",
        "[client]\nname = \"A\"\n[colors]\nprimary = \"red;}\""] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_shipped_settings_file_works() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("client.toml");
    let (_, logo) = Config::load(&path).unwrap();
    assert_eq!(logo.unwrap().content_type, "image/svg+xml");
}

#[tokio::test]
async fn setup_works_once_even_when_raced() {
    let s = server().await;
    let body = |n: u8| json!({ "name": "A", "email": format!("a{n}@example.com"), "password": PASSWORD });
    let (a, b) = tokio::join!(
        s.call("", Method::POST, "/api/setup", body(1)),
        s.call("", Method::POST, "/api/setup", body(2))
    );
    let mut results = [a.0, b.0];
    results.sort();
    assert_eq!(results, [200, 409]);
}

#[tokio::test]
async fn sign_in_checks_password_and_locks_after_five_misses() {
    let s = server().await;
    s.setup().await;
    let (status, cookie) = s.login("ANN@example.com", PASSWORD).await;
    assert_eq!(status, 200);
    assert_eq!(s.call(&cookie, Method::GET, "/api/me", Value::Null).await.1["role"], "admin");
    for _ in 0..5 {
        assert_eq!(s.login("ann@example.com", "wrong").await.0, 401);
    }
    assert_eq!(s.login("ann@example.com", PASSWORD).await.0, 429);
}

#[tokio::test]
async fn signing_out_ends_the_session() {
    let s = server().await;
    let cookie = s.setup().await;
    s.call(&cookie, Method::POST, "/api/logout", Value::Null).await;
    assert_eq!(s.call(&cookie, Method::GET, "/api/me", Value::Null).await.0, 401);
}

#[tokio::test]
async fn signed_out_visitors_get_nothing() {
    let s = server().await;
    s.setup().await;
    for path in ["/api/me", "/api/users"] {
        assert_eq!(s.call("session=forged", Method::GET, path, Value::Null).await.0, 401, "{path}");
    }
}

#[tokio::test]
async fn only_admins_manage_users() {
    let s = server().await;
    let admin = s.setup().await;
    for who in [s.add_user(&admin, "viewer").await, s.add_user(&admin, "editor").await] {
        assert_eq!(s.call(&who, Method::GET, "/api/users", Value::Null).await.0, 403);
        assert_eq!(s.call(&who, Method::DELETE, "/api/users/1", Value::Null).await.0, 403);
        for path in ["/users", "/users/new", "/users/1/edit"] {
            assert_eq!(s.page(&who, path).await.0, 403, "{path}");
        }
        assert_eq!(s.send_form(&who, "/users/1/delete", "").await.0, 403);
        assert_eq!(s.page(&who, "/account").await.0, 200);
    }
}

#[tokio::test]
async fn the_last_admin_stays() {
    let s = server().await;
    let admin = s.setup().await;
    let demote = json!({ "name": "Ann", "email": "ann@example.com", "role": "viewer" });
    assert_eq!(s.call(&admin, Method::PUT, "/api/users/1", demote).await.0, 422);
    assert_eq!(s.call(&admin, Method::DELETE, "/api/users/1", Value::Null).await.0, 422);
}

#[tokio::test]
async fn changing_a_password_signs_out_other_devices() {
    let s = server().await;
    let first = s.setup().await;
    let second = s.login("ann@example.com", PASSWORD).await.1;
    let body = json!({ "current": PASSWORD, "new": "another long password" });
    let (status, _, renewed) = s.call(&first, Method::PUT, "/api/me/password", body).await;
    assert_eq!(status, 200);
    assert_eq!(s.call(&second, Method::GET, "/api/me", Value::Null).await.0, 401);
    assert_eq!(s.call(&renewed, Method::GET, "/api/me", Value::Null).await.0, 200);
}

#[tokio::test]
async fn other_websites_cannot_post_forms() {
    let s = server().await;
    s.setup().await;
    for (header, value, expected) in [
        ("sec-fetch-site", "cross-site", 403),
        ("sec-fetch-site", "same-site", 403),
        ("origin", "https://evil.example", 403),
        ("origin", "null", 403),
        ("origin", s.url.as_str(), 401), // let through, then the password is wrong
        ("sec-fetch-site", "same-origin", 401),
    ] {
        let form = "email=ann%40example.com&password=wrong";
        let sent = reqwest::Client::new().post(format!("{}/login", s.url)).header(header, value)
            .header("content-type", "application/x-www-form-urlencoded").body(form).send().await.unwrap();
        assert_eq!(sent.status(), expected, "{header}: {value}");
    }
    let response = reqwest::get(&s.url).await.unwrap();
    assert!(response.headers()["content-security-policy"].to_str().unwrap().contains("default-src 'none'"));
}

#[tokio::test]
async fn the_first_visit_leads_to_a_working_dashboard() {
    let s = server().await;
    assert!(s.page("", "/").await.1.contains("Create the admin account"));
    let (_, cookie) = s.send_form("", "/setup", "name=Ann&email=ann%40example.com&password=correct+horse+battery").await;
    for path in ["/", "/users", "/users/new", "/users/1/edit", "/account"] {
        let (status, body) = s.page(&cookie, path).await;
        assert_eq!(status, 200, "{path}");
        assert!(!body.contains("<script"), "{path}");
    }
}

