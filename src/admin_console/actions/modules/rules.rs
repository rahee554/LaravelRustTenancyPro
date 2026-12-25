//! Saving the rules for tenants, and the job that applies the "every tenant" ones.

use std::collections::BTreeMap;

use laravel::http::{Request, Response, StatusCode};

use super::{INCOMPLETE, MOST, Post, begin, refused};
use crate::admin_console::audit_log;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::jobs::{self, JobKind, Options, Started};
use crate::admin_console::module_view::{self, Registered};
use crate::admin_console::store::audit::Outcome;
use crate::admin_console::store::jobs as store;
use crate::admin_console::{layout, respond};
use crate::module_rules::{Rules, Start};
use crate::modules::CORE;

/// The audit cuts a detail at this many characters.
const ROW: usize = 500;

const CHANGED: &str = "The rules were saved since this page was opened, by someone else or by \
    sending the form twice. Nothing of this form was saved: open Modules again.";

#[laravel::input]
struct RulesForm {
    request: Option<String>,
    revision: Option<String>,
    rules: Option<BTreeMap<String, String>>,
}

/// The rules of the form: one for every module but core, or nothing is saved, so that a
/// half-sent form cannot delete a rule.
fn read(modules: &Registered, sent: BTreeMap<String, String>) -> Result<Rules, &'static str> {
    let mut rules = Vec::new();
    for (module, word) in sent {
        if module == CORE || !modules.catalog().contains(&module) {
            return Err("Choose rules for the listed modules only.");
        }
        let rule = Start::parse(&word).ok_or("Choose one of the three rules.")?;
        rules.push((module, rule));
    }
    let listed = modules.catalog().keys().filter(|key| *key != CORE).count();
    if rules.len() != listed {
        return Err("The form did not name every module. Open Modules and send it again.");
    }
    Ok(Rules::new(rules))
}

/// The list as audit details, each short enough to be kept whole.
fn details(pairs: &[String]) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    for pair in pairs {
        match rows.last_mut() {
            Some(row) if row.len() + 2 + pair.len() <= ROW => {
                row.push_str(", ");
                row.push_str(pair);
            }
            _ => rows.push(pair.clone()),
        }
    }
    rows
}

pub(crate) async fn rules(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let Some(form) = csrf::form::<RulesForm>(request).await else {
        return Ok(refused(post, INCOMPLETE));
    };
    let Some(key) = form.request.filter(|key| jobs::is_request_key(key)) else {
        return Ok(refused(post, INCOMPLETE));
    };
    // Sent before, and its job started: the revision below would refuse it.
    if let Some(id) = store::by_request(post.conn, &key).await? {
        return Ok(post.go(&format!("/jobs/{id}")));
    }
    let Some(revision) = form.revision.and_then(|text| text.parse::<u64>().ok()) else {
        return Ok(refused(post, INCOMPLETE));
    };
    let Some(modules) = module_view::registered().await? else {
        return Ok(refused(post, "No modules are registered."));
    };
    let wanted = match read(&modules, form.rules.unwrap_or_default()) {
        Ok(rules) => rules,
        Err(why) => return Ok(refused(post, why)),
    };
    let pairs: Vec<String> = wanted
        .iter()
        .map(|(module, rule)| format!("{module}={}", rule.as_str()))
        .collect();
    let mut details = details(&pairs).into_iter();
    let detail = details
        .next()
        .unwrap_or_else(|| "every module only on request".to_owned());
    let operator = &post.session.operator;
    // A long list takes several rows, all written before the change.
    for more in details {
        let (conn, arrival) = (post.conn, post.arrival);
        let started = Outcome::Started;
        audit_log::request(
            conn,
            arrival,
            operator,
            "module.rules",
            "all",
            started,
            &more,
        )
        .await?;
    }
    let act = Act {
        actor: operator,
        action: "module.rules",
        target: "all",
        detail: &detail,
    };
    let work = async {
        match modules.store.save_rules(&wanted, operator, revision).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(CHANGED.to_owned()),
            Err(error) => {
                audit_log::log_failure("module rules", &laravel::Error::msg(error.to_string()));
                Err(
                    "The rules could not be stored. Has `migrate` run on the central database?"
                        .to_owned(),
                )
            }
        }
    };
    if let Err(why) = audited::run(post.conn, post.arrival, act, work).await? {
        let status = if why == CHANGED {
            StatusCode::CONFLICT
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        };
        return Ok(post.refuse(status, &why));
    }
    apply(post, &modules, &wanted, &key).await
}

/// Turns the "every tenant" modules on for the tenants that lack one.
async fn apply(
    post: &Post<'_>,
    modules: &Registered,
    wanted: &Rules,
    key: &str,
) -> laravel::Result<Response> {
    let mut always = wanted.always(modules.catalog()).unwrap_or_default();
    always.retain(|module| module != CORE);
    if always.is_empty() {
        return Ok(post.go("/modules"));
    }
    let usage = module_view::usage(post.conn, modules).await?;
    let mut targets = usage.lacking(&always);
    targets.truncate(MOST);
    if targets.is_empty() {
        return Ok(post.go("/modules"));
    }
    let started = begin(
        post,
        JobKind::ApplyModules,
        &targets,
        Options::default(),
        key,
    )
    .await?;
    Ok(match started {
        Started::New(id) | Started::Same(id) => post.go(&format!("/jobs/{id}")),
        Started::Busy(_) => {
            let words = "Another job is working on these tenants. When it has ended, open \
                Modules and save the rules again.";
            let body = layout::notice("The rules are saved, but not yet applied", words);
            respond::html(StatusCode::CONFLICT, body, post.arrival.https)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_of_rules_is_recorded_in_full() {
        let pairs: Vec<String> = (0..60).map(|n| format!("module_{n:02}=always")).collect();
        let rows = details(&pairs);
        assert!(rows.len() > 1, "{rows:?}");
        assert!(rows.iter().all(|row| row.len() <= ROW), "{rows:?}");
        assert_eq!(rows.join(", "), pairs.join(", "));
    }
}
