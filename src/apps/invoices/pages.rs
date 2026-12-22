//! Invoicing pages. They call the same functions as the JSON API.

use super::*;
use crate::clients::party_fields;
use crate::input::select_id;
use crate::money::currency_select;
use crate::export::{csv_file, Cell::{Plain, Text}};
use crate::ui::{badge, bare, confirm, error_text, field, heading, stat, textarea, Page, PageResult, Visitor};
use axum::extract::Query;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use maud::{html, Markup};

pub const MENU: (&str, &str, Role) = ("/invoices", "Invoices", Role::Editor);
const FILTERS: [(&str, &str); 5] = [("all", "All"), ("unpaid", "Unpaid"), ("overdue", "Overdue"), ("paid", "Paid"), ("draft", "Drafts")];
const ROWS: usize = 4;

type Fields = Vec<(String, String)>;

fn page<'a>(title: &'a str, current: &'a str) -> Page<'a> {
    Page { title, current, refresh_secs: None }
}

fn stage_badge(stage: Stage) -> Markup {
    let (class, icon) = match stage {
        Stage::Draft => ("", "✎"),
        Stage::Sent => ("", "…"),
        Stage::PartlyPaid => ("retry", "½"),
        Stage::Overdue => ("down", "!"),
        Stage::Paid => ("up", "✓"),
        Stage::Void => ("", "✕"),
    };
    badge(class, icon, stage.name())
}

#[derive(Deserialize)]
struct Filter {
    #[serde(default)]
    show: String,
}

async fn list_page(State(app): State<App>, Visitor(user): Visitor, Query(filter): Query<Filter>) -> PageResult {
    let Json(rows) = list(State(app.clone()), user.clone()).await?;
    let today = Date::today(&app.config);
    let open = || rows.iter().filter(|r| r.stage.is_open());
    let unpaid = money::sums(open().map(|r| (r.invoice.currency.as_str(), r.totals.due)));
    let overdue = money::sums(open().filter(|r| r.stage == Stage::Overdue).map(|r| (r.invoice.currency.as_str(), r.totals.due)));
    let received = money::sums(rows.iter().flat_map(|r| {
        r.invoice.payments.iter().filter(|p| p.date.same_month(today)).map(|p| (r.invoice.currency.as_str(), p.amount))
    }));
    let current = FILTERS.iter().find(|f| f.0 == filter.show).map_or("all", |f| f.0);
    let wanted = |r: &&Row| match current {
        "unpaid" => r.stage.is_open(),
        "overdue" => r.stage == Stage::Overdue,
        "paid" => r.stage == Stage::Paid,
        "draft" => r.stage == Stage::Draft,
        _ => true,
    };
    let shown: Vec<_> = rows.iter().filter(wanted).collect();
    let actions = html! { div class="row" {
        @if user.role == Role::Admin { a class="btn" href="/invoices/settings" { "Settings" } }
        a class="btn primary" href="/invoices/new" { "New invoice" }
    } };
    Ok(page("Invoices", "/invoices").show(&app, &user, html! {
        (heading("Invoices", "What you've billed and what's still owed", actions))
        @if rows.is_empty() {
            div class="card empty" {
                h2 { "No invoices yet" }
                p class="muted" { "First check your business details in Settings, then add a client and make an invoice." }
                a class="btn" href="/clients/new" { "Add a client" }
            }
        } @else {
            div class="stats amounts" { (stat("Unpaid", &unpaid)) (stat("Of that, overdue", &overdue)) (stat("Received this month", &received)) }
            div class="row between" {
                div class="tabs" role="group" aria-label="Filter" { @for (value, label) in FILTERS {
                    a href={ "/invoices?show=" (value) } aria-current=[(value == current).then_some("true")] { (label) }
                } }
                a class="btn" href="/invoices/export.csv" { "Download as spreadsheet (CSV)" }
            }
            div class="card scroll invoice-list" {
                @if shown.is_empty() { p class="muted" { "Nothing here." } }
                @else { table {
                    thead { tr { th { "Number" } th { "Client" } th { "Status" } th { "Due" } th class="num" { "Total" } th class="num" { "Owed" } } }
                    tbody { @for r in shown { tr {
                        td { a href={ "/invoices/" (r.invoice.id) } { (r.invoice.number()) } }
                        td { (r.client_name) }
                        td { (stage_badge(r.stage)) }
                        td { (r.invoice.due) }
                        td class="num" { (money::show(r.totals.total, &r.invoice.currency)) }
                        td class="num" { @if r.stage.is_open() { (money::show(r.totals.due, &r.invoice.currency)) } @else { "–" } }
                    } } }
                } }
            }
        }
    }))
}

/// The invoice itself, the same for you and for the client. Also what gets printed.
fn document(p: &Printable) -> Markup {
    let invoice = &p.invoice;
    let totals = invoice.totals();
    let show = |value| money::show(value, &invoice.currency);
    let party = |title: &str, party: &Party| html! { div {
        p class="muted small" { (title) }
        p { strong { (party.name) } }
        @if !party.address.is_empty() { p class="lines-kept" { (party.address) } }
        @if !party.email.is_empty() { p { (party.email) } }
        @if !party.tax_id.is_empty() { p { (party.tax_id) } }
    } };
    html! { div class="card document" {
        div class="row between" {
            h2 class="big" { "Invoice " (invoice.number()) }
            div { p { span class="muted" { "Date " } (invoice.date) } p { span class="muted" { "Due " } (invoice.due) } }
        }
        div class="pair" { (party("From", &p.from)) (party("Bill to", &p.to)) }
        div class="scroll" { table {
            thead { tr { th { "Description" } th class="num" { "Quantity" } th class="num" { "Price" } th class="num" { "Amount" } } }
            tbody { @for line in &invoice.lines { tr {
                td class="lines-kept" { (line.description) }
                td class="num" { (money::short(line.quantity, QUANTITY_DECIMALS)) }
                td class="num" { (money::grouped(line.price, &invoice.currency)) }
                td class="num" { (money::grouped(line.total(), &invoice.currency)) }
            } } }
        } }
        dl class="totals" {
            dt { "Subtotal" } dd { (show(totals.subtotal)) }
            @if invoice.tax_rate > 0 {
                dt { (invoice.tax_name) " " (money::short(invoice.tax_rate, RATE_DECIMALS)) "%" } dd { (show(totals.tax)) }
            }
            dt class="strong" { "Total" } dd class="strong" { (show(totals.total)) }
            @if totals.paid > 0 {
                dt { "Paid" } dd { (show(totals.paid)) }
                dt class="strong" { "Amount due" } dd class="strong" { (show(totals.due)) }
            }
        }
        @if !p.payment_details.is_empty() && invoice.status != Status::Void {
            p class="muted small" { "How to pay" } p class="lines-kept" { (p.payment_details) } br;
        }
        @if !invoice.notes.is_empty() { p class="muted small" { "Notes" } p class="lines-kept" { (invoice.notes) } }
    } }
}

/// Makes text safe inside a mailto: link.
fn escape(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~@".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

fn invoice_view(app: &App, user: &User, headers: &HeaderMap, id: u64, payment: Option<&PaymentInput>, error: &str) -> PageResult {
    let p = find(app, id)?;
    let (invoice, today) = (&p.invoice, Date::today(&app.config));
    let (stage, totals) = (invoice.stage(today), invoice.totals());
    let link = format!("/invoices/{id}");
    let scheme = if app.config.server.secure_cookies { "https" } else { "http" };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let shared = invoice.issued.as_ref().map(|i| format!("{scheme}://{host}/i/{}", i.token));
    let actions = html! { div class="row" {
        a class="btn" href={ (link) "/pdf" } { "PDF" }
        @match invoice.status {
            Status::Draft => {
                a class="btn" href={ (link) "/edit" } { "Edit" }
                a class="btn danger" href={ (link) "/delete" } { "Delete" }
                a class="btn primary" href={ (link) "/issue" } { "Issue invoice" }
            }
            Status::Issued if invoice.payments.is_empty() => { a class="btn danger" href={ (link) "/void" } { "Void" } }
            _ => {}
        }
    } };
    let title = if invoice.issued.is_some() { format!("Invoice {}", invoice.number()) } else { "Draft invoice".into() };
    Ok(page(&title, "/invoices").show(app, user, html! {
        div class="screen-only" {
            (heading(&title, &p.to.name, actions))
            p { (stage_badge(stage)) } br;
            @if let (Some(shared), Status::Issued) = (&shared, invoice.status) {
                div class="card" {
                    h2 { "Send it to the client" }
                    p class="muted" { "Anyone with this link can see this invoice and download the PDF. It isn't emailed for you." }
                    div class="row" {
                        input class="grow" type="text" readonly value=(shared) aria-label="Client link";
                        @let subject = format!("Invoice {} from {}", invoice.number(), p.from.name);
                        @let body = format!("Hello,\n\nHere is invoice {} for {}, due {}:\n{shared}\n\nThank you,\n{}",
                            invoice.number(), money::show(totals.total, &invoice.currency), invoice.due, p.from.name);
                        a class="btn" href={ "mailto:" (escape(&p.to.email)) "?subject=" (escape(&subject)) "&body=" (escape(&body)) } { "Write email" }
                    }
                }
            }
            @if !invoice.payments.is_empty() || stage.is_open() { div class="card" {
                h2 { "Payments" }
                @if !invoice.payments.is_empty() { table { tbody { @for paid in &invoice.payments { tr {
                    td { (paid.date) } td { (paid.note) } td class="num" { (money::show(paid.amount, &invoice.currency)) }
                    td class="num" { form method="post" action={ (link) "/payments/" (paid.id) "/delete" } { button class="btn danger" { "Remove" } } }
                } } } } br; }
                @if stage.is_open() {
                    @let decimals = money::decimals(&invoice.currency).unwrap_or(2);
                    @let (amount, date) = (money::plain(totals.due, decimals), today.iso());
                    form method="post" action={ (link) "/payments" } class="inline" {
                        (field("Amount received", "amount", payment.map_or(&amount, |p| &p.amount)))
                        (field("Date", "date", payment.map_or(&date, |p| &p.date)).date())
                        (field("Note", "note", payment.map_or("", |p| &p.note)).optional())
                        button class="btn primary" { "Record payment" }
                    }
                    (error_text(error))
                }
            } }
        }
        (document(&p))
    }))
}

async fn invoice_page(State(app): State<App>, Visitor(user): Visitor, headers: HeaderMap, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    invoice_view(&app, &user, &headers, id, None, "")
}

async fn payment_send(
    State(app): State<App>, Visitor(user): Visitor, headers: HeaderMap, Path(id): Path<u64>, Form(body): Form<PaymentInput>,
) -> PageResult<Response> {
    Ok(match add_payment(State(app.clone()), user.clone(), Path(id), Json(body.clone())).await {
        Ok(_) => Redirect::to(&format!("/invoices/{id}")).into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => {
            (e.status, invoice_view(&app, &user, &headers, id, Some(&body), &e.message)?).into_response()
        }
        Err(e) => return Err(e.into()),
    })
}

async fn payment_delete_send(State(app): State<App>, Visitor(user): Visitor, Path((id, payment)): Path<(u64, u64)>) -> PageResult<Redirect> {
    let _ = remove_payment(State(app), user, Path((id, payment))).await?;
    Ok(Redirect::to(&format!("/invoices/{id}")))
}

impl InvoiceInput {
    fn filled(i: &Invoice) -> Self {
        let decimals = money::decimals(&i.currency).unwrap_or(2);
        let lines = i.lines.iter().map(|l| LineInput {
            description: l.description.clone(), quantity: money::short(l.quantity, QUANTITY_DECIMALS), price: money::plain(l.price, decimals),
        });
        Self {
            client_id: i.client_id, date: i.date.iso(), due: i.due.iso(), currency: i.currency.clone(),
            tax_rate: Some(money::short(i.tax_rate, RATE_DECIMALS)), notes: i.notes.clone(), lines: lines.collect(),
        }
    }

    /// Browsers send each row's three fields in order under the same three names.
    fn from_fields(fields: Fields) -> Self {
        let mut input = Self::default();
        for (name, value) in fields {
            match name.as_str() {
                "client_id" => input.client_id = value.parse().unwrap_or(0),
                "date" => input.date = value,
                "due" => input.due = value,
                "currency" => input.currency = value,
                "tax_rate" => input.tax_rate = Some(value),
                "notes" => input.notes = value,
                "description" => input.lines.push(LineInput { description: value, ..LineInput::default() }),
                "quantity" => if let Some(line) = input.lines.last_mut() { line.quantity = value },
                "price" => if let Some(line) = input.lines.last_mut() { line.price = value },
                _ => {}
            }
        }
        input
    }
}

fn invoice_form(app: &App, user: &User, form: &InvoiceInput, id: Option<u64>, empty_rows: usize, error: &str) -> PageResult {
    let (clients, business) = app.db.read(|r| Ok((clients::options(r)?, business_in(r, &app.config)?)))?;
    let title = if id.is_some() { "Edit draft" } else { "New invoice" };
    if clients.is_empty() {
        return Ok(page(title, "/invoices").show(app, user, html! {
            (heading(title, "", html! {}))
            div class="card empty" { h2 { "Add a client first" } br; a class="btn primary" href="/clients/new" { "Add a client" } }
        }));
    }
    let back = id.map_or_else(|| "/invoices".into(), |id| format!("/invoices/{id}"));
    let due_hint = format!("Empty: {} days after the invoice date", business.terms_days);
    let tax_label = format!("{} rate (%)", business.tax_name);
    let blank = LineInput::default();
    Ok(page(title, "/invoices").show(app, user, html! {
        (heading(title, "It stays a draft until you issue it", html! {}))
        form method="post" class="card" {
            // Pressing Enter uses the first button, so this one must be Save.
            button class="unseen" tabindex="-1" aria-hidden="true" { "Save" }
            div class="pair" {
                (select_id("Client", "client_id", "Choose…", &clients, form.client_id))
                (currency_select(if form.currency.is_empty() { &business.currency } else { &form.currency }))
                (field("Invoice date", "date", &form.date).date().hint("Shown on the invoice"))
                (field("Due date", "due", &form.due).date().optional().hint(&due_hint))
            }
            h2 { "Lines" }
            p class="muted small" { "Leave quantity empty for 1. Use a negative price for a discount. Unused rows are skipped." }
            div class="line-rows" {
                @for title in ["Description", "Quantity", "Price"] { span class="muted small" { (title) } }
                @for (i, line) in form.lines.iter().chain(std::iter::repeat_n(&blank, empty_rows)).enumerate() {
                    textarea name="description" placeholder="Description" rows="1" aria-label={ "Line " (i + 1) " description" } { (line.description) }
                    input name="quantity" placeholder="Quantity" inputmode="decimal" autocomplete="off" value=(line.quantity) aria-label={ "Line " (i + 1) " quantity" };
                    input name="price" placeholder="Price" inputmode="decimal" autocomplete="off" value=(line.price) aria-label={ "Line " (i + 1) " price" };
                }
            }
            button class="btn" name="more" value="1" formnovalidate { "Add more rows" } br; br;
            div class="pair" {
                (field(&tax_label, "tax_rate", form.tax_rate.as_deref().unwrap_or(&money::short(business.tax_rate, RATE_DECIMALS))))
            }
            (textarea("Notes", "notes", &form.notes, "Optional, printed at the bottom"))
            (error_text(error))
            div class="row" { button class="btn primary" { "Save draft" } a class="btn" href=(back) { "Cancel" } }
        }
    }))
}

#[derive(Deserialize)]
struct ForClient {
    #[serde(default)]
    client: u64,
}

async fn new_page(State(app): State<App>, Visitor(user): Visitor, Query(query): Query<ForClient>) -> PageResult {
    user.need(Role::Editor)?;
    let form = InvoiceInput { client_id: query.client, date: Date::today(&app.config).iso(), ..InvoiceInput::default() };
    invoice_form(&app, &user, &form, None, ROWS, "")
}

async fn edit_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let invoice = find(&app, id)?.invoice;
    need_draft(&invoice)?;
    invoice_form(&app, &user, &InvoiceInput::filled(&invoice), Some(id), 2, "")
}

async fn save(app: App, user: User, id: Option<u64>, fields: Fields) -> PageResult<Response> {
    user.need(Role::Editor)?;
    let more = fields.iter().any(|(name, _)| name == "more");
    let form = InvoiceInput::from_fields(fields);
    if more {
        let room = MAX_LINES.saturating_sub(form.lines.len()).min(ROWS);
        return Ok(invoice_form(&app, &user, &form, id, room, "")?.into_response());
    }
    let (state, body) = (State(app.clone()), Json(form.clone()));
    let saved = match id {
        Some(id) => update(state, user.clone(), Path(id), body).await,
        None => create(state, user.clone(), body).await,
    };
    Ok(match saved {
        Ok(Json(invoice)) => Redirect::to(&format!("/invoices/{}", invoice.id)).into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => {
            (e.status, invoice_form(&app, &user, &form, id, 0, &e.message)?).into_response()
        }
        Err(e) => return Err(e.into()),
    })
}

async fn new_send(State(app): State<App>, Visitor(user): Visitor, Form(fields): Form<Fields>) -> PageResult<Response> {
    save(app, user, None, fields).await
}

async fn edit_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(fields): Form<Fields>) -> PageResult<Response> {
    save(app, user, Some(id), fields).await
}

async fn issue_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let p = find(&app, id)?;
    need_draft(&p.invoice)?;
    let business = app.db.read(|r| business_in(r, &app.config))?;
    let total = money::show(p.invoice.totals().total, &p.invoice.currency);
    Ok(page("Issue invoice", "/invoices").show(&app, &user, html! {
        (heading("Issue this invoice?", "", html! {}))
        div class="card narrow" {
            p { "It gets number " strong { (business.number()) } " and a private link for " strong { (p.to.name) } ". The total is " strong { (total) } "." } br;
            p { "After that it can't be edited or deleted, only paid or voided." } br;
            form method="post" class="row" { button class="btn primary" { "Issue invoice" } a class="btn" href={ "/invoices/" (id) } { "Cancel" } }
        }
    }))
}

async fn issue_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let _ = issue(State(app), user, Path(id)).await?;
    Ok(Redirect::to(&format!("/invoices/{id}")))
}

async fn void_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let title = format!("Void invoice {}?", find(&app, id)?.invoice.number());
    let text = "It stays in your records, marked as void, and is no longer owed. This can't be undone.";
    Ok(page("Void invoice", "/invoices").show(&app, &user, confirm(&title, text, "Void invoice", &format!("/invoices/{id}"))))
}

async fn void_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let _ = void(State(app), user, Path(id)).await?;
    Ok(Redirect::to(&format!("/invoices/{id}")))
}

async fn delete_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    need_draft(&find(&app, id)?.invoice)?;
    let body = confirm("Delete this draft?", "This can't be undone.", "Delete", &format!("/invoices/{id}"));
    Ok(page("Delete draft", "/invoices").show(&app, &user, body))
}

async fn delete_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let _ = remove(State(app), user, Path(id)).await?;
    Ok(Redirect::to("/invoices"))
}

fn pdf_file(app: &App, p: &Printable) -> PageResult<Response> {
    let missing = pdf::missing(p);
    if !missing.is_empty() {
        let shown: String = missing.chars().take(20).collect();
        return Err(AppError::invalid(format!(
            "The PDF can't show these characters yet: {shown} Open the invoice and print it from your browser instead, which can also save a PDF."
        )).into());
    }
    let bytes = pdf::draw(p, p.invoice.stage(Date::today(&app.config)), &app.config.colors.primary);
    let name: String = p.invoice.number().chars().map(|c| if c.is_ascii_alphanumeric() || "-_".contains(c) { c } else { '-' }).collect();
    Ok(([
        (header::CONTENT_TYPE, "application/pdf".to_owned()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"Invoice-{name}.pdf\"")),
    ], bytes).into_response())
}

async fn pdf_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> {
    user.need(Role::Editor)?;
    pdf_file(&app, &find(&app, id)?)
}

/// The client's private link. Needs no sign-in.
async fn shared_page(State(app): State<App>, Path(token): Path<String>) -> PageResult<Response> {
    let p = find_by_token(&app, &token)?;
    let body = bare(&app, &format!("Invoice {}", p.invoice.number()), None, html! { div class="public" {
        div class="row between screen-only" {
            (stage_badge(p.invoice.stage(Date::today(&app.config))))
            a class="btn primary" href={ "/i/" (token) "/pdf" } { "Download PDF" }
        }
        (document(&p))
    } });
    Ok(([("x-robots-tag", "noindex")], body).into_response())
}

async fn shared_pdf(State(app): State<App>, Path(token): Path<String>) -> PageResult<Response> {
    pdf_file(&app, &find_by_token(&app, &token)?)
}

async fn export(State(app): State<App>, Visitor(user): Visitor) -> PageResult<Response> {
    let Json(rows) = list(State(app), user).await?;
    let titles = "Number,Client,Status,Date,Due,Currency,Subtotal,Tax,Total,Paid,Owed";
    Ok(csv_file("invoices.csv", titles, rows.iter().map(|r| {
        let decimals = money::decimals(&r.invoice.currency).unwrap_or(2);
        let owed = if r.stage.is_open() { r.totals.due } else { 0 };
        let mut cells = vec![Text(r.invoice.number()), Text(&r.client_name)];
        let known = [r.stage.name().into(), r.invoice.date.iso(), r.invoice.due.iso(), r.invoice.currency.clone()];
        cells.extend(known.map(Plain));
        cells.extend([r.totals.subtotal, r.totals.tax, r.totals.total, r.totals.paid, owed].map(|v| Plain(money::plain(v, decimals))));
        cells
    })))
}

/// This client's invoices, for the client page.
pub fn client_section(app: &App, client: u64) -> Result<Markup> {
    let rows = app.db.read(|r| load_rows(r, Date::today(&app.config)))?;
    let rows: Vec<_> = rows.iter().filter(|r| r.invoice.client_id == client).collect();
    Ok(html! { div class="card scroll" {
        div class="row between" { h2 { "Invoices" } a class="btn" href={ "/invoices/new?client=" (client) } { "New invoice" } }
        @if rows.is_empty() { p class="muted" { "None yet." } }
        @else { table { tbody { @for r in rows { tr {
            td { a href={ "/invoices/" (r.invoice.id) } { (r.invoice.number()) } }
            td { (stage_badge(r.stage)) }
            td { (r.invoice.date) }
            td class="num" { (money::show(r.totals.total, &r.invoice.currency)) }
        } } } } }
    } })
}

/// A link to one invoice, or nothing if it no longer exists.
pub fn link(app: &App, id: u64) -> Result<Option<Markup>> {
    let invoice: Option<Invoice> = app.db.read(|r| r.get(INVOICES, id))?;
    Ok(invoice.map(|i| html! {
        a href={ "/invoices/" (id) } { @if i.issued.is_some() { (i.number()) } @else { "Draft invoice" } }
        " " (stage_badge(i.stage(Date::today(&app.config))))
    }))
}

#[derive(Clone, Deserialize)]
struct SettingsForm {
    name: String,
    address: String,
    email: String,
    tax_id: String,
    currency: String,
    tax_name: String,
    tax_rate: String,
    terms_days: String,
    payment_details: String,
    prefix: String,
    next_number: String,
}

impl SettingsForm {
    fn filled(b: Business) -> Self {
        Self {
            name: b.party.name, address: b.party.address, email: b.party.email, tax_id: b.party.tax_id,
            currency: b.currency, tax_name: b.tax_name, tax_rate: money::short(b.tax_rate, RATE_DECIMALS),
            terms_days: b.terms_days.to_string(), payment_details: b.payment_details, prefix: b.prefix,
            next_number: b.next_number.to_string(),
        }
    }

    fn business(self) -> Result<Business> {
        let whole = |label: &str| AppError::invalid(format!("{label} must be a whole number"));
        Ok(Business {
            party: Party { name: self.name, address: self.address, email: self.email, tax_id: self.tax_id },
            currency: self.currency, tax_name: self.tax_name, tax_rate: rate(&self.tax_rate)?,
            terms_days: self.terms_days.trim().parse().map_err(|_| whole("Payment time"))?,
            payment_details: self.payment_details, prefix: self.prefix,
            next_number: self.next_number.trim().parse().map_err(|_| whole("Next number"))?,
        })
    }
}

fn settings_form(app: &App, user: &User, form: &SettingsForm, error: &str) -> Markup {
    let party = Party { name: form.name.clone(), address: form.address.clone(), email: form.email.clone(), tax_id: form.tax_id.clone() };
    page("Invoice settings", "/invoices").show(app, user, html! {
        (heading("Invoice settings", "Used on drafts and new invoices. Issued ones don't change.", html! {}))
        form method="post" class="card narrow" {
            h2 { "Your business" }
            (party_fields(&party))
            (textarea("How to pay you", "payment_details", &form.payment_details, "Bank account or other instructions, printed on every invoice"))
            h2 { "Defaults for new invoices" }
            div class="pair" {
                (currency_select(&form.currency))
                (field("Days to pay", "terms_days", &form.terms_days).number(0, 365))
                (field("Tax name", "tax_name", &form.tax_name).hint("Like VAT or GST"))
                (field("Tax rate (%)", "tax_rate", &form.tax_rate).hint("0 for no tax"))
            }
            h2 { "Numbering" }
            div class="pair" {
                (field("Prefix", "prefix", &form.prefix).optional().hint("Like INV- or 2026/"))
                (field("Next number", "next_number", &form.next_number).number(1, 999_999_999).hint("Raise it to continue from another system"))
            }
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href="/invoices" { "Cancel" } }
        }
    })
}

async fn settings_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    user.need(Role::Admin)?;
    let form = SettingsForm::filled(app.db.read(|r| business_in(r, &app.config))?);
    Ok(settings_form(&app, &user, &form, ""))
}

async fn settings_send(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<SettingsForm>) -> PageResult<Response> {
    user.need(Role::Admin)?;
    let saved = match form.clone().business() {
        Ok(business) => save_business(State(app.clone()), user.clone(), Json(business)).await,
        Err(e) => Err(e),
    };
    Ok(match saved {
        Ok(_) => Redirect::to("/invoices").into_response(),
        Err(e) => (e.status, settings_form(&app, &user, &form, &e.message)).into_response(),
    })
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/invoices", get(list_page))
        .route("/invoices/new", get(new_page).post(new_send))
        .route("/invoices/settings", get(settings_page).post(settings_send))
        .route("/invoices/export.csv", get(export))
        .route("/invoices/{id}", get(invoice_page))
        .route("/invoices/{id}/edit", get(edit_page).post(edit_send))
        .route("/invoices/{id}/delete", get(delete_page).post(delete_send))
        .route("/invoices/{id}/issue", get(issue_page).post(issue_send))
        .route("/invoices/{id}/void", get(void_page).post(void_send))
        .route("/invoices/{id}/payments", post(payment_send))
        .route("/invoices/{id}/payments/{payment}/delete", post(payment_delete_send))
        .route("/invoices/{id}/pdf", get(pdf_page))
        .route("/i/{token}", get(shared_page))
        .route("/i/{token}/pdf", get(shared_pdf))
}
