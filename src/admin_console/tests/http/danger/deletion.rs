use laravel::db::col;

use super::{DAY, Owner, assert_changed, connection, hidden, owner};
use crate::admin_console::now;
use crate::admin_console::role::AdminRole;

const PAGE: &str = "/tenants/acme/deletion";
const CANCEL: &str = "/tenants/acme/deletion/cancel";

impl Owner {
    pub(super) async fn purge_after(&self, id: &str) -> Option<i64> {
        self.site
            .app
            .scope(async || {
                let row = connection()
                    .table("tenant_deletions")
                    .select(["purge_after"])
                    .filter(col("tenant_id").eq(id))
                    .first::<(i64,)>()
                    .await
                    .expect("reads");
                row.map(|(at,)| at)
            })
            .await
    }
}

#[laravel::test]
async fn a_deletion_is_scheduled_with_a_reason_listed_and_cancelled() {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    assert!(owner.page("/tenants/acme").await.contains("/deletion\""));
    let done = owner.confirm(PAGE, PAGE, "acme").await;
    assert_eq!(done.status().as_u16(), 303, "{}", done.text());
    let at = owner.purge_after("acme").await.expect("scheduled");
    assert!((at - now() - 30 * DAY).abs() < 60, "{at}");
    for path in [PAGE, "/deletions"] {
        let page = owner.page(path).await;
        assert!(page.contains("The contract ended"), "{page}");
        assert!(page.contains("alice"), "{page}");
    }
    assert!(owner.exists("acme").await && owner.file("acme").is_file());

    let wrong = owner.post(CANCEL, &[("confirm", "other")]).await;
    assert_eq!(wrong.status().as_u16(), 422);
    assert!(owner.purge_after("acme").await.is_some());
    let done = owner.post(CANCEL, &[("confirm", "acme")]).await;
    assert_eq!(done.status().as_u16(), 303, "{}", done.text());
    assert_eq!(owner.purge_after("acme").await, None);
    assert_eq!(owner.site.count("tenancy_admin_deletions").await, 0);
    assert!(owner.page("/deletions").await.contains("No deletion is"));
    for action in ["tenant.deletion.schedule", "tenant.deletion.cancel"] {
        assert_eq!(owner.site.audited(action, "started").await, 1, "{action}");
        assert_eq!(owner.site.audited(action, "done").await, 1, "{action}");
    }
}

#[laravel::test]
async fn days_and_reason_are_checked() {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    let seen = hidden(&owner.page(PAGE).await, "seen");
    let long = "a".repeat(501);
    for (days, reason) in [
        ("0", "why"),
        ("3651", "why"),
        ("-1", "why"),
        ("", "why"),
        ("30", ""),
        ("30", "two\nlines"),
        ("30", long.as_str()),
    ] {
        let fields = [
            ("seen", seen.as_str()),
            ("confirm", "acme"),
            ("days", days),
            ("reason", reason),
        ];
        let refused = owner.post(PAGE, &fields).await;
        assert_eq!(refused.status().as_u16(), 422, "{days} {reason}");
    }
    assert_eq!(owner.purge_after("acme").await, None);
}

#[laravel::test]
async fn a_changed_tenant_is_shown_again() {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    let page = owner.page(PAGE).await;
    owner.set_status("acme", "active").await;
    let answer = owner.send(&page, PAGE, "acme").await;
    let shown = assert_changed(&owner, &answer).await;
    assert!(shown.contains("Suspend it first"), "{shown}");
    assert_eq!(owner.purge_after("acme").await, None);

    // Scheduled by somebody else meanwhile: that time is not moved.
    owner.set_status("acme", "inactive").await;
    owner.due_in("acme", 3 * DAY).await;
    let before = owner.purge_after("acme").await;
    let answer = owner.send(&page, PAGE, "acme").await;
    assert_changed(&owner, &answer).await;
    assert_eq!(owner.purge_after("acme").await, before);
}

/// It only brings back "not deleted", so the switch does not stop it; the role does.
#[laravel::test]
async fn a_deletion_can_be_cancelled_with_the_switch_off_by_an_owner_only() {
    let owner = Owner::new().await;
    owner.add_tenant("acme").await;
    owner.due_in("acme", 3 * DAY).await;
    owner.become_role(AdminRole::Operator).await;
    let refused = owner.post(CANCEL, &[("confirm", "acme")]).await;
    assert_eq!(refused.status().as_u16(), 403);
    assert!(owner.purge_after("acme").await.is_some());
    // An operator still sees the list, without the links of an owner.
    let list = owner.page("/deletions").await;
    assert!(list.contains("acme") && !list.contains("/deletion\""));
    owner.become_role(AdminRole::Owner).await;
    let done = owner.post(CANCEL, &[("confirm", "acme")]).await;
    assert_eq!(done.status().as_u16(), 303, "{}", done.text());
    assert_eq!(owner.purge_after("acme").await, None);
}
