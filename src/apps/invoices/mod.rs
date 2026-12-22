//! Invoicing: clients, invoices, PDFs, payments and a private link for each client.
//!
//! A draft can be edited freely. Issuing gives it the next number and freezes
//! it: names, prices and tax stay as they were, even if the client moves later.
//! An issued invoice is never edited or deleted, only paid or voided.

mod pages;
mod pdf;
#[cfg(test)]
mod tests;

pub use pages::{client_section, MENU};
pub use pages::link;

use crate::auth::{random_token, Role, User};
use crate::config::Config;
use crate::date::Date;
use crate::db::{require, Reader, Writer};
use crate::error::{AppError, Result};
use crate::clients::{self, Party};
use crate::input::{date, text};
use crate::money::{amount, currency_decimals};
use crate::{money, now_ms, App};
use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use money::{divide, QUANTITY_DECIMALS, RATE_DECIMALS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const INVOICES: &str = "invoices";
const BUSINESS: &str = "invoice_business";
const ONLY: u64 = 1;
const MAX_LINES: usize = 100;
/// Far above any real invoice, far below what the arithmetic can hold.
const MAX_TOTAL: i128 = 1_000_000_000_000_000;

/// The sender's details and the defaults for new invoices.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Business {
    #[serde(flatten)]
    pub party: Party,
    pub currency: String,
    /// "VAT", "GST" or whatever the tax is called.
    pub tax_name: String,
    /// In hundredths of a percent: 2000 is 20%.
    pub tax_rate: i64,
    pub terms_days: u32,
    /// Bank account or other instructions, printed on every invoice.
    pub payment_details: String,
    pub prefix: String,
    pub next_number: u64,
}

impl Business {
    fn new(config: &Config) -> Self {
        Self {
            party: Party { name: config.client.name.clone(), ..Party::default() },
            currency: "USD".into(), tax_name: "Tax".into(), tax_rate: 0, terms_days: 14,
            payment_details: String::new(), prefix: "INV-".into(), next_number: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Line {
    pub description: String,
    /// In thousandths: 1500 is 1.5.
    pub quantity: i64,
    pub price: i64,
}

impl Line {
    pub fn total(&self) -> i64 {
        divide(i128::from(self.quantity) * i128::from(self.price), 10i128.pow(QUANTITY_DECIMALS)) as i64
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Payment {
    pub id: u64,
    pub date: Date,
    pub amount: i64,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Draft,
    Issued,
    Void,
}

/// Fixed when the invoice is issued.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issued {
    pub number: String,
    pub from: Party,
    pub to: Party,
    pub payment_details: String,
    /// Secret part of the client's link.
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invoice {
    pub id: u64,
    pub created: u64,
    pub client_id: u64,
    pub status: Status,
    pub date: Date,
    pub due: Date,
    pub currency: String,
    pub tax_name: String,
    pub tax_rate: i64,
    pub notes: String,
    pub lines: Vec<Line>,
    pub payments: Vec<Payment>,
    pub issued: Option<Issued>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Totals {
    pub subtotal: i64,
    pub tax: i64,
    pub total: i64,
    pub paid: i64,
    pub due: i64,
}

/// What people want to know at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Draft,
    Sent,
    PartlyPaid,
    Overdue,
    Paid,
    Void,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::Draft => "Draft",
            Stage::Sent => "Unpaid",
            Stage::PartlyPaid => "Partly paid",
            Stage::Overdue => "Overdue",
            Stage::Paid => "Paid",
            Stage::Void => "Void",
        }
    }
    fn is_open(self) -> bool {
        matches!(self, Stage::Sent | Stage::PartlyPaid | Stage::Overdue)
    }
}

impl Invoice {
    pub fn totals(&self) -> Totals {
        let subtotal: i64 = self.lines.iter().map(Line::total).sum();
        let tax = divide(i128::from(subtotal) * i128::from(self.tax_rate), 100 * 10i128.pow(RATE_DECIMALS)) as i64;
        let paid = self.payments.iter().map(|p| p.amount).sum();
        Totals { subtotal, tax, total: subtotal + tax, paid, due: subtotal + tax - paid }
    }

    pub fn stage(&self, today: Date) -> Stage {
        let totals = self.totals();
        match self.status {
            Status::Draft => Stage::Draft,
            Status::Void => Stage::Void,
            Status::Issued if totals.due <= 0 => Stage::Paid,
            Status::Issued if self.due < today => Stage::Overdue,
            Status::Issued if totals.paid > 0 => Stage::PartlyPaid,
            Status::Issued => Stage::Sent,
        }
    }

    fn number(&self) -> &str {
        self.issued.as_ref().map_or("Draft", |i| &i.number)
    }
}

/// An invoice with the details to print: frozen ones once issued, current ones before.
pub struct Printable {
    pub invoice: Invoice,
    pub from: Party,
    pub to: Party,
    pub payment_details: String,
}

/// An invoice as typed. Numbers are text, so "10.10" is read exactly.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct InvoiceInput {
    pub client_id: u64,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub due: String,
    #[serde(default)]
    pub currency: String,
    #[serde(default)]
    pub tax_rate: Option<String>,
    #[serde(default)]
    pub notes: String,
    pub lines: Vec<LineInput>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LineInput {
    pub description: String,
    #[serde(default)]
    pub quantity: String,
    pub price: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PaymentInput {
    #[serde(default)]
    pub date: String,
    pub amount: String,
    #[serde(default)]
    pub note: String,
}

fn rate(value: &str) -> Result<i64> {
    let rate = amount(value, "Tax rate", RATE_DECIMALS)?;
    if (0..=10_000).contains(&rate) { Ok(rate) } else { Err(AppError::invalid("Tax rate must be 0 to 100")) }
}

impl Business {
    /// The number the next issued invoice gets.
    fn number(&self) -> String {
        format!("{}{:04}", self.prefix, self.next_number)
    }

    fn cleaned(self) -> Result<Self> {
        currency_decimals(&self.currency)?;
        let business = Self {
            party: self.party.cleaned()?,
            tax_name: text(&self.tax_name, "Tax name", 20)?,
            payment_details: text(&self.payment_details, "Payment details", 1000)?,
            prefix: text(&self.prefix, "Number prefix", 20)?,
            ..self
        };
        if business.tax_name.is_empty() {
            return Err(AppError::invalid("Enter what the tax is called, like VAT"));
        }
        if !(0..=10_000).contains(&business.tax_rate) {
            return Err(AppError::invalid("Tax rate must be 0 to 100"));
        }
        if business.terms_days > 365 {
            return Err(AppError::invalid("Payment time must be 0 to 365 days"));
        }
        if !(1..=999_999_999).contains(&business.next_number) {
            return Err(AppError::invalid("Next number must be 1 or more"));
        }
        Ok(business)
    }
}

impl InvoiceInput {
    /// Checks everything and fills an invoice with it.
    fn apply(&self, invoice: &mut Invoice, business: &Business) -> Result<()> {
        let currency = if self.currency.is_empty() { &business.currency } else { &self.currency };
        let decimals = currency_decimals(currency)?;
        invoice.client_id = self.client_id;
        invoice.currency = currency.clone();
        invoice.date = date(&self.date, "Invoice date")?.unwrap_or(invoice.date);
        invoice.due = date(&self.due, "Due date")?.unwrap_or(invoice.date.plus_days(business.terms_days));
        if invoice.due < invoice.date {
            return Err(AppError::invalid("The due date is before the invoice date"));
        }
        invoice.tax_name = business.tax_name.clone();
        invoice.tax_rate = self.tax_rate.as_ref().map_or(Ok(business.tax_rate), |r| rate(r))?;
        invoice.notes = text(&self.notes, "Notes", 2000)?;
        invoice.lines.clear();
        let mut sum = 0i128;
        for (i, line) in self.lines.iter().enumerate() {
            if [&line.description, &line.quantity, &line.price].iter().all(|t| t.trim().is_empty()) {
                continue; // an unused row
            }
            let row = format!("Line {}", i + 1);
            let description = text(&line.description, &format!("{row}: description"), 500)?;
            if description.is_empty() {
                return Err(AppError::invalid(format!("{row}: enter a description")));
            }
            let quantity = match line.quantity.trim() {
                "" => 1000,
                typed => amount(typed, &format!("{row}: quantity"), QUANTITY_DECIMALS)?,
            };
            if !(1..=1_000_000_000).contains(&quantity) {
                return Err(AppError::invalid(format!("{row}: quantity must be above 0 and at most 1000000")));
            }
            let price = amount(&line.price, &format!("{row}: price"), decimals)?;
            sum += (i128::from(quantity) * i128::from(price)).abs() / 1000;
            if sum > MAX_TOTAL {
                return Err(AppError::invalid("The total is too large"));
            }
            invoice.lines.push(Line { description, quantity, price });
        }
        if invoice.lines.is_empty() {
            return Err(AppError::invalid("Add at least one line"));
        }
        if invoice.lines.len() > MAX_LINES {
            return Err(AppError::invalid(format!("An invoice can have at most {MAX_LINES} lines")));
        }
        if invoice.totals().total < 0 {
            return Err(AppError::invalid("The total can't be below zero"));
        }
        Ok(())
    }
}

fn business_in(r: &Reader, config: &Config) -> Result<Business> {
    Ok(r.get(BUSINESS, ONLY)?.unwrap_or_else(|| Business::new(config)))
}

fn business_for_write(w: &Writer, config: &Config) -> Result<Business> {
    Ok(w.get(BUSINESS, ONLY)?.unwrap_or_else(|| Business::new(config)))
}

fn load_printable(r: &Reader, config: &Config, invoice: Invoice) -> Result<Printable> {
    if let Some(issued) = invoice.issued.clone() {
        return Ok(Printable { invoice, from: issued.from, to: issued.to, payment_details: issued.payment_details });
    }
    let business = business_in(r, config)?;
    let client = clients::find(r, invoice.client_id)?;
    Ok(Printable { invoice, from: business.party, to: client.party, payment_details: business.payment_details })
}

fn find(app: &App, id: u64) -> Result<Printable> {
    app.db.read(|r| load_printable(r, &app.config, require(r.get(INVOICES, id)?, "Invoice")?))
}

/// For the client's private link. Compares every token fully, so timing gives no hints.
fn find_by_token(app: &App, token: &str) -> Result<Printable> {
    let same = |a: &str| a.len() == token.len() && a.bytes().zip(token.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0;
    app.db.read(|r| {
        let all: Vec<Invoice> = r.list(INVOICES)?;
        let mut found = None;
        for invoice in all {
            if invoice.issued.as_ref().is_some_and(|i| same(&i.token)) {
                found = Some(invoice);
            }
        }
        load_printable(r, &app.config, require(found, "Invoice")?)
    })
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    invoice: Invoice,
    client_name: String,
    stage: Stage,
    totals: Totals,
}

/// Newest first.
fn load_rows(r: &Reader, today: Date) -> Result<Vec<Row>> {
    let clients = clients::all(r)?;
    let name = |i: &Invoice| match &i.issued {
        Some(issued) => issued.to.name.clone(),
        None => clients.iter().find(|c| c.id == i.client_id).map_or_else(String::new, |c| c.party.name.clone()),
    };
    let all: Vec<Invoice> = r.list(INVOICES)?;
    Ok(all.into_iter().rev().map(|i| Row { client_name: name(&i), stage: i.stage(today), totals: i.totals(), invoice: i }).collect())
}

fn row(r: &Reader, config: &Config, invoice: Invoice) -> Result<Row> {
    let today = Date::today(config);
    let printable = load_printable(r, config, invoice)?;
    let (stage, totals) = (printable.invoice.stage(today), printable.invoice.totals());
    Ok(Row { client_name: printable.to.name, stage, totals, invoice: printable.invoice })
}

async fn list(State(app): State<App>, user: User) -> Result<Json<Vec<Row>>> {
    user.need(Role::Editor)?;
    app.db.read(|r| load_rows(r, Date::today(&app.config))).map(Json)
}

async fn get_one(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Row>> {
    user.need(Role::Editor)?;
    app.db.read(|r| row(r, &app.config, require(r.get(INVOICES, id)?, "Invoice")?)).map(Json)
}

/// Saves a new draft. The CRM uses it too, to turn a won deal into an invoice.
pub fn add_draft(w: &Writer, config: &Config, input: &InvoiceInput) -> Result<Invoice> {
    let today = Date::today(config);
    let mut invoice = Invoice {
        id: 0, created: now_ms(), client_id: 0, status: Status::Draft, date: today, due: today,
        currency: String::new(), tax_name: String::new(), tax_rate: 0, notes: String::new(),
        lines: vec![], payments: vec![], issued: None,
    };
    input.apply(&mut invoice, &business_for_write(w, config)?)?;
    clients::chosen(w, invoice.client_id)?;
    invoice.id = w.next_id(INVOICES)?;
    w.put(INVOICES, invoice.id, &invoice)?;
    Ok(invoice)
}

/// The invoice's status, or nothing if it was a draft that has been deleted.
pub fn status_for_write(w: &Writer, id: u64) -> Result<Option<Status>> {
    Ok(w.get::<Invoice>(INVOICES, id)?.map(|i| i.status))
}

pub fn has_client(w: &Writer, client: u64) -> Result<bool> {
    Ok(w.list::<Invoice>(INVOICES)?.iter().any(|i| i.client_id == client))
}

pub fn default_currency(r: &Reader, config: &Config) -> Result<String> {
    Ok(business_in(r, config)?.currency)
}

async fn create(State(app): State<App>, user: User, Json(body): Json<InvoiceInput>) -> Result<Json<Invoice>> {
    user.need(Role::Editor)?;
    app.db.write(|w| add_draft(w, &app.config, &body)).map(Json)
}

/// Loads an invoice, changes it and saves it, all as one step.
fn change(app: &App, id: u64, f: impl FnOnce(&Writer, &mut Invoice) -> Result<()>) -> Result<Json<Invoice>> {
    app.db.write(|w| {
        let mut invoice: Invoice = require(w.get(INVOICES, id)?, "Invoice")?;
        f(w, &mut invoice)?;
        w.put(INVOICES, id, &invoice)?;
        Ok(Json(invoice))
    })
}

fn need_draft(invoice: &Invoice) -> Result<()> {
    if invoice.status == Status::Draft {
        return Ok(());
    }
    Err(AppError::conflict("An issued invoice can't be changed. Void it and make a new one"))
}

async fn update(State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<InvoiceInput>) -> Result<Json<Invoice>> {
    user.need(Role::Editor)?;
    change(&app, id, |w, invoice| {
        need_draft(invoice)?;
        body.apply(invoice, &business_for_write(w, &app.config)?)?;
        clients::chosen(w, invoice.client_id).map(|_| ())
    })
}

async fn remove(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        need_draft(&require(w.get(INVOICES, id)?, "Invoice")?)?;
        w.delete(INVOICES, id)?;
        Ok(Json(json!({ "ok": true })))
    })
}

fn number_is_used(w: &Writer, number: &str) -> Result<bool> {
    Ok(w.list::<Invoice>(INVOICES)?.iter().any(|i| i.issued.as_ref().is_some_and(|i| i.number == number)))
}

/// Gives a draft the next number and freezes it.
async fn issue(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Invoice>> {
    user.need(Role::Editor)?;
    let token = random_token()?;
    change(&app, id, |w, invoice| {
        if invoice.status != Status::Draft {
            return Err(AppError::conflict("This invoice is already issued"));
        }
        if invoice.totals().total <= 0 {
            return Err(AppError::invalid("The total must be above zero before it can be issued"));
        }
        let mut business = business_for_write(w, &app.config)?;
        let number = business.number();
        if number_is_used(w, &number)? {
            let message = format!("{number} is already used. An admin can change the next number in the invoice settings");
            return Err(AppError::conflict(message));
        }
        business.next_number += 1;
        w.put(BUSINESS, ONLY, &business)?;
        invoice.status = Status::Issued;
        invoice.issued = Some(Issued {
            number, token, to: clients::chosen(w, invoice.client_id)?.party,
            from: business.party, payment_details: business.payment_details,
        });
        Ok(())
    })
}

async fn void(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Invoice>> {
    user.need(Role::Editor)?;
    change(&app, id, |_, invoice| {
        if invoice.status != Status::Issued {
            return Err(AppError::conflict("Only an issued invoice can be voided"));
        }
        if !invoice.payments.is_empty() {
            return Err(AppError::conflict("Remove its payments first"));
        }
        invoice.status = Status::Void;
        Ok(())
    })
}

async fn add_payment(
    State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<PaymentInput>,
) -> Result<Json<Invoice>> {
    user.need(Role::Editor)?;
    change(&app, id, |_, invoice| {
        if invoice.status != Status::Issued {
            return Err(AppError::conflict("Only an issued invoice can be paid"));
        }
        let amount = amount(&body.amount, "Amount", currency_decimals(&invoice.currency)?)?;
        let due = invoice.totals().due;
        if amount <= 0 || amount > due {
            return Err(AppError::invalid(format!("Amount must be above zero and at most {}", money::show(due, &invoice.currency))));
        }
        let date = date(&body.date, "Payment date")?.unwrap_or(Date::today(&app.config));
        let id = invoice.payments.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        invoice.payments.push(Payment { id, date, amount, note: text(&body.note, "Note", 200)? });
        Ok(())
    })
}

async fn remove_payment(State(app): State<App>, user: User, Path((id, payment)): Path<(u64, u64)>) -> Result<Json<Invoice>> {
    user.need(Role::Editor)?;
    change(&app, id, |_, invoice| {
        let before = invoice.payments.len();
        invoice.payments.retain(|p| p.id != payment);
        if invoice.payments.len() == before { Err(AppError::not_found("Payment")) } else { Ok(()) }
    })
}

async fn get_business(State(app): State<App>, user: User) -> Result<Json<Business>> {
    user.need(Role::Editor)?;
    app.db.read(|r| business_in(r, &app.config)).map(Json)
}

async fn save_business(State(app): State<App>, user: User, Json(body): Json<Business>) -> Result<Json<Business>> {
    user.need(Role::Admin)?;
    let business = body.cleaned()?;
    app.db.write(|w| {
        // Someone may have issued an invoice since this form was opened.
        if number_is_used(w, &business.number())? {
            return Err(AppError::conflict(format!("{} is already used. Choose a higher next number", business.number())));
        }
        w.put(BUSINESS, ONLY, &business)
    })?;
    Ok(Json(business))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/invoices", get(list).post(create))
        .route("/api/invoices/{id}", get(get_one).put(update).delete(remove))
        .route("/api/invoices/{id}/issue", post(issue))
        .route("/api/invoices/{id}/void", post(void))
        .route("/api/invoices/{id}/payments", post(add_payment))
        .route("/api/invoices/{id}/payments/{payment}", delete(remove_payment))
        .route("/api/invoice-settings", get(get_business).put(save_business))
        .merge(pages::routes())
}
