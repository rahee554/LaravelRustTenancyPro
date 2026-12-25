use super::{ON, Owner, assert_changed};
use crate::admin_console::tests::world::CENTRAL_BEHIND;
use crate::backend::TenancyBackend as _;
use crate::plan::Target;

const PAGE: &str = "/migrations/central";

#[laravel::test]
async fn the_pending_central_migrations_are_shown_and_run() {
    let owner = Owner::with(&ON, &[CENTRAL_BEHIND]).await;
    let all = owner.page("/migrations").await;
    assert!(all.contains("/migrations/central\""), "{all}");
    let page = owner.page(PAGE).await;
    for name in ["create_orders_table", "add_notes_to_orders_table"] {
        assert!(page.contains(name), "{page}");
    }
    assert!(!page.contains("create_customers_table"), "{page}");
    let started = owner.send(&page, PAGE, "central").await;
    let ended = owner.finished(&started).await;
    assert!(ended.contains("Migrations run: 2."), "{ended}");
    assert!(ended.contains("Central database"), "{ended}");
    assert!(owner.page(PAGE).await.contains("Nothing is pending."));
    for outcome in ["started", "done"] {
        assert_eq!(owner.site.audited("central.migrate", outcome).await, 1);
    }
}

#[laravel::test]
async fn another_list_of_migrations_is_shown_again() {
    let owner = Owner::with(&ON, &[CENTRAL_BEHIND]).await;
    let page = owner.page(PAGE).await;
    // Somebody ran them on the server.
    let run = owner.world.apply_migrations(&Target::Central, &[]).await;
    run.expect("runs");
    let answer = owner.send(&page, PAGE, "central").await;
    assert_changed(&owner, &answer).await;
    owner.nothing_started("migrate-central").await;
}
