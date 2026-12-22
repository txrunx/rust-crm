//! Sign-in, users and account pages. They call the same functions as the JSON API.

use super::*;
use crate::apps;
use crate::ui::{bare, brand, confirm, error_text, field, heading, select, Page, PageResult, Visitor};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use maud::{html, Markup};

const ROLES: [(&str, &str); 3] = [
    ("viewer", "Viewer: can look at uptime and page changes"),
    ("editor", "Editor: can use every app, clients and invoices included"),
    ("admin", "Admin: can do everything"),
];

fn page<'a>(title: &'a str, current: &'a str) -> Page<'a> {
    Page { title, current, refresh_secs: None }
}

async fn start(State(app): State<App>, Visitor(user): Visitor) -> Redirect {
    let menu = apps::menu(&app.config);
    Redirect::to(menu.iter().find(|(.., role)| user.role >= *role).map_or("/account", |(address, ..)| address))
}

fn card_page(app: &App, title: &str, error: &str, fields: Markup) -> Markup {
    bare(app, title, None, html! { div class="center" { div class="card" {
        (brand(app))
        h1 { (title) } br;
        form method="post" { (fields) (error_text(error)) button class="btn primary" { (title) } }
    } } })
}

fn login_card(app: &App, email: &str, error: &str) -> Markup {
    card_page(app, "Sign in", error, html! {
        (field("Email", "email", email).email().autocomplete("username"))
        (field("Password", "password", "").password("current-password"))
    })
}

async fn login_page(State(app): State<App>, visitor: PageResult<Visitor>) -> PageResult<Response> {
    if visitor.is_ok() {
        return Ok(Redirect::to("/").into_response());
    }
    if !has_users(&app)? {
        return Ok(Redirect::to("/setup").into_response());
    }
    Ok(login_card(&app, "", "").into_response())
}

async fn login_send(State(app): State<App>, Form(body): Form<Login>) -> Response {
    let email = body.email.clone();
    match login(State(app.clone()), Json(body)).await {
        Ok((cookie, _)) => (cookie, Redirect::to("/")).into_response(),
        Err(e) => (e.status, login_card(&app, &email, &e.message)).into_response(),
    }
}

fn setup_card(app: &App, name: &str, email: &str, error: &str) -> Markup {
    card_page(app, "Create the admin account", error, html! {
        (field("Your name", "name", name).autocomplete("name"))
        (field("Email", "email", email).email().autocomplete("username"))
        (field("Password", "password", "").password("new-password").hint("At least 10 characters"))
    })
}

async fn setup_page(State(app): State<App>) -> PageResult<Response> {
    if has_users(&app)? {
        return Ok(Redirect::to("/login").into_response());
    }
    Ok(setup_card(&app, "", "", "").into_response())
}

async fn setup_send(State(app): State<App>, Form(body): Form<Setup>) -> Response {
    let (name, email) = (body.name.clone(), body.email.clone());
    match setup(State(app.clone()), Json(body)).await {
        Ok((cookie, _)) => (cookie, Redirect::to("/")).into_response(),
        Err(e) => (e.status, setup_card(&app, &name, &email, &e.message)).into_response(),
    }
}

async fn logout_send(State(app): State<App>, headers: HeaderMap) -> PageResult<Response> {
    let (cookie, _) = logout(State(app), headers).await?;
    Ok((cookie, Redirect::to("/login")).into_response())
}

async fn users_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    user.need(Role::Admin)?;
    let users: Vec<User> = app.db.read(|r| r.list(USERS))?;
    Ok(page("Users", "/users").show(&app, &user, html! {
        (heading("Users", "People who can sign in", html! { a class="btn primary" href="/users/new" { "Add user" } }))
        div class="card scroll" { table {
            thead { tr { th { "Name" } th { "Email" } th { "Role" } th {} } }
            tbody { @for u in &users { tr {
                td { (u.name) } td { (u.email) } td { (u.role.name()) }
                td { div class="row" {
                    a class="btn" href={ "/users/" (u.id) "/edit" } { "Edit" }
                    @if u.id != user.id { a class="btn danger" href={ "/users/" (u.id) "/delete" } { "Remove" } }
                } }
            } } }
        } }
    }))
}

#[derive(Deserialize)]
struct UserForm { name: String, email: String, role: Role, password: String }

fn user_form(app: &App, user: &User, form: &UserForm, is_new: bool, error: &str) -> Markup {
    let title = if is_new { "Add user" } else { "Edit user" };
    let password = field(if is_new { "Password" } else { "New password" }, "password", "").password("new-password");
    let password = if is_new { password.hint("At least 10 characters") } else { password.hint("Leave empty to keep the current one").optional() };
    page(title, "/users").show(app, user, html! {
        (heading(title, "", html! {}))
        form method="post" class="card narrow" {
            (field("Name", "name", &form.name))
            (field("Email", "email", &form.email).email())
            (select("Role", "role", &ROLES, form.role.name()))
            (password)
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href="/users" { "Cancel" } }
        }
    })
}

async fn new_user_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    user.need(Role::Admin)?;
    let empty = UserForm { name: String::new(), email: String::new(), role: Role::Viewer, password: String::new() };
    Ok(user_form(&app, &user, &empty, true, ""))
}

async fn new_user_send(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<UserForm>) -> PageResult<Response> {
    user.need(Role::Admin)?;
    let body = NewUser { name: form.name.clone(), email: form.email.clone(), role: form.role, password: form.password.clone() };
    Ok(match create_user(State(app.clone()), user.clone(), Json(body)).await {
        Ok(_) => Redirect::to("/users").into_response(),
        Err(e) => (e.status, user_form(&app, &user, &form, true, &e.message)).into_response(),
    })
}

fn find_user(app: &App, id: u64) -> Result<User> {
    app.db.read(|r| require(r.get(USERS, id)?, "User"))
}

async fn edit_user_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Admin)?;
    let target = find_user(&app, id)?;
    let form = UserForm { name: target.name, email: target.email, role: target.role, password: String::new() };
    Ok(user_form(&app, &user, &form, false, ""))
}

async fn edit_user_send(
    State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<UserForm>,
) -> PageResult<Response> {
    user.need(Role::Admin)?;
    let body = EditUser { name: form.name.clone(), email: form.email.clone(), role: form.role, password: Some(form.password.clone()) };
    Ok(match update_user(State(app.clone()), user.clone(), Path(id), Json(body)).await {
        Ok(_) => Redirect::to("/users").into_response(),
        Err(e) => (e.status, user_form(&app, &user, &form, false, &e.message)).into_response(),
    })
}

async fn delete_user_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Admin)?;
    let title = format!("Remove {}?", find_user(&app, id)?.name);
    let text = "They will be signed out and can't sign in again.";
    Ok(page("Remove user", "/users").show(&app, &user, confirm(&title, text, "Remove", "/users")))
}

async fn delete_user_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let _ = delete_user(State(app), user, Path(id)).await?;
    Ok(Redirect::to("/users"))
}

fn account(app: &App, user: &User, error: &str, notice: &str) -> Markup {
    page("Account", "/account").show(app, user, html! {
        (heading("Account", &user.email, html! {}))
        form method="post" class="card narrow" {
            h2 { "Change password" }
            (field("Current password", "current", "").password("current-password"))
            (field("New password", "new", "").password("new-password").hint("At least 10 characters"))
            (error_text(error))
            @if !notice.is_empty() { p class="notice" role="status" { (notice) } }
            button class="btn primary" { "Change password" }
        }
    })
}

async fn account_page(State(app): State<App>, Visitor(user): Visitor) -> Markup {
    account(&app, &user, "", "")
}

async fn account_send(State(app): State<App>, Visitor(user): Visitor, Form(body): Form<PasswordChange>) -> Response {
    match change_password(State(app.clone()), user.clone(), Json(body)).await {
        Ok((cookie, _)) => {
            (cookie, account(&app, &user, "", "Password changed. Your other devices were signed out.")).into_response()
        }
        Err(e) => (e.status, account(&app, &user, &e.message, "")).into_response(),
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/", get(start))
        .route("/login", get(login_page).post(login_send))
        .route("/setup", get(setup_page).post(setup_send))
        .route("/logout", post(logout_send))
        .route("/users", get(users_page))
        .route("/users/new", get(new_user_page).post(new_user_send))
        .route("/users/{id}/edit", get(edit_user_page).post(edit_user_send))
        .route("/users/{id}/delete", get(delete_user_page).post(delete_user_send))
        .route("/account", get(account_page).post(account_send))
}
