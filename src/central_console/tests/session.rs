//! A long run and its session: polling keeps nobody signed in, and a result is not lost with the
//! session. The tenant probes, which no session covers, need this server's own pass.

use laravel::testing::MakesHttpRequests;
use laravel::time::ToSpan;

use super::site::{HOST, Site, TOKEN, Visitor};
use crate::central_console::access::ProbeAccess;
use crate::central_console::guard::PASS_HEADER;
use crate::secret::Secret;

/// Asks for the job until it has ended, as the page does.
pub(super) async fn ended(site: &Site, visitor: &Visitor, job: u64) -> serde_json::Value {
    for _ in 0..600 {
        let state = visitor.read(site, &format!("job?id={job}")).await;
        if state["done"] == true {
            return state["row"].clone();
        }
        laravel::task::sleep(50.milliseconds()).await;
    }
    panic!("job {job} did not end");
}

#[laravel::test]
async fn polling_does_not_extend_the_idle_limit_and_a_page_view_does() {
    let site = Site::new("idle").await;
    let owner = site.sign_in("olivia", "owner").await;
    // 15 minutes is the limit. Nearly there, the page's own requests still answer.
    site.central("UPDATE tenancy_admin_sessions SET last_seen_at = last_seen_at - 890")
        .await;
    for path in ["live", "flow", "job?id=1", "tenants", "operations"] {
        owner.read(&site, path).await;
    }
    let script = owner.get(&site, "/tests/assets/core.js").await;
    script.assert_status(200);
    // They were not written down, so the session ends 15 minutes after the last real use.
    site.central("UPDATE tenancy_admin_sessions SET last_seen_at = last_seen_at - 20")
        .await;
    owner.get(&site, "/tests/api/live").await.assert_status(404);

    let again = site.sign_in("olivia", "owner").await;
    let age = "UPDATE tenancy_admin_sessions SET last_seen_at = last_seen_at - 890";
    site.central(age).await;
    again.get(&site, "/tests").await.assert_status(200);
    site.central(age).await;
    again.get(&site, "/tests/api/live").await.assert_status(200);
}

#[laravel::test]
async fn a_result_waits_for_the_next_sign_in() {
    let site = Site::new("result").await;
    let owner = site.sign_in("olivia", "owner").await;
    let job = owner.start(&site, "workers").await;
    owner.post(&site, "/sign-out").await.assert_status(200);
    // The old page goes on asking. Nobody is signed in, so it takes nothing away.
    for _ in 0..5 {
        let reply = owner.get(&site, &format!("/tests/api/job?id={job}")).await;
        reply.assert_status(404);
        laravel::task::sleep(50.milliseconds()).await;
    }
    let again = site.sign_in("olivia", "owner").await;
    let row = ended(&site, &again, job).await;
    assert_eq!(row["status"], "not_tested", "{row}");
}

/// The page of another owner cannot take a result away, stop a run or learn that it is there.
#[laravel::test]
async fn a_run_belongs_to_the_operator_who_started_it() {
    let site = Site::new("two-owners").await;
    let olivia = site.sign_in("olivia", "owner").await;
    let oscar = site.sign_in("oscar", "owner").await;
    let job = olivia.start(&site, "workers").await;
    let unknown = |id: u64| {
        serde_json::json!({
            "done": true,
            "row": { "status": "fail", "failures": [format!("unknown job {id}")] },
        })
    };
    // While it runs and after it: the same answer as for a number that was never given.
    for _ in 0..5 {
        for id in [job, 999] {
            let answer = oscar.read(&site, &format!("job?id={id}")).await;
            assert_eq!(answer, unknown(id));
        }
        laravel::task::sleep(50.milliseconds()).await;
    }
    for path in [format!("stop?id={job}"), "stop".to_owned()] {
        let reply = oscar.post(&site, &format!("/tests/api/{path}")).await;
        reply.assert_status(200);
        assert_eq!(reply.text(), r#"{"stopping":0}"#);
    }
    let row = ended(&site, &olivia, job).await;
    assert_eq!(row["status"], "not_tested", "{row}");
}

#[laravel::test]
async fn a_square_says_why_it_cannot_run_without_probe_tables() {
    let site = Site::new("plain").await;
    let owner = site.sign_in("olivia", "owner").await;
    let row = ended(&site, &owner, owner.start(&site, "workers").await).await;
    assert_eq!(row["status"], "not_tested", "{row}");
    assert!(
        row["reason"]
            .as_str()
            .is_some_and(|r| r.contains("with_probe_tables")),
        "{row}"
    );
}

/// The probes' addresses cannot be guessed, and knowing one is not enough.
pub(super) async fn probes_need_the_pass(site: &Site, tenant: &str) {
    let access = ProbeAccess::new(&Secret::new(TOKEN), "/api");
    let pass = access.pass().expose();
    let there = format!("{}/identity?look=1", access.api);
    let ask = |host: &str| site.app.get(format!("{host}{there}"));
    let known = ask(tenant).header(PASS_HEADER, pass).await;
    known.assert_status(200);
    let refused = [
        ask(tenant).await,
        ask(tenant).header(PASS_HEADER, "1").await,
        ask(tenant).header(PASS_HEADER, TOKEN).await,
        ask(HOST).header(PASS_HEADER, pass).await,
        ask(tenant)
            .header(PASS_HEADER, pass)
            .with_ip([10, 0, 0, 1])
            .await,
        ask(tenant)
            .header(PASS_HEADER, pass)
            .header("x-real-ip", "203.0.113.7")
            .await,
        ask(tenant)
            .header(PASS_HEADER, pass)
            .header("sec-fetch-site", "cross-site")
            .await,
        // The address of the days before the admin console, and a guess.
        site.app
            .get(format!("{tenant}/api/_tenancy-pro/probe/identity"))
            .header(PASS_HEADER, "1")
            .await,
        site.app
            .get(format!("{tenant}/api/tenancy-pro/probe/identity"))
            .header(PASS_HEADER, pass)
            .await,
    ];
    for (n, reply) in refused.iter().enumerate() {
        assert_eq!(reply.status().as_u16(), 404, "case {n}");
        assert!(!reply.text().contains("database_says"), "case {n}");
    }
}

/// No answer names the token, the probes' secret address or pass, or a folder of the server.
pub(super) fn says_no_secret(site: &Site, what: &str, text: &str) {
    let access = ProbeAccess::new(&Secret::new(TOKEN), "/api");
    assert_eq!(access.masked(text), text, "{what}: the probes' address");
    assert!(!text.contains(access.pass().expose()), "{what}: the pass");
    assert!(!text.contains(TOKEN), "{what}: the token");
    let folder = site.folder.0.file_name().expect("a name");
    assert!(!text.contains(&*folder.to_string_lossy()), "{what}: {text}");
}
