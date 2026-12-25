//! Sign-in links and sessions.

use super::{Scratch, central};
use crate::admin_console::secrets::{keyed, token_matches};
use crate::admin_console::store::{sessions, sign_ins};
use crate::secret::Secret;

const HASH: &str = "password-hash-of-the-verifier";

#[laravel::test]
async fn a_link_has_five_tries_is_used_once_and_expires() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let hash = Secret::new(HASH);
        sign_ins::replace(&conn, "first", "alice", &hash, 1_000)
            .await
            .unwrap();
        let link = sign_ins::find_live(&conn, "first", 1_000).await.unwrap();
        let link = link.unwrap();
        assert_eq!(link.operator, "alice");
        assert_eq!(link.verifier_hash, hash);
        assert!(!format!("{link:?}").contains(HASH));
        for _ in 0..sign_ins::MAX_TRIES {
            assert!(sign_ins::claim_try(&conn, "first", 1_000).await.unwrap());
        }
        assert!(!sign_ins::claim_try(&conn, "first", 1_000).await.unwrap());
        let burnt = sign_ins::find_live(&conn, "first", 1_000).await;
        assert!(burnt.unwrap().is_none());

        // A new link cancels the earlier one and works once.
        sign_ins::replace(&conn, "second", "alice", &hash, 1_000)
            .await
            .unwrap();
        assert!(!sign_ins::mark_used(&conn, "first", 1_000).await.unwrap());
        assert!(sign_ins::claim_try(&conn, "second", 1_000).await.unwrap());
        assert!(sign_ins::mark_used(&conn, "second", 1_000).await.unwrap());
        assert!(!sign_ins::mark_used(&conn, "second", 1_000).await.unwrap());
        assert!(!sign_ins::claim_try(&conn, "second", 1_000).await.unwrap());

        sign_ins::replace(&conn, "third", "alice", &hash, 1_000)
            .await
            .unwrap();
        let end = 1_000 + sign_ins::LINK_LIFETIME;
        assert!(!sign_ins::claim_try(&conn, "third", end).await.unwrap());
        assert!(!sign_ins::mark_used(&conn, "third", end).await.unwrap());
    })
    .await;
}

#[laravel::test]
async fn sessions_are_stored_hashed_and_keep_their_limits() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let id = Secret::new("the-session-id");
        let key = Secret::new("the-key");
        sessions::create(&conn, &key, &id, "alice", 1_000, 5_000)
            .await
            .unwrap();
        let stored = conn
            .query("SELECT id_hash FROM tenancy_admin_sessions")
            .scalar::<String>()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored, keyed(&key, &["session", "the-session-id"]).expose());

        let found = sessions::find(&conn, &key, "the-session-id", 1_100, 900).await;
        let session = found.unwrap().unwrap();
        assert_eq!(session.csrf.expose().len(), 48);
        // Another key finds nothing: a new token ends every session.
        let other = Secret::new("another-key");
        let found = sessions::find(&conn, &other, "the-session-id", 1_100, 900).await;
        assert!(found.unwrap().is_none());
        assert_eq!(
            (session.created_at, session.last_seen_at, session.expires_at),
            (1_000, 1_000, 6_000)
        );
        let debug = format!("{session:?}");
        assert!(!debug.contains(session.csrf.expose()) && !debug.contains(&stored));
        assert!(session.is_fresh(1_299) && !session.is_fresh(1_300));
        for (id, now) in [("another-id", 1_100), ("the-session-id", 1_900)] {
            let found = sessions::find(&conn, &key, id, now, 900).await.unwrap();
            assert!(found.is_none(), "{id} {now}");
        }

        // Touched: the idle limit moves, the absolute limit does not.
        sessions::touch(&conn, &session, 1_800).await.unwrap();
        let later = sessions::find(&conn, &key, "the-session-id", 2_600, 900).await;
        assert!(later.unwrap().is_some());
        let over = sessions::find(&conn, &key, "the-session-id", 6_000, 9_000).await;
        assert!(over.unwrap().is_none());

        let new_id = Secret::new("renewed-id");
        let renewed = sessions::renew(&conn, &key, &session, &new_id, 2_000).await;
        assert!(renewed.unwrap());
        let old = sessions::find(&conn, &key, "the-session-id", 2_000, 900).await;
        assert!(old.unwrap().is_none());
        let found = sessions::find(&conn, &key, "renewed-id", 2_000, 900).await;
        let renewed = found.unwrap().unwrap();
        assert!(renewed.is_fresh(2_000));
        assert!(!token_matches(session.csrf.expose(), &renewed.csrf));
        for attempt in 1..=sessions::MAX_CODE_TRIES {
            assert!(sessions::claim_try(&conn, &renewed).await.unwrap());
            let ended = sessions::end_if_spent(&conn, &renewed).await.unwrap();
            assert_eq!(ended, attempt == sessions::MAX_CODE_TRIES, "{attempt}");
        }
        let gone = sessions::list(&conn, 2_000, 900).await.unwrap();
        assert!(gone.is_empty());
    })
    .await;
}

#[laravel::test]
async fn sessions_end_by_one_operator_or_all() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let key = Secret::new("the-key");
        for (id, operator) in [("a", "alice"), ("b", "alice"), ("c", "bob"), ("d", "eve")] {
            sessions::create(&conn, &key, &Secret::new(id), operator, 100, 1_000)
                .await
                .unwrap();
        }
        let found = sessions::find(&conn, &key, "d", 100, 900)
            .await
            .unwrap()
            .unwrap();
        assert!(sessions::end(&conn, &found).await.unwrap());
        assert!(!sessions::end(&conn, &found).await.unwrap(), "already gone");
        assert_eq!(sessions::end_operator(&conn, "alice").await.unwrap(), 2);
        let left = sessions::list(&conn, 100, 900).await.unwrap();
        let bob = sessions::Listed {
            operator: "bob".to_owned(),
            created_at: 100,
            last_seen_at: 100,
        };
        assert_eq!(left, [bob]);
        assert_eq!(sessions::end_all(&conn).await.unwrap(), 1);
    })
    .await;
}
