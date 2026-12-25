use laravel::Application;
use laravel::context::add_hidden;
use laravel::queue::{Queueable, job};

use super::*;

fn stamp(id: &str) -> TenantStamp {
    TenantStamp::from_payload(Some(id)).unwrap()
}

#[test]
fn ids_of_different_tenants_and_of_no_tenant_never_collide() {
    assert_eq!(scoped_id(Some(&stamp("a")), "b:c"), "tenant:a:b:c");
    // A tenant id cannot hold the separator, so the first `:` after it always ends it.
    assert!(TenantStamp::from_payload(Some("a:b")).is_err());
    assert_ne!(
        scoped_id(Some(&stamp("a")), "x"),
        scoped_id(Some(&stamp("b")), "x")
    );
    assert_eq!(scoped_id(None, "tenant:a:x"), "central:tenant:a:x");
    assert_eq!(
        tenant_unique_id("x"),
        "central:x",
        "outside the application"
    );
}

#[derive(Queueable)]
struct Scoped {
    n: u32,
}

#[job(unique)]
impl Scoped {
    fn unique_id(&self) -> String {
        tenant_unique_id(&self.n.to_string())
    }

    async fn handle(self) {}
}

/// The hazard: a unique job whose id does not name the tenant.
#[derive(Queueable)]
struct Unscoped {
    n: u32,
}

#[job(unique)]
impl Unscoped {
    async fn handle(self) {
        let _ = self.n;
    }
}

fn create() -> Application {
    Application::configure().create()
}

#[laravel::test(app = create)]
async fn a_unique_job_is_held_per_tenant_only_with_the_helper(app: Application) {
    let fake = laravel::queue::fake();
    app.scope(async || {
        for (tenant, queued) in [("a", true), ("b", true), ("a", false)] {
            add_hidden(TENANT_MARKER, tenant);
            let id = laravel::queue::dispatch(Scoped { n: 1 }).await.unwrap();
            assert_eq!(id.is_some(), queued, "{tenant}");
        }
        for (tenant, queued) in [("a", true), ("b", false)] {
            add_hidden(TENANT_MARKER, tenant);
            let id = laravel::queue::dispatch(Unscoped { n: 1 }).await.unwrap();
            assert_eq!(id.is_some(), queued, "{tenant}");
        }
        add_hidden(TENANT_MARKER, "A/../b");
        assert_eq!(tenant_unique_id("x"), "central:x", "malformed marker");
    })
    .await;
    fake.assert_pushed_times::<Scoped>(2);
    fake.assert_pushed_times::<Unscoped>(1);
}
