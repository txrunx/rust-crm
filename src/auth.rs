use crate::db::{require, Reader, Writer};
use crate::error::{AppError, Result};
use crate::{now_ms, App};
use argon2::password_hash::{phc::PasswordHash, PasswordHasher, PasswordVerifier};
use argon2::Argon2;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::{header, request::Parts, HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use redb::{ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;

mod pages;

const USERS: &str = "users";
/// Hash of the session token -> (user id, expiry). The token itself is never stored.
const SESSIONS: TableDefinition<&str, (u64, u64)> = TableDefinition::new("sessions");
const SESSION_DAYS: u64 = 7;
const COOKIE: &str = "session";
const MAX_FAILURES: u32 = 5;
const LOCK_MS: u64 = 60_000;

/// Each role can do everything the one before it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Editor,
    Admin,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Editor => "editor",
            Role::Admin => "admin",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: u64,
    pub name: String,
    pub email: String,
    pub role: Role,
    password_hash: String,
    pub created: u64,
}

impl User {
    pub fn need(&self, role: Role) -> Result<()> {
        if self.role >= role {
            return Ok(());
        }
        Err(AppError::new(StatusCode::FORBIDDEN, "Your role does not allow this"))
    }
    /// What may be shown to others: everything but the password hash.
    fn public(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "email": self.email, "role": self.role, "created": self.created })
    }
}

/// Adding `user: User` to a handler makes it require a signed-in user.
impl FromRequestParts<App> for User {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let signed_out = || AppError::new(StatusCode::UNAUTHORIZED, "Please sign in");
        let key = token_from(&parts.headers).map(|t| token_key(&t)).ok_or_else(signed_out)?;
        app.db.read(|r| {
            let session = r.0.open_table(SESSIONS)?.get(key.as_str())?.map(|v| v.value());
            match session {
                Some((id, expires)) if expires > now_ms() => r.get(USERS, id)?.ok_or_else(signed_out),
                _ => Err(signed_out()),
            }
        })
    }
}

/// Slows down password guessing: five misses lock that email for a minute.
#[derive(Default)]
pub struct LoginLimiter(Mutex<HashMap<String, (u32, u64)>>);

impl LoginLimiter {
    fn check(&self, email: &str) -> Result<()> {
        let mut map = self.0.lock().unwrap();
        map.retain(|_, (_, last)| now_ms() - *last < LOCK_MS);
        match map.get(email) {
            Some((failures, _)) if *failures >= MAX_FAILURES => {
                Err(AppError::new(StatusCode::TOO_MANY_REQUESTS, "Too many attempts. Try again in a minute"))
            }
            _ => Ok(()),
        }
    }
    fn failed(&self, email: &str) {
        let mut map = self.0.lock().unwrap();
        let entry = map.entry(email.to_owned()).or_default();
        *entry = (entry.0 + 1, now_ms());
    }
    fn succeeded(&self, email: &str) {
        self.0.lock().unwrap().remove(email);
    }
}

pub fn create_tables(w: &Writer) -> Result<()> {
    w.0.open_table(SESSIONS)?;
    Ok(())
}

pub fn has_users(app: &App) -> Result<bool> {
    app.db.read(|r| Ok(!r.list::<User>(USERS)?.is_empty()))
}

/// Id and name of everyone who can use the apps, for "who is responsible" lists.
pub fn editors(r: &Reader) -> Result<Vec<(u64, String)>> {
    let users: Vec<User> = r.list(USERS)?;
    Ok(users.into_iter().filter(|u| u.role >= Role::Editor).map(|u| (u.id, u.name)).collect())
}

pub fn is_editor(w: &Writer, id: u64) -> Result<bool> {
    Ok(w.get::<User>(USERS, id)?.is_some_and(|u| u.role >= Role::Editor))
}

pub fn remove_expired_sessions(app: &App) -> Result<()> {
    app.db.write(|w| Ok(w.0.open_table(SESSIONS)?.retain(|_, (_, expires)| expires > now_ms())?))
}

fn token_from(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('=').map(str::to_owned))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn token_key(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn cookie(app: &App, value: &str, max_age: u64) -> [(header::HeaderName, String); 1] {
    let secure = if app.config.server.secure_cookies { "; Secure" } else { "" };
    [(header::SET_COOKIE, format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}"))]
}

/// 256 random bits as text: impossible to guess.
pub fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(AppError::internal)?;
    Ok(hex(&bytes))
}

fn start_session(w: &Writer, user: u64) -> Result<String> {
    let token = random_token()?;
    let expires = now_ms() + SESSION_DAYS * 86_400_000;
    w.0.open_table(SESSIONS)?.insert(token_key(&token).as_str(), (user, expires))?;
    Ok(token)
}

fn end_sessions(w: &Writer, user: u64) -> Result<()> {
    Ok(w.0.open_table(SESSIONS)?.retain(|_, (id, _)| id != user)?)
}

/// Hashing is slow on purpose, so it runs off the async threads, a few at a time.
async fn hash(app: &App, password: String) -> Result<String> {
    let _slot = app.hash_slots.acquire().await.map_err(AppError::internal)?;
    tokio::task::spawn_blocking(move || {
        Argon2::default().hash_password(password.as_bytes()).map(|h| h.to_string()).map_err(AppError::internal)
    })
    .await?
}

async fn matches(app: &App, password: String, stored: String) -> Result<bool> {
    let _slot = app.hash_slots.acquire().await.map_err(AppError::internal)?;
    tokio::task::spawn_blocking(move || {
        let parsed = PasswordHash::new(&stored).map_err(AppError::internal)?;
        Ok(Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
    })
    .await?
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(AppError::invalid("Name must be 1 to 100 characters"));
    }
    Ok(name.to_owned())
}

fn clean_email(email: &str) -> Result<String> {
    let email = email.trim().to_lowercase();
    let ok = email.len() <= 200
        && !email.contains(char::is_whitespace)
        && email.split_once('@').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'));
    if ok { Ok(email) } else { Err(AppError::invalid("Enter a valid email address")) }
}

fn check_password(password: &str) -> Result<()> {
    if (10..=200).contains(&password.chars().count()) {
        return Ok(());
    }
    Err(AppError::invalid("Password must be 10 to 200 characters"))
}

fn check_unique(users: &[User], email: &str, except: u64) -> Result<()> {
    if users.iter().any(|u| u.email == email && u.id != except) {
        return Err(AppError::invalid("That email is already in use"));
    }
    Ok(())
}

/// The last admin can't be removed or demoted, or nobody could manage the site.
fn check_admin_remains(users: &[User], changed: u64) -> Result<()> {
    if users.iter().any(|u| u.role == Role::Admin && u.id != changed) {
        return Ok(());
    }
    Err(AppError::invalid("There must be at least one admin"))
}

#[derive(Deserialize)]
struct Setup { name: String, email: String, password: String }
#[derive(Deserialize)]
struct Login { email: String, password: String }
#[derive(Deserialize)]
struct PasswordChange { current: String, new: String }
#[derive(Deserialize)]
struct NewUser { name: String, email: String, role: Role, password: String }
#[derive(Deserialize)]
struct EditUser { name: String, email: String, role: Role, password: Option<String> }

type WithCookie = ([(header::HeaderName, String); 1], Json<Value>);

/// Creates the first admin. Works only while there are no users.
async fn setup(State(app): State<App>, Json(body): Json<Setup>) -> Result<WithCookie> {
    let closed = || AppError::new(StatusCode::CONFLICT, "Setup is already done");
    if has_users(&app)? {
        return Err(closed());
    }
    let (name, email) = (clean_name(&body.name)?, clean_email(&body.email)?);
    check_password(&body.password)?;
    let password_hash = hash(&app, body.password).await?;
    let (user, token) = app.db.write(|w| {
        // Checked again here, inside the write, so two requests can't both win.
        if !w.list::<User>(USERS)?.is_empty() {
            return Err(closed());
        }
        let user = User { id: w.next_id(USERS)?, name, email, role: Role::Admin, password_hash, created: now_ms() };
        w.put(USERS, user.id, &user)?;
        let token = start_session(w, user.id)?;
        Ok((user, token))
    })?;
    Ok((cookie(&app, &token, SESSION_DAYS * 86_400), Json(user.public())))
}

async fn login(State(app): State<App>, Json(body): Json<Login>) -> Result<WithCookie> {
    let email = body.email.trim().to_lowercase();
    if email.len() > 200 || body.password.len() > 1000 {
        return Err(AppError::invalid("Email or password is too long"));
    }
    app.limiter.check(&email)?;
    let user = app.db.read(|r| Ok(r.list::<User>(USERS)?.into_iter().find(|u| u.email == email)))?;
    // Unknown emails do the same slow work, so timing doesn't reveal who has an account.
    let stored = user.as_ref().map_or_else(|| app.dummy_hash.clone(), |u| u.password_hash.clone());
    let correct = matches(&app, body.password, stored.clone()).await?;
    let Some(user) = user.filter(|_| correct) else {
        app.limiter.failed(&email);
        return Err(AppError::new(StatusCode::UNAUTHORIZED, "Wrong email or password"));
    };
    app.limiter.succeeded(&email);
    let token = app.db.write(|w| {
        // The account may have changed while the password was being checked.
        match w.get::<User>(USERS, user.id)? {
            Some(now) if now.password_hash == stored => start_session(w, user.id),
            _ => Err(AppError::new(StatusCode::UNAUTHORIZED, "Wrong email or password")),
        }
    })?;
    Ok((cookie(&app, &token, SESSION_DAYS * 86_400), Json(user.public())))
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> Result<WithCookie> {
    if let Some(token) = token_from(&headers) {
        app.db.write(|w| {
            w.0.open_table(SESSIONS)?.remove(token_key(&token).as_str())?;
            Ok(())
        })?;
    }
    Ok((cookie(&app, "", 0), Json(json!({ "ok": true }))))
}

async fn me(user: User) -> Json<Value> {
    Json(user.public())
}

async fn change_password(State(app): State<App>, user: User, Json(body): Json<PasswordChange>) -> Result<WithCookie> {
    check_password(&body.new)?;
    app.limiter.check(&user.email)?;
    if !matches(&app, body.current, user.password_hash.clone()).await? {
        app.limiter.failed(&user.email);
        return Err(AppError::invalid("Your current password is wrong"));
    }
    let password_hash = hash(&app, body.new).await?;
    let token = app.db.write(|w| {
        let mut user: User = require(w.get(USERS, user.id)?, "User")?;
        user.password_hash = password_hash;
        w.put(USERS, user.id, &user)?;
        end_sessions(w, user.id)?;
        start_session(w, user.id)
    })?;
    Ok((cookie(&app, &token, SESSION_DAYS * 86_400), Json(json!({ "ok": true }))))
}

async fn list_users(State(app): State<App>, user: User) -> Result<Json<Vec<Value>>> {
    user.need(Role::Admin)?;
    app.db.read(|r| Ok(Json(r.list::<User>(USERS)?.iter().map(User::public).collect())))
}

async fn create_user(State(app): State<App>, user: User, Json(body): Json<NewUser>) -> Result<Json<Value>> {
    user.need(Role::Admin)?;
    let (name, email) = (clean_name(&body.name)?, clean_email(&body.email)?);
    check_password(&body.password)?;
    let password_hash = hash(&app, body.password).await?;
    app.db.write(|w| {
        check_unique(&w.list(USERS)?, &email, 0)?;
        let user = User { id: w.next_id(USERS)?, name, email, role: body.role, password_hash, created: now_ms() };
        w.put(USERS, user.id, &user)?;
        Ok(Json(user.public()))
    })
}

async fn update_user(
    State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<EditUser>,
) -> Result<Json<Value>> {
    user.need(Role::Admin)?;
    let (name, email) = (clean_name(&body.name)?, clean_email(&body.email)?);
    let new_hash = match body.password.filter(|p| !p.is_empty()) {
        Some(password) => {
            check_password(&password)?;
            Some(hash(&app, password).await?)
        }
        None => None,
    };
    app.db.write(|w| {
        let users: Vec<User> = w.list(USERS)?;
        let mut target = require(users.iter().find(|u| u.id == id).cloned(), "User")?;
        check_unique(&users, &email, id)?;
        if target.role == Role::Admin && body.role != Role::Admin {
            check_admin_remains(&users, id)?;
        }
        (target.name, target.email, target.role) = (name, email, body.role);
        if let Some(new_hash) = new_hash {
            target.password_hash = new_hash;
            end_sessions(w, id)?;
        }
        w.put(USERS, id, &target)?;
        Ok(Json(target.public()))
    })
}

async fn delete_user(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    user.need(Role::Admin)?;
    app.db.write(|w| {
        let users: Vec<User> = w.list(USERS)?;
        let target = require(users.iter().find(|u| u.id == id), "User")?;
        if target.role == Role::Admin {
            check_admin_remains(&users, id)?;
        }
        w.delete(USERS, id)?;
        end_sessions(w, id)?;
        Ok(Json(json!({ "ok": true })))
    })
}

pub fn dummy_hash() -> String {
    Argon2::default().hash_password(b"no such user").expect("hashing works").to_string()
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/setup", post(setup))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/me", get(me))
        .route("/api/me/password", put(change_password))
        .route("/api/users", get(list_users).post(create_user))
        .route("/api/users/{id}", put(update_user).delete(delete_user))
        .merge(pages::routes())
}
