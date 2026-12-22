//! The client list, shared by the CRM and invoicing. A client is a company or a
//! person you do business with, or hope to.

use crate::auth::{Role, User};
use crate::db::{require, Reader, Writer};
use crate::error::{AppError, Result};
use crate::ui::{confirm, error_text, field, heading, textarea, Page, PageResult, Visitor};
use crate::{apps, input, now_ms, App};
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Json, Router};
use maud::{html, Markup};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The name from when only invoicing used it, kept so saved clients still work.
const CLIENTS: &str = "invoice_clients";
pub const MENU: (&str, &str, Role) = ("/clients", "Clients", Role::Editor);

/// Name and contact details, as printed on an invoice.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Party {
    pub name: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub tax_id: String,
}

impl Party {
    pub fn cleaned(self) -> Result<Self> {
        Ok(Self {
            name: input::required(&self.name, "Name", 150)?,
            address: input::text(&self.address, "Address", 500)?,
            email: input::email(&self.email)?,
            tax_id: input::text(&self.tax_id, "Tax number", 60)?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Client {
    pub id: u64,
    pub created: u64,
    #[serde(flatten)]
    pub party: Party,
}

/// Sorted by name.
pub fn all(r: &Reader) -> Result<Vec<Client>> {
    let mut clients: Vec<Client> = r.list(CLIENTS)?;
    clients.sort_by_key(|c| c.party.name.to_lowercase());
    Ok(clients)
}

pub fn find(r: &Reader, id: u64) -> Result<Client> {
    require(r.get(CLIENTS, id)?, "Client")
}

/// The client picked in a form.
pub fn chosen(w: &Writer, id: u64) -> Result<Client> {
    w.get(CLIENTS, id)?.ok_or_else(|| AppError::invalid("Choose a client"))
}

pub fn add(w: &Writer, party: Party) -> Result<Client> {
    let client = Client { id: w.next_id(CLIENTS)?, created: now_ms(), party: party.cleaned()? };
    w.put(CLIENTS, client.id, &client)?;
    Ok(client)
}

/// Id and name of each client, for a drop-down list.
pub fn options(r: &Reader) -> Result<Vec<(u64, String)>> {
    Ok(all(r)?.into_iter().map(|c| (c.id, c.party.name)).collect())
}

async fn list(State(app): State<App>, user: User) -> Result<Json<Vec<Client>>> {
    user.need(Role::Editor)?;
    app.db.read(all).map(Json)
}

async fn get_one(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Client>> {
    user.need(Role::Editor)?;
    app.db.read(|r| find(r, id)).map(Json)
}

async fn create(State(app): State<App>, user: User, Json(body): Json<Party>) -> Result<Json<Client>> {
    user.need(Role::Editor)?;
    app.db.write(|w| add(w, body)).map(Json)
}

async fn update(State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<Party>) -> Result<Json<Client>> {
    user.need(Role::Editor)?;
    let party = body.cleaned()?;
    app.db.write(|w| {
        let mut client: Client = require(w.get(CLIENTS, id)?, "Client")?;
        client.party = party;
        w.put(CLIENTS, id, &client)?;
        Ok(Json(client))
    })
}

async fn remove(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        apps::release_client(w, id)?;
        if !w.delete(CLIENTS, id)? {
            return Err(AppError::not_found("Client"));
        }
        Ok(Json(json!({ "ok": true })))
    })
}

fn page(title: &str) -> Page<'_> {
    Page { title, current: MENU.0, refresh_secs: None }
}

#[derive(Deserialize)]
pub struct Search {
    #[serde(default)]
    pub q: String,
}

impl Search {
    pub fn finds(&self, texts: &[&str]) -> bool {
        let wanted = self.q.trim().to_lowercase();
        wanted.is_empty() || texts.iter().any(|t| t.to_lowercase().contains(&wanted))
    }
}

async fn list_page(State(app): State<App>, Visitor(user): Visitor, Query(search): Query<Search>) -> PageResult {
    let Json(clients) = list(State(app.clone()), user.clone()).await?;
    let shown: Vec<_> = clients.iter().filter(|c| search.finds(&[&c.party.name, &c.party.email, &c.party.address])).collect();
    Ok(page("Clients").show(&app, &user, html! {
        (heading("Clients", "Everyone you do business with, or hope to", html! { a class="btn primary" href="/clients/new" { "Add client" } }))
        @if !clients.is_empty() { (input::search_box("Search clients", &search.q)) }
        div class="card scroll" {
            @if clients.is_empty() { p class="muted" { "No clients yet." } }
            @else if shown.is_empty() { p class="muted" { "Nothing found." } }
            @else { table {
                thead { tr { th { "Name" } th { "Email" } } }
                tbody { @for c in shown { tr {
                    td { a href={ "/clients/" (c.id) } { (c.party.name) } } td { (c.party.email) }
                } } }
            } }
        }
    }))
}

async fn client_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let client = app.db.read(|r| find(r, id))?;
    let p = &client.party;
    let actions = html! { div class="row" {
        a class="btn" href={ "/clients/" (id) "/edit" } { "Edit" }
        a class="btn danger" href={ "/clients/" (id) "/delete" } { "Delete" }
    } };
    Ok(page(&p.name).show(&app, &user, html! {
        (heading(&p.name, "", actions))
        div class="card" {
            @if !p.address.is_empty() { p class="lines-kept" { (p.address) } }
            @if !p.email.is_empty() { p { a href={ "mailto:" (p.email) } { (p.email) } } }
            @if !p.tax_id.is_empty() { p { (p.tax_id) } }
            @if p.address.is_empty() && p.email.is_empty() && p.tax_id.is_empty() { p class="muted" { "No address or email yet." } }
        }
        (apps::client_sections(&app, &user, id)?)
    }))
}

pub fn party_fields(party: &Party) -> Markup {
    html! {
        (field("Name", "name", &party.name))
        (textarea("Address", "address", &party.address, "Optional"))
        (field("Email", "email", &party.email).email().optional())
        (field("Tax number", "tax_id", &party.tax_id).optional().hint("Optional, printed as typed, like \"VAT DE123456789\""))
    }
}

fn form(app: &App, user: &User, party: &Party, id: Option<u64>, error: &str) -> Markup {
    let title = if id.is_some() { "Edit client" } else { "Add client" };
    let back = id.map_or_else(|| "/clients".into(), |id| format!("/clients/{id}"));
    page(title).show(app, user, html! {
        (heading(title, "", html! {}))
        form method="post" class="card narrow" {
            (party_fields(party))
            @if app.config.apps.invoices {
                p class="muted small" { "Changes apply to drafts and new invoices. Issued invoices keep the old details." } br;
            }
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href=(back) { "Cancel" } }
        }
    })
}

async fn new_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    user.need(Role::Editor)?;
    Ok(form(&app, &user, &Party::default(), None, ""))
}

async fn new_send(State(app): State<App>, Visitor(user): Visitor, Form(party): Form<Party>) -> PageResult<Response> {
    user.need(Role::Editor)?;
    Ok(match create(State(app.clone()), user.clone(), Json(party.clone())).await {
        Ok(Json(client)) => Redirect::to(&format!("/clients/{}", client.id)).into_response(),
        Err(e) => (e.status, form(&app, &user, &party, None, &e.message)).into_response(),
    })
}

async fn edit_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let client = app.db.read(|r| find(r, id))?;
    Ok(form(&app, &user, &client.party, Some(id), ""))
}

async fn edit_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(party): Form<Party>) -> PageResult<Response> {
    user.need(Role::Editor)?;
    Ok(match update(State(app.clone()), user.clone(), Path(id), Json(party.clone())).await {
        Ok(_) => Redirect::to(&format!("/clients/{id}")).into_response(),
        Err(e) => (e.status, form(&app, &user, &party, Some(id), &e.message)).into_response(),
    })
}

async fn delete_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let title = format!("Delete {}?", app.db.read(|r| find(r, id))?.party.name);
    let text = "Its notes and follow-ups are deleted too. This can't be undone. A client with deals or invoices can't be deleted.";
    Ok(page("Delete client").show(&app, &user, confirm(&title, text, "Delete", &format!("/clients/{id}"))))
}

async fn delete_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let _ = remove(State(app), user, Path(id)).await?;
    Ok(Redirect::to("/clients"))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/clients", get(list).post(create))
        .route("/api/clients/{id}", get(get_one).put(update).delete(remove))
        .route("/clients", get(list_page))
        .route("/clients/new", get(new_page).post(new_send))
        .route("/clients/{id}", get(client_page))
        .route("/clients/{id}/edit", get(edit_page).post(edit_send))
        .route("/clients/{id}/delete", get(delete_page).post(delete_send))
}
