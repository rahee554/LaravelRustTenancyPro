//! The console's pages.

pub(crate) mod abandon;
mod action_deletion;
mod action_jobs;
mod action_maintenance;
mod action_status;
mod actions;
pub(crate) mod assets;
mod audit;
mod backups;
mod central_migrations;
mod confirm;
mod databases;
mod databases_order;
mod deletion;
mod deletions;
mod error_entry;
mod errors;
mod field;
pub(crate) mod homepage;
mod homepage_default;
pub(crate) mod homepage_form;
mod job;
mod jobs;
mod migrations;
mod module;
mod module_boxes;
mod module_types;
mod modules;
pub(crate) mod new_tenant;
mod new_tenant_run;
mod new_tenant_type;
pub(crate) mod parts;
mod purge;
mod restore;
pub(crate) mod root_login;
mod root_login_form;
mod sessions;
pub(crate) mod sign_in;
mod site_link;
mod size_column;
mod size_words;
mod tenant;
mod tenant_database;
pub(crate) mod tenant_details;
mod tenant_line;
mod tenant_modules;
mod tenant_sizes;
mod tenant_type;
mod tenants;
mod tests;

use laravel::db::Connection;
use laravel::http::Response;

use super::front::Arrival;
use super::role::AdminRole;
use super::routes::Handler;
use super::store::sessions::Session;
pub(crate) use parts::Frame;

/// The page of a signed-in request whose role has been checked; `None` for another handler.
pub(crate) async fn show(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    role: AdminRole,
) -> laravel::Result<Option<Response>> {
    let frame = Frame {
        arrival,
        session,
        role,
    };
    let page = match arrival.route.handler {
        Handler::Tenants => tenants::page(&frame, conn).await?,
        Handler::Tenant => tenant::page(&frame, conn).await?,
        Handler::TenantDatabase => tenant_database::page(&frame, conn).await?,
        Handler::TenantBackups => backups::tenant(&frame, conn).await?,
        Handler::Migrations => migrations::page(&frame, conn).await?,
        Handler::Backups => backups::page(&frame, conn).await?,
        Handler::Audit => audit::page(&frame, conn).await?,
        Handler::Databases => databases::page(&frame, conn).await?,
        Handler::Errors => errors::page(&frame, conn).await?,
        Handler::ErrorEntry => error_entry::page(&frame, conn).await?,
        Handler::TenantErrors => errors::tenant(&frame, conn).await?,
        Handler::Sessions => sessions::page(&frame, conn).await?,
        Handler::NewTenant => new_tenant::page(&frame, conn).await?,
        Handler::NewTenantRun => new_tenant_run::page(&frame, conn).await?,
        Handler::Tests => tests::page(&frame),
        Handler::Homepage => homepage::page(&frame, conn).await?,
        Handler::HomepageDefault => homepage_default::page(&frame, conn).await?,
        Handler::Modules => modules::page(&frame, conn).await?,
        Handler::Module => module::page(&frame, conn).await?,
        Handler::TenantModules => tenant_modules::page(&frame, conn).await?,
        Handler::Jobs => jobs::page(&frame, conn).await?,
        Handler::Job => job::page(&frame, conn).await?,
        Handler::RestorePage => restore::page(&frame, conn).await?,
        Handler::DeletionPage => deletion::page(&frame, conn).await?,
        Handler::Deletions => deletions::page(&frame, conn).await?,
        Handler::PurgePage => purge::page(&frame, conn).await?,
        Handler::CentralPage => central_migrations::page(&frame).await?,
        Handler::RootLogins => root_login::index(&frame, conn).await?,
        Handler::RootLoginPage(family) => root_login::page(&frame, conn, family).await?,
        Handler::RemoveRootLoginPage(family) => root_login::remove(&frame, conn, family).await?,
        Handler::JobState => job::state(&frame, conn).await?,
        _ => return Ok(None),
    };
    Ok(Some(page))
}
