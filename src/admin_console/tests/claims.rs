//! Claims made at the same moment.

use futures_util::future::join_all;

use super::{Scratch, central};
use crate::admin_console::store::{factors, sign_ins};
use crate::secret::Secret;

const CALLERS: usize = 12;

fn won(results: Vec<laravel::Result<bool>>) -> i64 {
    let claims = results.into_iter().map(|result| result.expect("a claim"));
    claims.map(i64::from).sum()
}

#[laravel::test]
async fn parallel_claims_never_exceed_their_limit() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let hash = Secret::new("hash");
        sign_ins::replace(&conn, "selector", "alice", &hash, 1_000)
            .await
            .unwrap();
        let tries = (0..CALLERS).map(|_| sign_ins::claim_try(&conn, "selector", 1_000));
        assert_eq!(won(join_all(tries).await), sign_ins::MAX_TRIES);

        let uses = (0..CALLERS).map(|_| sign_ins::mark_used(&conn, "selector", 1_000));
        assert_eq!(won(join_all(uses).await), 1);

        let secret = Secret::new("JBSWY3DPEHPK3PXP");
        factors::save(&conn, "alice", &secret, 100, 10)
            .await
            .unwrap();
        let steps = (0..CALLERS).map(|_| factors::claim_step(&conn, "alice", 101));
        assert_eq!(won(join_all(steps).await), 1);
    })
    .await;
}
