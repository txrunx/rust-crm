//! CRM pages. They call the same functions as the JSON API.

use super::*;
use crate::clients::Search;
use crate::input::{search_box, select_id};
use crate::money::currency_select;
use crate::export::{csv_file, Cell::{Plain, Text}};
use crate::clock;
use crate::ui::{badge, confirm, error_text, field, heading, select, stat, Page, PageResult, Visitor};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use maud::{html, Markup};
use std::collections::HashMap;

pub const MENU: [(&str, &str, Role); 3] =
    [("/deals", "Deals", Role::Editor), ("/tasks", "Follow-ups", Role::Editor), ("/people", "People", Role::Editor)];
const VIEWS: [(&str, &str); 4] = [("open", "Open"), ("mine", "Mine"), ("won", "Won"), ("lost", "Lost")];
const TASK_VIEWS: [(&str, &str); 3] = [("mine", "Mine"), ("all", "Everyone's"), ("done", "Done")];

fn page<'a>(title: &'a str, current: &'a str) -> Page<'a> {
    Page { title, current, refresh_secs: None }
}

fn tabs(path: &str, all: &[(&str, &str)], current: &str) -> Markup {
    html! { div class="tabs" role="group" aria-label="Filter" { @for (value, label) in all {
        a href={ (path) "?show=" (value) } aria-current=[(*value == current).then_some("true")] { (label) }
    } } }
}

#[derive(Deserialize)]
struct View {
    #[serde(default)]
    show: String,
}

impl View {
    /// The chosen tab, or the first one.
    fn pick<'a>(&self, all: &[(&'a str, &'a str)]) -> &'a str {
        all.iter().find(|v| v.0 == self.show).unwrap_or(&all[0]).0
    }
}

/// Names for the ids that deals, people and follow-ups point to.
struct Names {
    clients: HashMap<u64, String>,
    people: HashMap<u64, String>,
    deals: HashMap<u64, String>,
    users: HashMap<u64, String>,
}

impl Names {
    fn load(r: &Reader) -> Result<Self> {
        Ok(Self {
            clients: clients::options(r)?.into_iter().collect(),
            people: load_people(r)?.into_iter().map(|p| (p.id, p.name)).collect(),
            deals: r.list::<Deal>(DEALS)?.into_iter().map(|d| (d.id, d.title)).collect(),
            users: auth::editors(r)?.into_iter().collect(),
        })
    }
    fn client(&self, id: Option<u64>) -> &str {
        Self::get(&self.clients, id)
    }
    fn user(&self, id: Option<u64>) -> &str {
        Self::get(&self.users, id)
    }
    fn get(map: &HashMap<u64, String>, id: Option<u64>) -> &str {
        id.and_then(|id| map.get(&id)).map_or("", String::as_str)
    }
    fn link(&self, about: About) -> Markup {
        let (map, id) = match about {
            About::Client(id) => (&self.clients, id),
            About::Person(id) => (&self.people, id),
            About::Deal(id) => (&self.deals, id),
        };
        html! { a href=(address(about)) { (Self::get(map, Some(id))) } }
    }
}

fn address(about: About) -> String {
    match about {
        About::Client(id) => format!("/clients/{id}"),
        About::Person(id) => format!("/people/{id}"),
        About::Deal(id) => format!("/deals/{id}"),
    }
}

fn day(date: Date, today: Date) -> Markup {
    html! { @if date < today { span class="error" { (date) " (late)" } } @else if date == today { "Today" } @else { (date) } }
}

/// Where a form came from and goes back to: "deal/3", "client/7" or nothing.
fn about_from(text: &str) -> Option<About> {
    let (kind, id) = text.split_once('/')?;
    let id = id.parse().ok()?;
    match kind {
        "client" => Some(About::Client(id)),
        "person" => Some(About::Person(id)),
        "deal" => Some(About::Deal(id)),
        _ => None,
    }
}

fn about_text(about: About) -> String {
    match about {
        About::Client(id) => format!("client/{id}"),
        About::Person(id) => format!("person/{id}"),
        About::Deal(id) => format!("deal/{id}"),
    }
}

fn task_form(user: &User, about: Option<About>, users: &[(u64, String)], tomorrow: Date) -> Markup {
    html! { form method="post" action="/tasks" class="inline" {
        input type="hidden" name="about" value=(about.map(about_text).unwrap_or_default());
        (field("What to do", "text", ""))
        (field("When", "due", &tomorrow.iso()).date())
        (select_id("Who", "owner", "Nobody yet", users, user.id))
        button class="btn" { "Add follow-up" }
    } }
}

/// `back` is what the current page is about, so the buttons return to it.
fn task_rows(tasks: &[&Task], names: &Names, today: Date, back: Option<About>) -> Markup {
    let back = back.map(about_text).unwrap_or_default();
    html! { table { tbody { @for t in tasks { tr {
        td class="wide" { (t.text) @if let Some(about) = t.about { @if about_text(about) != back { p class="small muted" { (names.link(about)) } } } }
        td { @if t.done.is_some() { (badge("up", "✓", "Done")) } @else { (day(t.due, today)) } }
        td { (names.user(t.owner)) }
        td { form method="post" action={ "/tasks/" (t.id) } class="row" {
            input type="hidden" name="about" value=(back);
            @if t.done.is_some() { button class="btn" name="action" value="undo" { "Not done" } }
            @else { button class="btn" name="action" value="done" { "Done" } }
            button class="btn danger" name="action" value="delete" aria-label={ "Delete: " (t.text) } { "Delete" }
        } }
    } } } } }
}

/// Follow-ups and notes, at the bottom of a deal, person or client. `also` adds related records.
fn activity(app: &App, user: &User, about: About, also: &[About]) -> Result<Markup> {
    let (tasks, mut notes, names, users) = app.db.read(|r| {
        Ok((load_tasks(r, false)?, r.list::<Note>(NOTES)?, Names::load(r)?, auth::editors(r)?))
    })?;
    let here = |a: About| a == about || also.contains(&a);
    let tasks: Vec<&Task> = tasks.iter().filter(|t| t.about.is_some_and(here)).collect();
    notes.retain(|n| here(n.about));
    let today = Date::today(&app.config);
    Ok(html! {
        div class="card" {
            h2 { "Follow-ups" }
            @if !tasks.is_empty() { div class="scroll" { (task_rows(&tasks, &names, today, Some(about))) } br; }
            (task_form(user, Some(about), &users, today.plus_days(1)))
        }
        div class="card" {
            h2 { "Notes" }
            form method="post" action="/notes" {
                input type="hidden" name="about" value=(about_text(about));
                textarea name="text" rows="2" required aria-label="New note" placeholder="Call notes, what they need, what was agreed…" {} br;
                button class="btn" { "Add note" }
            }
            @for note in notes.iter().rev() { div class="note" {
                p class="lines-kept" { (note.text) }
                div class="row small muted" {
                    span { (note.author) ", " (clock::time(&app.config, note.created)) }
                    @if note.about != about { span { "on " (names.link(note.about)) } }
                    form method="post" action={ "/notes/" (note.id) "/delete" } {
                        input type="hidden" name="about" value=(about_text(about));
                        button class="link" { "Delete" }
                    }
                }
            } }
        }
    })
}

fn deal_card(deal: &Deal, names: &Names, config: &Config, today: Date) -> Markup {
    let stages = &config.crm.stages;
    let next = match stages.iter().position(|s| *s == deal.stage) {
        Some(i) => stages.get(i + 1),
        None => stages.first(),
    };
    html! { div class="deal" {
        a href={ "/deals/" (deal.id) } { (deal.title) }
        p class="small muted" { (names.client(Some(deal.client_id))) }
        p { strong { (money::show(deal.value, &deal.currency)) } }
        @if let Some(date) = deal.expected { p class="small" { "Expected " (day(date, today)) } }
        @if deal.owner.is_some() { p class="small muted" { (names.user(deal.owner)) } }
        @if let Some(next) = next { form method="post" action={ "/deals/" (deal.id) "/stage" } {
            input type="hidden" name="back" value="board";
            button class="btn" name="stage" value=(next) { "→ " (next) }
        } }
    } }
}

async fn board_page(State(app): State<App>, Visitor(user): Visitor, Query(view): Query<View>) -> PageResult {
    let Json(deals) = list_deals(State(app.clone()), user.clone()).await?;
    let (names, tasks) = app.db.read(|r| Ok((Names::load(r)?, load_tasks(r, false)?)))?;
    let (today, current) = (Date::today(&app.config), view.pick(&VIEWS));
    let sum = |wanted: &dyn Fn(&Deal) -> bool| money::sums(deals.iter().filter(|d| wanted(d)).map(|d| (d.currency.as_str(), d.value)));
    let due = tasks.iter().filter(|t| t.due <= today && t.owner.is_none_or(|o| o == user.id)).count();
    let mine = current == "mine";
    let open: Vec<&Deal> = deals.iter().filter(|d| d.outcome == Outcome::Open && (!mine || d.owner == Some(user.id))).collect();
    // Deals in a stage that was removed from the settings still need a place.
    let stages = &app.config.crm.stages;
    let old = open.iter().map(|d| &d.stage).find(|s| !stages.contains(s));
    let column = |title: &str, wanted: &dyn Fn(&Deal) -> bool| {
        let here: Vec<_> = open.iter().filter(|d| wanted(d)).collect();
        html! { section class="column" {
            h2 { (title) " " span class="muted" { (here.len()) } }
            p class="small muted sum" { (money::sums(here.iter().map(|d| (d.currency.as_str(), d.value)))) }
            @for deal in here { (deal_card(deal, &names, &app.config, today)) }
        } }
    };
    let actions = html! { a class="btn primary" href="/deals/new" { "New deal" } };
    Ok(page("Deals", "/deals").show(&app, &user, html! {
        (heading("Deals", "From first contact to won", actions))
        @if deals.is_empty() {
            div class="card empty" { h2 { "No deals yet" }
                p class="muted" { "A deal is one sale you're working on. Add the first one, and its client at the same time." } }
        } @else {
            div class="stats amounts" {
                (stat("Open", &sum(&|d| d.outcome == Outcome::Open)))
                (stat("Won this month", &sum(&|d| d.outcome == Outcome::Won && d.closed.is_some_and(|c| c.same_month(today)))))
                (stat("Your follow-ups due", &due.to_string()))
            }
            div class="row between" { (tabs("/deals", &VIEWS, current)) a class="btn" href="/deals/export.csv" { "Download as spreadsheet (CSV)" } }
            @if matches!(current, "won" | "lost") {
                (closed_table(&deals, &names, if current == "won" { Outcome::Won } else { Outcome::Lost }))
            } @else {
                div class="board" {
                    @if old.is_some() { (column("Removed stages", &|d| !stages.contains(&d.stage))) }
                    @for stage in stages { (column(stage, &|d| d.stage == *stage)) }
                }
            }
        }
    }))
}

fn closed_table(deals: &[Deal], names: &Names, outcome: Outcome) -> Markup {
    let mut shown: Vec<_> = deals.iter().filter(|d| d.outcome == outcome).collect();
    shown.sort_by_key(|d| std::cmp::Reverse((d.closed, d.id)));
    html! { div class="card scroll" {
        @if shown.is_empty() { p class="muted" { "Nothing here yet." } }
        @else { table {
            thead { tr { th { "Deal" } th { "Client" } th { "Closed" } @if outcome == Outcome::Lost { th { "Why" } } th class="num" { "Value" } } }
            tbody { @for d in shown { tr {
                td { a href={ "/deals/" (d.id) } { (d.title) } }
                td { (names.client(Some(d.client_id))) }
                td { @if let Some(date) = d.closed { (date) } }
                @if outcome == Outcome::Lost { td { (d.lost_reason) } }
                td class="num" { (money::show(d.value, &d.currency)) }
            } } }
        } }
    } }
}

async fn deal_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let Json(deal) = get_deal(State(app.clone()), user.clone(), Path(id)).await?;
    let names = app.db.read(Names::load)?;
    let link = format!("/deals/{id}");
    let open = deal.outcome == Outcome::Open;
    let invoicing = app.config.apps.invoices;
    let invoice = match deal.invoice_id { Some(id) if invoicing => invoices::link(&app, id)?, _ => None };
    let outcome_button = |value: &str, class: &str, label: &str| html! {
        form method="post" action={ (link) "/outcome" } { button class={ "btn " (class) } name="outcome" value=(value) { (label) } }
    };
    let actions = html! { div class="row" {
        @if open {
            a class="btn" href={ (link) "/edit" } { "Edit" }
            a class="btn danger" href={ (link) "/delete" } { "Delete" }
            a class="btn" href={ (link) "/lost" } { "Lost" }
            (outcome_button("won", "primary", "Won"))
        } @else {
            a class="btn danger" href={ (link) "/delete" } { "Delete" }
            (outcome_button("open", "", "Reopen"))
            @if deal.outcome == Outcome::Won && invoicing {
                form method="post" action={ (link) "/invoice" } {
                    button class="btn primary" disabled[invoice.is_some()] { @if invoice.is_some() { "Invoiced" } @else { "Create invoice" } }
                }
            }
        }
    } };
    let stages: Vec<(&str, &str)> = app.config.crm.stages.iter().map(|s| (s.as_str(), s.as_str())).collect();
    Ok(page(&deal.title, "/deals").show(&app, &user, html! {
        (heading(&deal.title, names.client(Some(deal.client_id)), actions))
        div class="stats" {
            (stat("Value, before tax", &money::show(deal.value, &deal.currency)))
            div class="card" { p class="muted small" { "Status" } p class="stat" { @match deal.outcome {
                Outcome::Open => (badge("", "…", &deal.stage)),
                Outcome::Won => (badge("up", "✓", "Won")),
                Outcome::Lost => (badge("down", "✕", "Lost")),
            } } }
            (stat(if open { "Expected" } else { "Closed" }, &if open { deal.expected } else { deal.closed }.map_or("–".into(), |d| d.to_string())))
        }
        div class="card" {
            dl class="facts" {
                dt { "Client" } dd { (names.link(About::Client(deal.client_id))) }
                @if let Some(person) = deal.person_id { dt { "Person" } dd { (names.link(About::Person(person))) } }
                @if deal.owner.is_some() { dt { "Responsible" } dd { (names.user(deal.owner)) } }
                @if !deal.lost_reason.is_empty() { dt { "Why it was lost" } dd class="lines-kept" { (deal.lost_reason) } }
                @if let Some(invoice) = &invoice { dt { "Invoice" } dd { (invoice) } }
            }
            @if open { br; form method="post" action={ (link) "/stage" } class="inline" {
                (select("Stage", "stage", &stages, &deal.stage))
                button class="btn" { "Move" }
            } }
        }
        (activity(&app, &user, About::Deal(id), &[])?)
    }))
}

impl DealInput {
    fn filled(d: &Deal) -> Self {
        Self {
            title: d.title.clone(), client_id: d.client_id, new_client: String::new(), person_id: d.person_id.unwrap_or(0),
            value: money::plain(d.value, money::decimals(&d.currency).unwrap_or(2)), currency: d.currency.clone(),
            stage: d.stage.clone(), expected: d.expected.map(Date::iso).unwrap_or_default(), owner: d.owner.unwrap_or(0),
        }
    }
}

fn deal_form(app: &App, user: &User, form: &DealInput, id: Option<u64>, error: &str) -> PageResult {
    let (clients, people, names, users) =
        app.db.read(|r| Ok((clients::options(r)?, load_people(r)?, Names::load(r)?, auth::editors(r)?)))?;
    let people: Vec<(u64, String)> = people.into_iter().map(|p| {
        let client = names.client(p.client_id);
        (p.id, if client.is_empty() { p.name } else { format!("{} ({client})", p.name) })
    }).collect();
    let mut stages: Vec<(&str, &str)> = app.config.crm.stages.iter().map(|s| (s.as_str(), s.as_str())).collect();
    if !form.stage.is_empty() && !stages.iter().any(|s| s.0 == form.stage) {
        stages.insert(0, (&form.stage, &form.stage));
    }
    let title = if id.is_some() { "Edit deal" } else { "New deal" };
    let back = id.map_or_else(|| "/deals".into(), |id| format!("/deals/{id}"));
    Ok(page(title, "/deals").show(app, user, html! {
        (heading(title, "", html! {}))
        form method="post" class="card" {
            (field("What are you selling?", "title", &form.title).hint("Like \"Website redesign\" or \"Yearly cleaning contract\""))
            div class="pair" {
                (select_id("Client", "client_id", "Choose…", &clients, form.client_id))
                (field("Or a new client", "new_client", &form.new_client).optional())
                (select_id("Person", "person_id", "Nobody yet", &people, form.person_id))
                (select_id("Responsible", "owner", "Nobody yet", &users, form.owner))
                (field("Value, before tax", "value", &form.value).optional())
                (currency_select(&form.currency))
                (select("Stage", "stage", &stages, &form.stage))
                (field("Expected date", "expected", &form.expected).date().optional())
            }
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href=(back) { "Cancel" } }
        }
    }))
}

#[derive(Deserialize)]
struct ForClient {
    #[serde(default)]
    client: u64,
}

async fn new_deal_page(State(app): State<App>, Visitor(user): Visitor, Query(query): Query<ForClient>) -> PageResult {
    user.need(Role::Editor)?;
    // Most people sell in one currency, so start with the one used last.
    let currency = app.db.read(|r| match r.list::<Deal>(DEALS)?.pop() {
        Some(deal) => Ok(deal.currency),
        None => invoices::default_currency(r, &app.config),
    })?;
    let form = DealInput { client_id: query.client, owner: user.id, currency, ..DealInput::default() };
    deal_form(&app, &user, &form, None, "")
}

async fn edit_deal_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let Json(deal) = get_deal(State(app.clone()), user.clone(), Path(id)).await?;
    need_open(&deal)?;
    deal_form(&app, &user, &DealInput::filled(&deal), Some(id), "")
}

/// After saving: opens the record, or shows the form again with what was typed.
fn saved(result: Result<String>, form: impl FnOnce(&str) -> PageResult) -> PageResult<Response> {
    Ok(match result {
        Ok(address) => Redirect::to(&address).into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, form(&e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

async fn new_deal_send(State(app): State<App>, Visitor(user): Visitor, Form(body): Form<DealInput>) -> PageResult<Response> {
    let result = create_deal(State(app.clone()), user.clone(), Json(body.clone())).await;
    saved(result.map(|d| format!("/deals/{}", d.id)), |e| deal_form(&app, &user, &body, None, e))
}

async fn edit_deal_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(body): Form<DealInput>) -> PageResult<Response> {
    let result = update_deal(State(app.clone()), user.clone(), Path(id), Json(body.clone())).await;
    saved(result.map(|d| format!("/deals/{}", d.id)), |e| deal_form(&app, &user, &body, Some(id), e))
}

#[derive(Deserialize)]
struct MoveForm {
    stage: String,
    #[serde(default)]
    back: String,
}

async fn stage_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(body): Form<MoveForm>) -> PageResult<Redirect> {
    let _ = move_deal(State(app), user, Path(id), Json(Move { stage: body.stage })).await?;
    Ok(Redirect::to(&if body.back == "board" { "/deals".into() } else { format!("/deals/{id}") }))
}

async fn outcome_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(body): Form<Close>) -> PageResult<Redirect> {
    let _ = close_deal(State(app), user, Path(id), Json(body)).await?;
    Ok(Redirect::to(&format!("/deals/{id}")))
}

async fn lost_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let Json(deal) = get_deal(State(app.clone()), user.clone(), Path(id)).await?;
    need_open(&deal)?;
    Ok(page("Lost deal", "/deals").show(&app, &user, html! {
        (heading(&format!("Mark \"{}\" as lost?", deal.title), "", html! {}))
        form method="post" action={ "/deals/" (id) "/outcome" } class="card narrow" {
            (field("Why was it lost?", "reason", "").optional().hint("Optional. Reasons like \"too expensive\" show what to improve."))
            div class="row" { button class="btn primary" name="outcome" value="lost" { "Mark as lost" } a class="btn" href={ "/deals/" (id) } { "Cancel" } }
        }
    }))
}

async fn invoice_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let Json(deal) = invoice_deal(State(app), user, Path(id)).await?;
    Ok(Redirect::to(&format!("/invoices/{}", deal.invoice_id.unwrap_or(0))))
}

async fn delete_deal_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let Json(deal) = get_deal(State(app.clone()), user.clone(), Path(id)).await?;
    let text = "Its notes and follow-ups are deleted too. This can't be undone. If you didn't get the deal, mark it as lost instead.";
    Ok(page("Delete deal", "/deals").show(&app, &user, confirm(&format!("Delete {}?", deal.title), text, "Delete", &format!("/deals/{id}"))))
}

async fn delete_deal_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let _ = remove_deal(State(app), user, Path(id)).await?;
    Ok(Redirect::to("/deals"))
}

async fn export_deals(State(app): State<App>, Visitor(user): Visitor) -> PageResult<Response> {
    let Json(deals) = list_deals(State(app.clone()), user).await?;
    let names = app.db.read(Names::load)?;
    let date = |d: Option<Date>| Plain(d.map(Date::iso).unwrap_or_default());
    Ok(csv_file("deals.csv", "Deal,Client,Person,Stage,Status,Value,Currency,Expected,Closed,Responsible,Lost because", deals.iter().map(|d| {
        let status = match d.outcome { Outcome::Open => "Open", Outcome::Won => "Won", Outcome::Lost => "Lost" };
        vec![
            Text(&d.title), Text(names.client(Some(d.client_id))), Text(Names::get(&names.people, d.person_id)), Text(&d.stage),
            Plain(status.into()), Plain(money::plain(d.value, money::decimals(&d.currency).unwrap_or(2))), Plain(d.currency.clone()),
            date(d.expected), date(d.closed), Text(names.user(d.owner)), Text(&d.lost_reason),
        ]
    })))
}

async fn people_page(State(app): State<App>, Visitor(user): Visitor, Query(search): Query<Search>) -> PageResult {
    let Json(people) = list_people(State(app.clone()), user.clone()).await?;
    let names = app.db.read(Names::load)?;
    let shown: Vec<_> = people.iter()
        .filter(|p| search.finds(&[&p.name, &p.job, &p.email, &p.phone, names.client(p.client_id)])).collect();
    Ok(page("People", "/people").show(&app, &user, html! {
        (heading("People", "Who you talk to", html! { a class="btn primary" href="/people/new" { "Add person" } }))
        @if !people.is_empty() { (search_box("Search people", &search.q)) }
        div class="card scroll" {
            @if people.is_empty() { p class="muted" { "Nobody yet." } }
            @else if shown.is_empty() { p class="muted" { "Nothing found." } }
            @else { table {
                thead { tr { th { "Name" } th { "Client" } th { "Email" } th { "Phone" } } }
                tbody { @for p in shown { tr {
                    td { a href={ "/people/" (p.id) } { (p.name) } @if !p.job.is_empty() { p class="small muted" { (p.job) } } }
                    td { @if let Some(id) = p.client_id { (names.link(About::Client(id))) } }
                    td { (p.email) } td { (p.phone) }
                } } }
            } }
        }
        @if !people.is_empty() { a class="btn" href="/people/export.csv" { "Download as spreadsheet (CSV)" } }
    }))
}

async fn person_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let Json(p) = get_person(State(app.clone()), user.clone(), Path(id)).await?;
    let (names, deals) = app.db.read(|r| Ok((Names::load(r)?, r.list::<Deal>(DEALS)?)))?;
    let deals: Vec<_> = deals.iter().filter(|d| d.person_id == Some(id)).collect();
    let actions = html! { div class="row" {
        a class="btn" href={ "/people/" (id) "/edit" } { "Edit" } a class="btn danger" href={ "/people/" (id) "/delete" } { "Delete" }
    } };
    // Only what a phone can dial.
    let dial: String = p.phone.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect();
    Ok(page(&p.name, "/people").show(&app, &user, html! {
        (heading(&p.name, &p.job, actions))
        div class="card" { dl class="facts" {
            @if let Some(client) = p.client_id { dt { "Client" } dd { (names.link(About::Client(client))) } }
            @if !p.email.is_empty() { dt { "Email" } dd { a href={ "mailto:" (p.email) } { (p.email) } } }
            @if !p.phone.is_empty() { dt { "Phone" } dd { a href={ "tel:" (dial) } { (p.phone) } } }
            dt { "Deals" } dd { @if deals.is_empty() { "None" } @for d in &deals { p { (names.link(About::Deal(d.id))) } } }
        } }
        (activity(&app, &user, About::Person(id), &[])?)
    }))
}

fn person_form(app: &App, user: &User, form: &PersonInput, id: Option<u64>, error: &str) -> PageResult {
    let clients = app.db.read(clients::options)?;
    let title = if id.is_some() { "Edit person" } else { "Add person" };
    let back = id.map_or_else(|| "/people".into(), |id| format!("/people/{id}"));
    Ok(page(title, "/people").show(app, user, html! {
        (heading(title, "", html! {}))
        form method="post" class="card" {
            div class="pair" {
                (field("Name", "name", &form.name)) (field("Job", "job", &form.job).optional())
                (field("Email", "email", &form.email).email().optional()) (field("Phone", "phone", &form.phone).optional())
                (select_id("Client", "client_id", "None", &clients, form.client_id))
                (field("Or a new client", "new_client", &form.new_client).optional())
            }
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href=(back) { "Cancel" } }
        }
    }))
}

async fn new_person_page(State(app): State<App>, Visitor(user): Visitor, Query(query): Query<ForClient>) -> PageResult {
    user.need(Role::Editor)?;
    person_form(&app, &user, &PersonInput { client_id: query.client, ..PersonInput::default() }, None, "")
}

async fn edit_person_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let Json(p) = get_person(State(app.clone()), user.clone(), Path(id)).await?;
    let form = PersonInput {
        name: p.name, job: p.job, email: p.email, phone: p.phone, client_id: p.client_id.unwrap_or(0), new_client: String::new(),
    };
    person_form(&app, &user, &form, Some(id), "")
}

async fn new_person_send(State(app): State<App>, Visitor(user): Visitor, Form(body): Form<PersonInput>) -> PageResult<Response> {
    let result = create_person(State(app.clone()), user.clone(), Json(body.clone())).await;
    saved(result.map(|p| format!("/people/{}", p.id)), |e| person_form(&app, &user, &body, None, e))
}

async fn edit_person_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(body): Form<PersonInput>) -> PageResult<Response> {
    let result = update_person(State(app.clone()), user.clone(), Path(id), Json(body.clone())).await;
    saved(result.map(|p| format!("/people/{}", p.id)), |e| person_form(&app, &user, &body, Some(id), e))
}

async fn delete_person_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let Json(p) = get_person(State(app.clone()), user.clone(), Path(id)).await?;
    let text = "Their notes and follow-ups are deleted too. Deals stay. This can't be undone.";
    Ok(page("Delete person", "/people").show(&app, &user, confirm(&format!("Delete {}?", p.name), text, "Delete", &format!("/people/{id}"))))
}

async fn delete_person_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let _ = remove_person(State(app), user, Path(id)).await?;
    Ok(Redirect::to("/people"))
}

async fn export_people(State(app): State<App>, Visitor(user): Visitor) -> PageResult<Response> {
    let Json(people) = list_people(State(app.clone()), user).await?;
    let names = app.db.read(Names::load)?;
    Ok(csv_file("people.csv", "Name,Job,Client,Email,Phone", people.iter().map(|p| {
        vec![Text(&p.name), Text(&p.job), Text(names.client(p.client_id)), Text(&p.email), Text(&p.phone)]
    })))
}

fn tasks_view(app: &App, user: &User, current: &str, error: &str) -> PageResult {
    let (tasks, names, users) = app.db.read(|r| Ok((load_tasks(r, current == "done")?, Names::load(r)?, auth::editors(r)?)))?;
    let today = Date::today(&app.config);
    let mut shown: Vec<&Task> = tasks.iter().filter(|t| current != "mine" || t.owner.is_none_or(|o| o == user.id)).collect();
    if current == "done" {
        shown.truncate(100);
    }
    Ok(page("Follow-ups", "/tasks").show(app, user, html! {
        (heading("Follow-ups", "Calls and promises you don't want to forget", html! {}))
        div class="card" { h2 { "Add a follow-up" } (task_form(user, None, &users, today.plus_days(1))) (error_text(error)) }
        div class="row between" { (tabs("/tasks", &TASK_VIEWS, current)) }
        div class="card scroll" {
            @if shown.is_empty() { p class="muted" { "Nothing here." } } @else { (task_rows(&shown, &names, today, None)) }
        }
        @if current == "mine" { p class="small muted" { "Includes follow-ups that nobody has taken yet." } }
    }))
}

async fn tasks_page(State(app): State<App>, Visitor(user): Visitor, Query(view): Query<View>) -> PageResult {
    user.need(Role::Editor)?;
    tasks_view(&app, &user, view.pick(&TASK_VIEWS), "")
}

fn back_to(about: &str) -> Redirect {
    Redirect::to(&about_from(about).map_or("/tasks".into(), address))
}

#[derive(Deserialize)]
struct TaskForm {
    text: String,
    due: String,
    owner: u64,
    about: String,
}

async fn new_task_send(State(app): State<App>, Visitor(user): Visitor, Form(body): Form<TaskForm>) -> PageResult<Response> {
    let input = TaskInput { text: body.text, due: body.due, owner: body.owner, about: about_from(&body.about) };
    let result = create_task(State(app.clone()), user.clone(), Json(input)).await;
    match result {
        Ok(_) => Ok(back_to(&body.about).into_response()),
        Err(e) => saved(Err(e), |e| tasks_view(&app, &user, "mine", e)),
    }
}

#[derive(Deserialize)]
struct TaskAction {
    action: String,
    about: String,
}

async fn task_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(body): Form<TaskAction>) -> PageResult<Redirect> {
    if body.action == "delete" {
        let _ = remove_task(State(app), user, Path(id)).await?;
    } else {
        let _ = finish_task(State(app), user, Path(id), Json(Done { done: body.action == "done" })).await?;
    }
    Ok(back_to(&body.about))
}

#[derive(Deserialize)]
struct NoteForm {
    #[serde(default)]
    text: String,
    about: String,
}

async fn new_note_send(State(app): State<App>, Visitor(user): Visitor, Form(body): Form<NoteForm>) -> PageResult<Redirect> {
    let about = about_from(&body.about).ok_or_else(|| AppError::invalid("A note must be about something"))?;
    let _ = create_note(State(app), user, Json(NoteInput { text: body.text, about })).await?;
    Ok(back_to(&body.about))
}

async fn delete_note_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(body): Form<NoteForm>) -> PageResult<Redirect> {
    let _ = remove_note(State(app), user, Path(id)).await?;
    Ok(back_to(&body.about))
}

/// This client's people and deals, for the client page.
pub fn client_records(app: &App, client: u64) -> Result<Markup> {
    let (people, deals) = app.db.read(|r| Ok((load_people(r)?, r.list::<Deal>(DEALS)?)))?;
    let people: Vec<_> = people.iter().filter(|p| p.client_id == Some(client)).collect();
    let deals: Vec<_> = deals.iter().rev().filter(|d| d.client_id == client).collect();
    Ok(html! {
        div class="card scroll" {
            div class="row between" { h2 { "People" } a class="btn" href={ "/people/new?client=" (client) } { "Add person" } }
            @if people.is_empty() { p class="muted" { "None yet." } }
            @else { table { tbody { @for p in &people { tr {
                td { a href={ "/people/" (p.id) } { (p.name) } } td { (p.job) } td { (p.email) } td { (p.phone) }
            } } } } }
        }
        div class="card scroll" {
            div class="row between" { h2 { "Deals" } a class="btn" href={ "/deals/new?client=" (client) } { "New deal" } }
            @if deals.is_empty() { p class="muted" { "None yet." } }
            @else { table { tbody { @for d in &deals { tr {
                td { a href={ "/deals/" (d.id) } { (d.title) } }
                td { @match d.outcome { Outcome::Open => (d.stage), Outcome::Won => (badge("up", "✓", "Won")), Outcome::Lost => (badge("down", "✕", "Lost")) } }
                td class="num" { (money::show(d.value, &d.currency)) }
            } } } } }
        }
    })
}

/// Follow-ups and notes about this client, its people and its deals.
pub fn client_activity(app: &App, user: &User, client: u64) -> Result<Markup> {
    let (people, deals) = app.db.read(|r| Ok((load_people(r)?, r.list::<Deal>(DEALS)?)))?;
    let mut also: Vec<About> = deals.iter().filter(|d| d.client_id == client).map(|d| About::Deal(d.id)).collect();
    also.extend(people.iter().filter(|p| p.client_id == Some(client)).map(|p| About::Person(p.id)));
    activity(app, user, About::Client(client), &also)
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/deals", get(board_page))
        .route("/deals/new", get(new_deal_page).post(new_deal_send))
        .route("/deals/export.csv", get(export_deals))
        .route("/deals/{id}", get(deal_page))
        .route("/deals/{id}/edit", get(edit_deal_page).post(edit_deal_send))
        .route("/deals/{id}/stage", post(stage_send))
        .route("/deals/{id}/outcome", post(outcome_send))
        .route("/deals/{id}/lost", get(lost_page))
        .route("/deals/{id}/invoice", post(invoice_send))
        .route("/deals/{id}/delete", get(delete_deal_page).post(delete_deal_send))
        .route("/people", get(people_page))
        .route("/people/new", get(new_person_page).post(new_person_send))
        .route("/people/export.csv", get(export_people))
        .route("/people/{id}", get(person_page))
        .route("/people/{id}/edit", get(edit_person_page).post(edit_person_send))
        .route("/people/{id}/delete", get(delete_person_page).post(delete_person_send))
        .route("/tasks", get(tasks_page).post(new_task_send))
        .route("/tasks/{id}", post(task_send))
        .route("/notes", post(new_note_send))
        .route("/notes/{id}/delete", post(delete_note_send))
}
