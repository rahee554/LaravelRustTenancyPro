//! One operation of a test against one tenant, as the runner repeats it. Most call the tenant's
//! probe over HTTP with its own `Host`; some chain several requests; the ones that need no request
//! live in their own modules.

use std::sync::Arc;

use serde_json::{Value, json};

use super::client::{Reply, Target};
use super::{browsing, impersonation, pool, render, resolvers};
use crate::central_console::directory::ConsoleTenant;
use crate::central_console::probes::title_of;
use crate::central_console::state::{ConsoleState, lock};
use crate::central_console::stats::Checks;
use crate::middleware::NOT_FOUND_BODY;

/// What one run needs: where to send requests, the tenant, another tenant and the options.
pub(crate) struct Ctx {
    pub state: Arc<ConsoleState>,
    pub target: Target,
    pub tenant: ConsoleTenant,
    /// Another tenant, on the same engine when there is one: that is the harder neighbour.
    pub peer: ConsoleTenant,
    pub everyone: Vec<ConsoleTenant>,
    pub store: String,
}

/// One operation's result. `skipped` is why it could not be tested here.
pub(crate) struct Outcome {
    pub ms: f64,
    pub checks: Checks,
    pub skipped: Option<String>,
}

impl Outcome {
    pub(crate) fn of(ms: f64, checks: Checks) -> Self {
        Self {
            ms,
            checks,
            skipped: None,
        }
    }

    pub(crate) fn skipped(reason: impl Into<String>) -> Self {
        Self {
            ms: 0.0,
            checks: Checks::default(),
            skipped: Some(reason.into()),
        }
    }

    pub(crate) fn pass(&self) -> bool {
        self.skipped.is_none() && self.checks.all_pass()
    }
}

/// Every test the page can start, by name.
pub(crate) const FEATURES: [&str; 18] = [
    "identity",
    "isolation",
    "homepage",
    "session",
    "signed",
    "impersonation",
    "resolver",
    "pool",
    "ssr",
    "csr",
    "cache",
    "storage",
    "mail",
    "queue",
    "seed",
    "settings",
    "registry",
    "stress",
];

pub(crate) async fn op(feature: &str, ctx: &Ctx) -> Outcome {
    match feature {
        "identity" => identity(ctx).await,
        "isolation" => isolation(ctx).await,
        "homepage" => homepage(ctx).await,
        "session" => browsing::session(ctx).await,
        "signed" => browsing::signed(ctx).await,
        "impersonation" => impersonation::op(ctx).await,
        "resolver" => resolvers::op(ctx).await,
        "pool" => pool::op(ctx).await,
        "ssr" | "csr" => render::op(ctx, feature).await,
        "cache" => {
            let query = format!("cache?store={}&peer={}", ctx.store, ctx.peer.id);
            probe(ctx, &query).await
        }
        "storage" => probe(ctx, &format!("storage?peer={}", ctx.peer.id)).await,
        "mail" | "queue" | "seed" | "settings" => probe(ctx, feature).await,
        other => Outcome::skipped(format!("there is no test named `{other}`")),
    }
}

impl Ctx {
    /// The address of a probe on a tenant host.
    pub(crate) fn probe(&self, rest: &str) -> String {
        format!("{}/{rest}", self.state.probes.api)
    }
}

/// The reason a probe gave for not running, if it gave one.
pub(crate) fn skipped(reply: &Reply) -> Option<String> {
    let reason = reply.text_of("skipped");
    (reply.status == 200 && !reason.is_empty()).then(|| reason.to_owned())
}

pub(super) fn answered_for(checks: &mut Checks, reply: &Reply, id: &str) {
    let tenant = reply.text_of("tenant");
    let ok = reply.status == 200 && tenant == id;
    let said = if ok { String::new() } else { reply.snippet() };
    let detail = format!("HTTP {} for tenant `{tenant}` {said}", reply.status);
    checks.add("answered_for_own_tenant", ok, detail);
}

pub(super) fn extend(checks: &mut Checks, reply: &Reply) {
    if let Some(list) = reply.field("checks").and_then(Value::as_array) {
        checks.0.extend(list.iter().cloned());
    }
}

/// The tenant's own probe checks, plus the HTTP answer.
async fn probe(ctx: &Ctx, rest: &str) -> Outcome {
    let reply = ctx
        .target
        .post(&ctx.tenant.host, &ctx.probe(rest), &[])
        .await;
    if let Some(reason) = skipped(&reply) {
        return Outcome::skipped(reason);
    }
    let mut checks = Checks::default();
    answered_for(&mut checks, &reply, &ctx.tenant.id);
    extend(&mut checks, &reply);
    Outcome::of(reply.ms, checks)
}

async fn identity(ctx: &Ctx) -> Outcome {
    let (id, peer) = (&ctx.tenant.id, &ctx.peer.id);
    let path = ctx.probe(&format!("identity?tenant={peer}"));
    let reply = ctx
        .target
        .get(&ctx.tenant.host, &path, &[("x-tenant", peer)])
        .await;
    let mut checks = Checks::default();
    answered_for(&mut checks, &reply, id);
    checks.add(
        "forged_selectors_ignored",
        reply.text_of("tenant") == id,
        format!("sent ?tenant={peer} and X-Tenant: {peer}"),
    );
    let connection = reply.text_of("connection");
    checks.add(
        "own_connection",
        connection == format!("tenant:{id}"),
        connection,
    );
    checks.add(
        "own_database_open",
        reply.field("database_matches_record") == Some(&json!(true)),
        reply.text_of("database"),
    );
    match reply.text_of("database_says") {
        "" => checks.skip(
            "database_names_this_tenant",
            "no probe tables in this database",
        ),
        says => checks.add("database_names_this_tenant", says == id, says),
    }
    Outcome::of(reply.ms, checks)
}

async fn isolation(ctx: &Ctx) -> Outcome {
    let (id, peer) = (&ctx.tenant.id, &ctx.peer.id);
    let foreign: Vec<String> = lock(&ctx.state.canaries)
        .iter()
        .filter(|(owner, _)| *owner != id)
        .map(|(_, token)| token.clone())
        .take(100)
        .collect();
    let path = ctx.probe(&format!(
        "isolation?tenant={peer}&probe={}",
        foreign.join(",")
    ));
    let reply = ctx
        .target
        .post(&ctx.tenant.host, &path, &[("x-tenant", peer)])
        .await;
    if let Some(reason) = skipped(&reply) {
        return Outcome::skipped(reason);
    }
    let mut checks = Checks::default();
    answered_for(&mut checks, &reply, id);
    extend(&mut checks, &reply);
    let token = reply.field("extra").and_then(|e| e["token"].as_str());
    if let Some(token) = token {
        lock(&ctx.state.canaries).insert(id.clone(), token.to_owned());
    }
    Outcome::of(reply.ms, checks)
}

async fn homepage(ctx: &Ctx) -> Outcome {
    let id = &ctx.tenant.id;
    let reply = ctx
        .target
        .get(&ctx.tenant.host, &ctx.probe("homepage"), &[])
        .await;
    let mut checks = Checks::default();
    match title_of(id) {
        Some(title) => {
            checks.add(
                "homepage_served",
                reply.status == 200,
                format!("HTTP {}", reply.status),
            );
            checks.add(
                "own_title",
                reply.text.contains(&title),
                format!("looks for `{title}`"),
            );
        }
        None => {
            checks.add(
                "no_homepage_404",
                reply.status == 404,
                format!("HTTP {}", reply.status),
            );
            checks.add(
                "same_answer_as_unknown_host",
                reply.text.as_bytes() == NOT_FOUND_BODY,
                "this tenant has no homepage, and the answer does not say that it exists",
            );
        }
    }
    let others = ctx.everyone.iter().filter(|t| t.id != *id);
    let leaked = others
        .filter_map(|t| title_of(&t.id))
        .filter(|title| reply.text.contains(&format!(">{title}<")))
        .count();
    checks.add(
        "no_other_tenant_content",
        leaked == 0,
        format!("{leaked} other titles found"),
    );
    Outcome::of(reply.ms, checks)
}
