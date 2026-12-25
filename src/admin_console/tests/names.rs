//! Operator names, and what a change to an operator ends.

use super::{Scratch, central};
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::{factors, operators, sessions, sign_ins};
use crate::secret::Secret;

/// One session and one live link for `alice`.
async fn give_access(conn: &laravel::db::Connection) {
    let hash = Secret::new("hash");
    sign_ins::replace(conn, "selector", "alice", &hash, 100)
        .await
        .unwrap();
    let (key, id) = (Secret::new("the-key"), Secret::new("session-id"));
    sessions::create(conn, &key, &id, "alice", 100, 1_000)
        .await
        .unwrap();
}

/// Whether the session and the link are still there.
async fn access(conn: &laravel::db::Connection) -> (bool, bool) {
    let key = Secret::new("the-key");
    let session = sessions::find(conn, &key, "session-id", 100, 900)
        .await
        .unwrap();
    let link = sign_ins::find_live(conn, "selector", 100).await.unwrap();
    let ended = sessions::end_all(conn).await.unwrap();
    assert_eq!(ended > 0, session.is_some());
    (session.is_some(), link.is_some())
}

#[laravel::test]
async fn a_name_with_a_trailing_space_shares_nothing() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let seal_key = Secret::new("the-key");
        let secret = Secret::new("JBSWY3DPEHPK3PXP");
        factors::save(&conn, "alice", &secret, 100, 10)
            .await
            .unwrap();
        give_access(&conn).await;
        let other = "alice ";

        assert!(factors::save(&conn, other, &secret, 1, 10).await.is_err());
        assert!(factors::find(&conn, other).await.unwrap().is_none());
        assert!(!factors::claim_step(&conn, other, 200).await.unwrap());
        assert!(!factors::remove(&conn, other).await.unwrap());
        let hash = Secret::new("hash");
        let link = sign_ins::replace(&conn, "second", other, &hash, 100).await;
        assert!(link.is_err());
        assert_eq!(sign_ins::cancel(&conn, other).await.unwrap(), 0);
        let (key, id) = (Secret::new("the-key"), Secret::new("other-id"));
        let session = sessions::create(&conn, &key, &id, other, 100, 1_000).await;
        assert!(session.is_err());
        assert_eq!(sessions::end_operator(&conn, other).await.unwrap(), 0);
        assert!(!operators::enable(&conn, &seal_key, other).await.unwrap());
        assert!(
            !operators::disable(&conn, &seal_key, other, 100)
                .await
                .unwrap()
        );

        assert!(factors::find(&conn, "alice").await.unwrap().is_some());
        assert_eq!(access(&conn).await, (true, true));
    })
    .await;
}

#[laravel::test]
async fn a_changed_factor_or_role_ends_access() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let seal_key = Secret::new("the-key");
        operators::save(&conn, &seal_key, "alice", AdminRole::Owner, 10)
            .await
            .unwrap();
        let secret = Secret::new("JBSWY3DPEHPK3PXP");

        give_access(&conn).await;
        factors::save(&conn, "alice", &secret, 100, 10)
            .await
            .unwrap();
        assert_eq!(access(&conn).await, (false, false), "new factor");

        give_access(&conn).await;
        assert!(factors::remove(&conn, "alice").await.unwrap());
        assert_eq!(access(&conn).await, (false, false), "removed factor");

        give_access(&conn).await;
        operators::save(&conn, &seal_key, "alice", AdminRole::Owner, 20)
            .await
            .unwrap();
        assert_eq!(access(&conn).await, (true, true), "same role");

        give_access(&conn).await;
        operators::save(&conn, &seal_key, "alice", AdminRole::Viewer, 20)
            .await
            .unwrap();
        assert!(!access(&conn).await.0, "changed role");
    })
    .await;
}
