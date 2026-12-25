//! Operators, factors and the audit log.

use super::{Scratch, central};
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::{audit, factors, operators, sessions, sign_ins};
use crate::logging::Redactor;
use crate::secret::Secret;

#[laravel::test]
async fn operators_change_and_disable_ends_their_access() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let key = Secret::new("the-key");
        for bad in ["", "Alice", ".a", "-a", "a b", "a/b", &"a".repeat(65)] {
            let saved = operators::save(&conn, &key, bad, AdminRole::Viewer, 10).await;
            assert!(saved.is_err(), "{bad:?}");
        }
        operators::save(&conn, &key, "alice", AdminRole::Viewer, 10)
            .await
            .unwrap();
        operators::save(&conn, &key, "alice", AdminRole::Owner, 20)
            .await
            .unwrap();
        let alice = operators::find(&conn, &key, "alice")
            .await
            .unwrap()
            .unwrap();
        assert_eq!((alice.role, alice.created_at), (AdminRole::Owner, 10));
        assert_eq!(operators::list(&conn, &key).await.unwrap().len(), 1);

        let token = Secret::new("session-id");
        sessions::create(&conn, &key, &token, "alice", 100, 1_000)
            .await
            .unwrap();
        let hash = Secret::new("hash");
        sign_ins::replace(&conn, "selector", "alice", &hash, 100)
            .await
            .unwrap();
        assert!(operators::disable(&conn, &key, "alice", 110).await.unwrap());
        assert!(
            !operators::disable(&conn, &key, "nobody", 110)
                .await
                .unwrap()
        );
        assert_eq!(operators::role(&conn, &key, "alice").await.unwrap(), None);
        let session = sessions::find(&conn, &key, "session-id", 110, 900).await;
        assert!(session.unwrap().is_none());
        let link = sign_ins::find_live(&conn, "selector", 110).await;
        assert!(link.unwrap().is_none());

        // Changing the role does not enable a disabled operator.
        operators::save(&conn, &key, "alice", AdminRole::Owner, 120)
            .await
            .unwrap();
        assert_eq!(operators::role(&conn, &key, "alice").await.unwrap(), None);
        assert!(operators::enable(&conn, &key, "alice").await.unwrap());
        let role = operators::role(&conn, &key, "alice").await.unwrap();
        assert_eq!(role, Some(AdminRole::Owner));
    })
    .await;
}

#[laravel::test]
async fn a_factor_is_encrypted_and_a_step_is_claimed_once() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let secret = Secret::new("JBSWY3DPEHPK3PXP");
        factors::save(&conn, "alice", &secret, 100, 10)
            .await
            .unwrap();
        let stored = conn
            .query("SELECT secret FROM tenancy_admin_factors")
            .scalar::<String>()
            .await
            .unwrap()
            .unwrap();
        assert!(
            !stored.contains("JBSWY3DP"),
            "the secret is stored readable"
        );

        let factor = factors::find(&conn, "alice").await.unwrap().unwrap();
        assert_eq!((factor.secret.clone(), factor.last_step), (secret, 100));
        assert!(!format!("{factor:?}").contains("JBSWY3DP"));
        assert!(!factors::claim_step(&conn, "alice", 100).await.unwrap());
        assert!(factors::claim_step(&conn, "alice", 101).await.unwrap());
        assert!(!factors::claim_step(&conn, "alice", 101).await.unwrap());
        assert!(factors::remove(&conn, "alice").await.unwrap());
        assert!(factors::find(&conn, "alice").await.unwrap().is_none());
    })
    .await;
}

#[laravel::test]
async fn audit_rows_are_redacted_bounded_and_filtered() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let redactor = Redactor::new([Secret::new("hunter2")]);
        let detail = format!("password hunter2\n{}", "x".repeat(600));
        let entry = audit::Entry {
            at: 100,
            actor: "alice",
            ip: "127.0.0.1",
            action: "backup",
            target: "acme",
            outcome: audit::Outcome::Failed,
            job_id: None,
            detail: &detail,
        };
        audit::append(&conn, &entry, &redactor).await.unwrap();
        let second = audit::Entry {
            actor: "bob",
            target: "globex",
            outcome: audit::Outcome::Done,
            job_id: Some("job\nhunter2"),
            ..entry
        };
        audit::append(&conn, &second, &redactor).await.unwrap();

        for outcome in [audit::Outcome::Started, audit::Outcome::Refused] {
            let other = audit::Entry { outcome, ..second };
            audit::append(&conn, &other, &redactor).await.unwrap();
        }
        let started = audit::page(&conn, None, None, None).await.unwrap();
        assert_eq!(started[0].outcome, "refused");
        assert_eq!(started[1].outcome, "started");

        let all = audit::page(&conn, None, None, None).await.unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].actor, "bob", "newest first");
        let first = &all[3].detail;
        assert!(!first.contains("hunter2") && !first.contains('\n'));
        assert_eq!(first.chars().count(), 500);
        let older = audit::page(&conn, Some(all[0].id), None, None).await;
        assert_eq!(older.unwrap().len(), 3);
        let acme = audit::page(&conn, None, Some("acme"), None).await;
        assert_eq!(acme.unwrap()[0].outcome, "failed");
        let bob = audit::page(&conn, None, None, Some("bob")).await;
        assert_eq!(bob.unwrap()[0].job_id.as_deref(), Some("job [redacted]"));
    })
    .await;
}

#[laravel::test]
async fn a_factor_copied_to_another_operator_is_refused() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let secret = Secret::new("JBSWY3DPEHPK3PXP");
        factors::save(&conn, "alice", &secret, 100, 10)
            .await
            .unwrap();
        conn.table("tenancy_admin_factors")
            .filter(laravel::db::col("operator").eq("alice"))
            .update(laravel::db::Values::new().set("operator", "bob"))
            .await
            .unwrap();
        assert!(factors::find(&conn, "bob").await.is_err());
    })
    .await;
}
