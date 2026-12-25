//! The tests of what a browser carries from one tenant to another: the session cookie and a signed
//! link.

use serde_json::Value;

use super::ops::{Ctx, Outcome, answered_for, extend, skipped};
use super::tenants;
use crate::central_console::directory::ConsoleTenant;
use crate::central_console::state::marker;
use crate::central_console::stats::Checks;

pub(super) async fn session(ctx: &Ctx) -> Outcome {
    let (id, host) = (&ctx.tenant.id, &ctx.tenant.host);
    // The session probe is in the `web` group, so its address has no API prefix.
    let address = format!("{}/session", ctx.state.probes.web);
    let value = marker(id);
    let put = ctx
        .target
        .get(host, &format!("{address}?op=put&v={value}"), &[])
        .await;
    if let Some(reason) = skipped(&put) {
        return Outcome::skipped(reason);
    }
    let cookie = put.cookies.join("; ");
    let read = format!("{address}?op=get");
    let get = ctx.target.get(host, &read, &[("cookie", &cookie)]).await;
    let mut checks = Checks::default();
    checks.add(
        "written",
        put.status == 200 && !cookie.is_empty(),
        format!(
            "HTTP {}, {} cookie(s) {}",
            put.status,
            put.cookies.len(),
            if put.status == 200 {
                String::new()
            } else {
                put.snippet()
            }
        ),
    );
    let back = get.text_of("value");
    checks.add(
        "read_back",
        back == format!("{id}:{value}"),
        format!("value `{back}`"),
    );
    let stamped = get.text_of("stamped");
    checks.add(
        "stamped_with_tenant",
        stamped == id,
        format!("session belongs to `{stamped}`"),
    );
    let rows = get.field("rows_in_tenant_db").and_then(Value::as_i64);
    checks.add(
        "row_in_own_database",
        rows == Some(1),
        format!(
            "{} row(s) for this session in {}",
            rows.unwrap_or(0),
            ctx.tenant.database
        ),
    );
    let mut ms = put.ms + get.ms;
    for peer in session_peers(ctx) {
        let replay = ctx
            .target
            .get(&peer.host, &read, &[("cookie", &cookie)])
            .await;
        let seen = replay.field("value").is_some_and(|v| !v.is_null());
        checks.add(
            "cookie_useless_on_other_tenant",
            replay.status == 200 && !seen && replay.text_of("tenant") == peer.id,
            format!(
                "{} answered {} and saw {}",
                peer.id,
                replay.status,
                if seen { "THE VALUE" } else { "nothing" }
            ),
        );
        ms += replay.ms;
    }
    Outcome::of(ms, checks)
}

/// The tenants the session cookie is replayed on: the peer, and one on another engine if any.
fn session_peers(ctx: &Ctx) -> Vec<&ConsoleTenant> {
    let other = ctx
        .everyone
        .iter()
        .find(|t| t.engine != ctx.tenant.engine && t.id != ctx.peer.id && tenants::servable(t));
    let peer = (ctx.peer.id != ctx.tenant.id).then_some(&ctx.peer);
    peer.into_iter().chain(other).collect()
}

pub(super) async fn signed(ctx: &Ctx) -> Outcome {
    let (id, peer) = (&ctx.tenant.id, &ctx.peer.id);
    let issue = ctx
        .target
        .post(&ctx.tenant.host, &ctx.probe("signed"), &[])
        .await;
    let mut checks = Checks::default();
    answered_for(&mut checks, &issue, id);
    extend(&mut checks, &issue);
    let path = issue
        .field("extra")
        .and_then(|e| e["path"].as_str())
        .unwrap_or("/");
    let own = ctx.target.get(&ctx.tenant.host, path, &[]).await;
    let result = own.text_of("result");
    checks.add(
        "good_on_own_host",
        result == "ok",
        format!("HTTP {}: {result}", own.status),
    );
    let moved = ctx.target.get(&ctx.peer.host, path, &[]).await;
    checks.add(
        "refused_on_other_host",
        moved.status == 200 && moved.text_of("result") != "ok",
        format!("{peer}: HTTP {} {}", moved.status, moved.text_of("result")),
    );
    let forged = path.replace(&format!("_tenant={id}"), &format!("_tenant={peer}"));
    let forged = ctx.target.get(&ctx.tenant.host, &forged, &[]).await;
    checks.add(
        "changed_tenant_refused",
        forged.status == 200 && forged.text_of("result") != "ok",
        format!("HTTP {}: {}", forged.status, forged.text_of("result")),
    );
    Outcome::of(issue.ms + own.ms + moved.ms + forged.ms, checks)
}
