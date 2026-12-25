//! A rollout's failure is recorded for its tenant, though the rollout itself is central.

use super::migrate;
use crate::errorlog::flush;
use crate::errorlog::tests::{all, app};
use crate::fake_backend::FakeBackend;
use crate::plan::Target;

#[laravel::test]
async fn a_failed_migration_of_a_rollout_is_the_tenants_entry() {
    let (app, _scratch) = app(&[]).await;
    app.scope(async || {
        let backend = FakeBackend::default()
            .tenant("acme", "acme.test", &["m1"], &[])
            .fail_recorded();
        let target = Target::Tenant("acme".to_owned());
        assert!(migrate(&backend, &target).await.is_err());
        flush().await;
        let entries = all().await;
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].tenant, "acme");
    })
    .await;
}
