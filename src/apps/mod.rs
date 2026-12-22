//! Every app lives in its own folder here and is switched on in `client.toml`.
//! This file is the only place that connects them to the rest of the program.

pub mod crm;
pub mod invoices;

use crate::auth::{Role, User};
use crate::config::Config;
use crate::db::Writer;
use crate::error::{AppError, Result};
use crate::{clients, App};
use axum::Router;
use maud::{html, Markup};

pub fn routes(config: &Config) -> Router<App> {
    let mut router = Router::new();
    if config.apps.crm {
        router = router.merge(crm::routes());
    }
    if config.apps.use_clients() {
        router = router.merge(clients::routes());
    }
    if config.apps.invoices {
        router = router.merge(invoices::routes());
    }
    router
}

/// Menu entries of the enabled apps: address, label and the role that sees it.
/// The first one a person may see is their start page.
pub fn menu(config: &Config) -> Vec<(&'static str, &'static str, Role)> {
    let mut menu = Vec::new();
    if config.apps.crm {
        menu.extend(crm::MENU);
    }
    if config.apps.use_clients() {
        menu.push(clients::MENU);
    }
    if config.apps.invoices {
        menu.push(invoices::MENU);
    }
    menu
}

/// What the enabled apps know about a client, for the client page.
pub fn client_sections(app: &App, user: &User, client: u64) -> Result<Markup> {
    let mut sections = Vec::new();
    if app.config.apps.crm {
        sections.push(crm::client_records(app, client)?);
    }
    if app.config.apps.invoices {
        sections.push(invoices::client_section(app, client)?);
    }
    if app.config.apps.crm {
        sections.push(crm::client_activity(app, user, client)?);
    }
    Ok(html! { @for section in sections { (section) } })
}

/// Called before a client is deleted. Refuses if an app still needs the client,
/// even one that is switched off, because its records are kept.
pub fn release_client(w: &Writer, client: u64) -> Result<()> {
    if invoices::has_client(w, client)? {
        return Err(AppError::conflict("This client has invoices, so it can't be deleted"));
    }
    if crm::has_client(w, client)? {
        return Err(AppError::conflict("This client has deals. Delete them first"));
    }
    crm::forget_client(w, client)?;
    Ok(())
}
