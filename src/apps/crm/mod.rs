//! CRM: people, deals on a board, notes and follow-ups. The client list is
//! shared with invoicing, so a won deal can become an invoice.

mod pages;
#[cfg(test)]
mod tests;

pub use pages::{client_activity, client_records, MENU};

use crate::apps::invoices::{self, InvoiceInput, LineInput, Status};
use crate::auth::{self, Role, User};
use crate::clients::{self, Party};
use crate::config::Config;
use crate::date::Date;
use crate::db::{require, Reader, Writer};
use crate::error::{AppError, Result};
use crate::{input, money, now_ms, App};
use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const PEOPLE: &str = "crm_people";
const DEALS: &str = "crm_deals";
const NOTES: &str = "crm_notes";
const TASKS: &str = "crm_tasks";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Person {
    pub id: u64,
    pub created: u64,
    pub name: String,
    pub job: String,
    pub email: String,
    pub phone: String,
    pub client_id: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Open,
    Won,
    Lost,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Deal {
    pub id: u64,
    pub created: u64,
    pub title: String,
    pub client_id: u64,
    pub person_id: Option<u64>,
    /// In the smallest unit of the currency, before tax.
    pub value: i64,
    pub currency: String,
    pub stage: String,
    pub outcome: Outcome,
    pub closed: Option<Date>,
    pub lost_reason: String,
    pub expected: Option<Date>,
    pub owner: Option<u64>,
    pub invoice_id: Option<u64>,
}

/// What a note or follow-up belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", tag = "kind", content = "id")]
pub enum About {
    Client(u64),
    Person(u64),
    Deal(u64),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub id: u64,
    pub created: u64,
    pub author: String,
    pub text: String,
    pub about: About,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub created: u64,
    pub text: String,
    pub due: Date,
    pub owner: Option<u64>,
    pub done: Option<u64>,
    pub about: Option<About>,
}

/// In what people send, 0 means "nobody" or "nothing chosen".
fn some(id: u64) -> Option<u64> {
    (id != 0).then_some(id)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PersonInput {
    pub name: String,
    #[serde(default)]
    pub job: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub client_id: u64,
    /// Adds a client with this name instead of choosing one.
    #[serde(default)]
    pub new_client: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DealInput {
    pub title: String,
    #[serde(default)]
    pub client_id: u64,
    #[serde(default)]
    pub new_client: String,
    #[serde(default)]
    pub person_id: u64,
    #[serde(default)]
    pub value: String,
    pub currency: String,
    /// Empty means the first stage for a new deal, and no change for an old one.
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub expected: String,
    #[serde(default)]
    pub owner: u64,
}

/// The chosen client, or a new one when a name was typed instead.
fn client_for(w: &Writer, chosen: u64, new_name: &str) -> Result<Option<u64>> {
    match (some(chosen), new_name.trim()) {
        (Some(_), name) if !name.is_empty() => Err(AppError::invalid("Choose a client or type a new one, not both")),
        (Some(id), _) => Ok(Some(clients::chosen(w, id)?.id)),
        (None, "") => Ok(None),
        (None, name) => Ok(Some(clients::add(w, Party { name: name.to_owned(), ..Party::default() })?.id)),
    }
}

fn owner_for(w: &Writer, owner: u64) -> Result<Option<u64>> {
    match some(owner) {
        Some(id) if !auth::is_editor(w, id)? => Err(AppError::invalid("Choose who is responsible from the list")),
        owner => Ok(owner),
    }
}

impl PersonInput {
    fn apply(&self, w: &Writer, person: &mut Person) -> Result<()> {
        person.name = input::required(&self.name, "Name", 150)?;
        person.job = input::text(&self.job, "Job", 150)?;
        person.email = input::email(&self.email)?;
        person.phone = input::text(&self.phone, "Phone", 50)?;
        person.client_id = client_for(w, self.client_id, &self.new_client)?;
        Ok(())
    }
}

fn known_stage(config: &Config, stage: &str) -> Result<String> {
    let found = config.crm.stages.iter().find(|s| *s == stage);
    found.cloned().ok_or_else(|| AppError::invalid("Choose a stage from the list"))
}

impl DealInput {
    fn apply(&self, w: &Writer, config: &Config, deal: &mut Deal) -> Result<()> {
        deal.title = input::required(&self.title, "Title", 200)?;
        let decimals = money::currency_decimals(&self.currency)?;
        deal.currency = self.currency.clone();
        deal.value = if self.value.trim().is_empty() { 0 } else { money::amount(&self.value, "Value", decimals)? };
        if deal.value < 0 {
            return Err(AppError::invalid("Value can't be below zero"));
        }
        if !self.stage.is_empty() && self.stage != deal.stage {
            deal.stage = known_stage(config, &self.stage)?;
        }
        deal.expected = input::date(&self.expected, "Expected date")?;
        deal.owner = owner_for(w, self.owner)?;
        deal.person_id = some(self.person_id);
        if let Some(id) = deal.person_id {
            w.get::<Person>(PEOPLE, id)?.ok_or_else(|| AppError::invalid("Choose a person from the list"))?;
        }
        deal.client_id = client_for(w, self.client_id, &self.new_client)?
            .ok_or_else(|| AppError::invalid("Choose a client or type a new one"))?;
        Ok(())
    }
}

/// Loads a record, changes it and saves it, all as one step.
fn change<T: Serialize + serde::de::DeserializeOwned>(
    app: &App, table: &'static str, what: &str, id: u64, f: impl FnOnce(&Writer, &mut T) -> Result<()>,
) -> Result<Json<T>> {
    app.db.write(|w| {
        let mut record: T = require(w.get(table, id)?, what)?;
        f(w, &mut record)?;
        w.put(table, id, &record)?;
        Ok(Json(record))
    })
}

fn ok() -> Json<Value> {
    Json(json!({ "ok": true }))
}

/// Deletes the notes and follow-ups of something that is being deleted.
fn forget(w: &Writer, about: About) -> Result<()> {
    for note in w.list::<Note>(NOTES)?.iter().filter(|n| n.about == about) {
        w.delete(NOTES, note.id)?;
    }
    for task in w.list::<Task>(TASKS)?.iter().filter(|t| t.about == Some(about)) {
        w.delete(TASKS, task.id)?;
    }
    Ok(())
}

pub fn has_client(w: &Writer, client: u64) -> Result<bool> {
    Ok(w.list::<Deal>(DEALS)?.iter().any(|d| d.client_id == client))
}

/// Keeps the client's people, without the client.
pub fn forget_client(w: &Writer, client: u64) -> Result<()> {
    for mut person in w.list::<Person>(PEOPLE)? {
        if person.client_id == Some(client) {
            person.client_id = None;
            w.put(PEOPLE, person.id, &person)?;
        }
    }
    forget(w, About::Client(client))
}

fn load_people(r: &Reader) -> Result<Vec<Person>> {
    let mut people: Vec<Person> = r.list(PEOPLE)?;
    people.sort_by_key(|p| p.name.to_lowercase());
    Ok(people)
}

async fn list_people(State(app): State<App>, user: User) -> Result<Json<Vec<Person>>> {
    user.need(Role::Editor)?;
    app.db.read(load_people).map(Json)
}

async fn get_person(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Person>> {
    user.need(Role::Editor)?;
    app.db.read(|r| require(r.get(PEOPLE, id)?, "Person")).map(Json)
}

async fn create_person(State(app): State<App>, user: User, Json(body): Json<PersonInput>) -> Result<Json<Person>> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        let mut person = Person {
            id: 0, created: now_ms(), name: String::new(), job: String::new(),
            email: String::new(), phone: String::new(), client_id: None,
        };
        body.apply(w, &mut person)?;
        person.id = w.next_id(PEOPLE)?;
        w.put(PEOPLE, person.id, &person)?;
        Ok(Json(person))
    })
}

async fn update_person(State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<PersonInput>) -> Result<Json<Person>> {
    user.need(Role::Editor)?;
    change(&app, PEOPLE, "Person", id, |w, person| body.apply(w, person))
}

/// Also removes the person from deals, which are kept.
async fn remove_person(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        if !w.delete(PEOPLE, id)? {
            return Err(AppError::not_found("Person"));
        }
        for mut deal in w.list::<Deal>(DEALS)? {
            if deal.person_id == Some(id) {
                deal.person_id = None;
                w.put(DEALS, deal.id, &deal)?;
            }
        }
        forget(w, About::Person(id))?;
        Ok(ok())
    })
}

async fn list_deals(State(app): State<App>, user: User) -> Result<Json<Vec<Deal>>> {
    user.need(Role::Editor)?;
    app.db.read(|r| r.list(DEALS)).map(Json)
}

async fn get_deal(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Deal>> {
    user.need(Role::Editor)?;
    app.db.read(|r| require(r.get(DEALS, id)?, "Deal")).map(Json)
}

async fn create_deal(State(app): State<App>, user: User, Json(body): Json<DealInput>) -> Result<Json<Deal>> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        let mut deal = Deal {
            id: 0, created: now_ms(), title: String::new(), client_id: 0, person_id: None, value: 0,
            currency: String::new(), stage: app.config.crm.stages[0].clone(), outcome: Outcome::Open,
            closed: None, lost_reason: String::new(), expected: None, owner: None, invoice_id: None,
        };
        body.apply(w, &app.config, &mut deal)?;
        deal.id = w.next_id(DEALS)?;
        w.put(DEALS, deal.id, &deal)?;
        Ok(Json(deal))
    })
}

async fn update_deal(State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<DealInput>) -> Result<Json<Deal>> {
    user.need(Role::Editor)?;
    change(&app, DEALS, "Deal", id, |w, deal: &mut Deal| {
        need_open(deal)?;
        body.apply(w, &app.config, deal)
    })
}

fn need_open(deal: &Deal) -> Result<()> {
    if deal.outcome == Outcome::Open { Ok(()) } else { Err(AppError::conflict("This deal is closed. Reopen it first")) }
}

async fn remove_deal(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        if !w.delete(DEALS, id)? {
            return Err(AppError::not_found("Deal"));
        }
        forget(w, About::Deal(id))?;
        Ok(ok())
    })
}

#[derive(Debug, Deserialize)]
struct Move {
    stage: String,
}

async fn move_deal(State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<Move>) -> Result<Json<Deal>> {
    user.need(Role::Editor)?;
    change(&app, DEALS, "Deal", id, |_, deal: &mut Deal| {
        need_open(deal)?;
        deal.stage = known_stage(&app.config, &body.stage)?;
        Ok(())
    })
}

#[derive(Debug, Default, Deserialize)]
struct Close {
    outcome: Option<Outcome>,
    #[serde(default)]
    reason: String,
}

/// Marks a deal won or lost, or open again.
async fn close_deal(State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<Close>) -> Result<Json<Deal>> {
    user.need(Role::Editor)?;
    let outcome = body.outcome.ok_or_else(|| AppError::invalid("Choose won, lost or open"))?;
    let reason = input::text(&body.reason, "Reason", 500)?;
    change(&app, DEALS, "Deal", id, |_, deal: &mut Deal| {
        if outcome != Outcome::Open {
            need_open(deal)?;
        }
        deal.outcome = outcome;
        deal.closed = (outcome != Outcome::Open).then(|| Date::today(&app.config));
        deal.lost_reason = if outcome == Outcome::Lost { reason } else { String::new() };
        Ok(())
    })
}

/// Makes a draft invoice from a won deal. Refuses a second one.
async fn invoice_deal(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Deal>> {
    user.need(Role::Editor)?;
    if !app.config.apps.invoices {
        return Err(AppError::conflict("Invoicing is switched off"));
    }
    change(&app, DEALS, "Deal", id, |w, deal: &mut Deal| {
        if deal.outcome != Outcome::Won {
            return Err(AppError::conflict("Only a won deal can be invoiced"));
        }
        if let Some(invoice) = deal.invoice_id {
            if invoices::status_for_write(w, invoice)?.is_some_and(|s| s != Status::Void) {
                return Err(AppError::conflict("This deal already has an invoice"));
            }
        }
        let price = money::plain(deal.value, money::currency_decimals(&deal.currency)?);
        let line = LineInput { description: deal.title.clone(), quantity: "1".into(), price };
        let draft = InvoiceInput {
            client_id: deal.client_id, currency: deal.currency.clone(), lines: vec![line], ..InvoiceInput::default()
        };
        deal.invoice_id = Some(invoices::add_draft(w, &app.config, &draft)?.id);
        Ok(())
    })
}

fn check_about(w: &Writer, about: About) -> Result<()> {
    match about {
        About::Client(id) => clients::chosen(w, id).map(|_| ()),
        About::Person(id) => require(w.get::<Person>(PEOPLE, id)?, "Person").map(|_| ()),
        About::Deal(id) => require(w.get::<Deal>(DEALS, id)?, "Deal").map(|_| ()),
    }
}

#[derive(Debug, Deserialize)]
struct NoteInput {
    text: String,
    about: About,
}

async fn list_notes(State(app): State<App>, user: User) -> Result<Json<Vec<Note>>> {
    user.need(Role::Editor)?;
    app.db.read(|r| r.list(NOTES)).map(Json)
}

async fn create_note(State(app): State<App>, user: User, Json(body): Json<NoteInput>) -> Result<Json<Note>> {
    user.need(Role::Editor)?;
    let text = input::required(&body.text, "Note", 5000)?;
    app.db.write(|w| {
        check_about(w, body.about)?;
        let note = Note { id: w.next_id(NOTES)?, created: now_ms(), author: user.name, text, about: body.about };
        w.put(NOTES, note.id, &note)?;
        Ok(Json(note))
    })
}

async fn remove_note(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    user.need(Role::Editor)?;
    app.db.write(|w| if w.delete(NOTES, id)? { Ok(ok()) } else { Err(AppError::not_found("Note")) })
}

#[derive(Debug, Deserialize)]
struct TaskInput {
    text: String,
    #[serde(default)]
    due: String,
    #[serde(default)]
    owner: u64,
    #[serde(default)]
    about: Option<About>,
}

#[derive(Debug, Deserialize)]
struct Done {
    done: bool,
}

#[derive(Debug, Default, Deserialize)]
struct TaskFilter {
    #[serde(default)]
    done: bool,
}

/// Open follow-ups with the most urgent first, or finished ones with the newest first.
fn load_tasks(r: &Reader, done: bool) -> Result<Vec<Task>> {
    let mut tasks: Vec<Task> = r.list(TASKS)?;
    tasks.retain(|t| t.done.is_some() == done);
    if done { tasks.sort_by_key(|t| std::cmp::Reverse(t.done)) } else { tasks.sort_by_key(|t| (t.due, t.id)) }
    Ok(tasks)
}

async fn list_tasks(State(app): State<App>, user: User, Query(filter): Query<TaskFilter>) -> Result<Json<Vec<Task>>> {
    user.need(Role::Editor)?;
    app.db.read(|r| load_tasks(r, filter.done)).map(Json)
}

async fn create_task(State(app): State<App>, user: User, Json(body): Json<TaskInput>) -> Result<Json<Task>> {
    user.need(Role::Editor)?;
    let text = input::required(&body.text, "Follow-up", 500)?;
    let due = input::date(&body.due, "Due date")?.unwrap_or(Date::today(&app.config));
    app.db.write(|w| {
        if let Some(about) = body.about {
            check_about(w, about)?;
        }
        let owner = owner_for(w, body.owner)?;
        let task = Task { id: w.next_id(TASKS)?, created: now_ms(), text, due, owner, done: None, about: body.about };
        w.put(TASKS, task.id, &task)?;
        Ok(Json(task))
    })
}

async fn finish_task(State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<Done>) -> Result<Json<Task>> {
    user.need(Role::Editor)?;
    change(&app, TASKS, "Follow-up", id, |_, task: &mut Task| {
        task.done = body.done.then(now_ms);
        Ok(())
    })
}

async fn remove_task(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    user.need(Role::Editor)?;
    app.db.write(|w| if w.delete(TASKS, id)? { Ok(ok()) } else { Err(AppError::not_found("Follow-up")) })
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/people", get(list_people).post(create_person))
        .route("/api/people/{id}", get(get_person).put(update_person).delete(remove_person))
        .route("/api/deals", get(list_deals).post(create_deal))
        .route("/api/deals/{id}", get(get_deal).put(update_deal).delete(remove_deal))
        .route("/api/deals/{id}/stage", put(move_deal))
        .route("/api/deals/{id}/outcome", put(close_deal))
        .route("/api/deals/{id}/invoice", post(invoice_deal))
        .route("/api/notes", get(list_notes).post(create_note))
        .route("/api/notes/{id}", delete(remove_note))
        .route("/api/tasks", get(list_tasks).post(create_task))
        .route("/api/tasks/{id}", put(finish_task).delete(remove_task))
        .merge(pages::routes())
}
