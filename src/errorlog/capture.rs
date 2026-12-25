//! What is known about a failure when the framework reports it: the tenant, the kind and the place.
//!
//! The reporter runs inside the context of the request, command or job. The request's matched
//! route and the context's own values (`local`, which a dispatched job does not inherit) are read
//! through `laravel_core::context::Internals`, which `laravel` does not re-export.

use std::ffi::OsString;
use std::sync::OnceLock;

use laravel::context::{Context, get_hidden};
use laravel::event::Event as Dispatched;
use laravel::foundation::Host;
use laravel::queue::events::JobFailed;
use laravel_core::context::Internals as _;

use super::entry::{self, ErrorKind, Event};
use super::queue::ErrorLog;
use crate::queue::TENANT_MARKER;

/// What this context alone knows about its failures.
#[derive(Default)]
struct Named {
    /// The job that failed.
    job: OnceLock<String>,
    /// The tenant a command works on.
    tenant: OnceLock<String>,
}

tokio::task_local! {
    static ABOUT: String;
}

/// Runs `report`, whose failures belong to `tenant`, though the context around it is central.
pub(crate) fn for_tenant<R>(tenant: &str, report: impl FnOnce() -> R) -> R {
    ABOUT.sync_scope(tenant.to_owned(), report)
}

/// Says that a failure of this command is about `tenant`.
pub(crate) fn about_tenant(tenant: &str) {
    if let Some(context) = Context::current() {
        let _ = context.local::<Named>().tenant.set(tenant.to_owned());
    }
}

/// `JobFailed` runs just before the worker reports the job's error, in the job's context.
pub(super) async fn name_job(event: Dispatched<JobFailed>) -> laravel::Result<()> {
    if let Some(context) = Context::current() {
        let _ = context.local::<Named>().job.set(event.job.name.clone());
    }
    Ok(())
}

pub(super) fn report(log: &ErrorLog, error: &laravel::Error) {
    let Some(context) = Context::current() else {
        return;
    };
    let named = context.local::<Named>();
    // The marker is tenancy's own, so it comes before what a command said.
    let tenant = ABOUT
        .try_with(Clone::clone)
        .ok()
        .or_else(|| get_hidden::<String>(TENANT_MARKER))
        .or_else(|| named.tenant.get().cloned());
    let (kind, place) = if let Some(job) = named.job.get() {
        (ErrorKind::Job, job.clone())
    } else if let Some(request) = context.request() {
        // The pattern, never the path: a path may hold a token.
        let route = request.route().unwrap_or("(no route)");
        let method = method_name(request.method().as_str());
        (ErrorKind::Request, format!("{method} {route}"))
    } else {
        match laravel::foundation::host() {
            Some(Host::Worker { .. }) => (ErrorKind::Job, "queue worker".to_owned()),
            Some(Host::Server) => (ErrorKind::Request, "background work".to_owned()),
            _ => command(),
        }
    };
    log.push(Event::new(
        kind,
        tenant.as_deref(),
        &place,
        error.type_name(),
        &error.to_string(),
        entry::now(),
    ));
    log.kick();
}

/// A client chooses the method's text, so only the standard ones are kept.
fn method_name(method: &str) -> &'static str {
    [
        "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "CONNECT", "TRACE",
    ]
    .into_iter()
    .find(|standard| *standard == method)
    .unwrap_or("OTHER")
}

/// The first argument after the program that is not an option.
fn first_word(arguments: impl IntoIterator<Item = OsString>) -> Option<String> {
    arguments
        .into_iter()
        .skip(1)
        .filter_map(|argument| argument.into_string().ok())
        .find(|argument| !argument.starts_with('-'))
}

/// The running command, only when its name is a registered one. No other argument is kept.
fn command() -> (ErrorKind, String) {
    let name = first_word(std::env::args_os()).filter(|first| {
        laravel::console::commands()
            .get_subcommands()
            .any(|command| command.get_name() == first)
    });
    match name {
        Some(name) => (kind_of(&name), name),
        None => (ErrorKind::Command, "console".to_owned()),
    }
}

fn kind_of(command: &str) -> ErrorKind {
    if command.contains("migrate") {
        ErrorKind::Migration
    } else if command.ends_with("backup") || command.ends_with("restore") {
        ErrorKind::Backup
    } else {
        ErrorKind::Command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_and_backup_commands_have_their_own_kind() {
        assert_eq!(kind_of("tenant:migrate"), ErrorKind::Migration);
        assert_eq!(kind_of("tenant:backup"), ErrorKind::Backup);
        assert_eq!(kind_of("tenant:restore"), ErrorKind::Backup);
        assert_eq!(kind_of("tenant:status"), ErrorKind::Command);
    }

    #[test]
    fn a_method_of_the_clients_choice_is_not_kept() {
        assert_eq!(method_name("PATCH"), "PATCH");
        assert_eq!(method_name("SW0RDFISH"), "OTHER");
        assert_eq!(method_name("get"), "OTHER");
    }

    #[test]
    fn leading_options_are_not_the_command() {
        let words = ["app", "--env=local", "-v", "tenant:backup", "acme"];
        let found = first_word(words.map(OsString::from));
        assert_eq!(found.as_deref(), Some("tenant:backup"));
        assert_eq!(first_word(["app", "--help"].map(OsString::from)), None);
    }
}
