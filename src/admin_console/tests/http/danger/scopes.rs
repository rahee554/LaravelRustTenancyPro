//! Backups of the files, alone and with the database: made, listed and restored in the console.

use std::path::PathBuf;
use std::time::Duration;

use super::{Owner, hidden, key_in, owner};
use crate::admin_console::role::AdminRole;

impl Owner {
    fn note(&self, id: &str) -> PathBuf {
        self.world.base.join(id).join("files").join("note.txt")
    }

    fn write_note(&self, id: &str, text: &str) {
        let note = self.note(id);
        std::fs::create_dir_all(note.parent().expect("a folder")).expect("makes it");
        std::fs::write(note, text).expect("writes");
    }

    fn read_note(&self, id: &str) -> String {
        std::fs::read_to_string(self.note(id)).expect("reads")
    }

    /// Makes a backup from the form on `page` and returns the job's page.
    async fn back_up_as(&self, page: &str, to: &str, more: &[(&str, &str)]) -> String {
        let key = key_in(&self.page(page).await);
        let mut fields = vec![("request", key.as_str())];
        fields.extend(more);
        let started = self.post(to, &fields).await;
        let ended = self.finished(&started).await;
        // The next one, made in the same second, would have the same name.
        laravel::task::sleep(Duration::from_millis(1_100)).await;
        ended
    }

    /// The name of the one backup that ends in `end`.
    fn one(&self, id: &str, end: &str) -> String {
        let names = std::fs::read_dir(self.folder(id)).expect("reads");
        let mut names = names
            .map(|entry| entry.expect("an entry").file_name())
            .map(|name| name.into_string().expect("a name"))
            .filter(|name| name.ends_with(end));
        let name = names.next().expect("a backup");
        assert_eq!(names.next(), None);
        name
    }
}

#[laravel::test]
async fn both_are_one_line_in_the_lists_and_go_back_together() {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    owner.write_note("acme", "old");
    let ended = owner
        .back_up_as(
            "/tenants/acme",
            "/tenants/acme/backup",
            &[("scope", "both")],
        )
        .await;
    assert!(ended.contains("for the database and the files"), "{ended}");
    assert!(ended.contains("and 1 file, 3 bytes"), "{ended}");
    assert!(!ended.contains("tp_admin_console_"), "{ended}");
    let set = owner.one("acme", ".both");
    for list in ["/tenants/acme/backups", "/backups"] {
        let page = owner.page(list).await;
        assert!(page.contains(&set), "{page}");
        assert!(
            !page.contains(".files.tar") && !page.contains(".sqlite"),
            "{page}"
        );
        assert!(page.contains(">Database and files</td>"), "{page}");
        assert!(!page.contains("Missing"), "{page}");
    }

    owner.write_note("acme", "new");
    owner.empty("acme");
    let to = "/tenants/acme/restore";
    let page = owner.page(&format!("{to}?file={set}")).await;
    assert!(
        page.contains("database and all its files are replaced"),
        "{page}"
    );
    assert!(!page.contains("stay as they are"), "{page}");
    let ended = owner.finished(&owner.send(&page, to, "acme").await).await;
    assert!(ended.contains(&format!("Restored from {set}.")), "{ended}");
    assert_eq!(
        (owner.customers("acme"), owner.read_note("acme")),
        (3, "old".to_owned())
    );
}

#[laravel::test]
async fn files_alone_leave_the_database_and_do_not_count_as_a_backup_of_the_data() {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    owner.write_note("acme", "old");
    // From the page of all backups, where the tenant is typed.
    let fields = [("tenant", " acme "), ("scope", "files")];
    let ended = owner.back_up_as("/backups", "/backups", &fields).await;
    assert!(
        ended.contains("The database is not in this backup."),
        "{ended}"
    );
    let archive = owner.one("acme", ".files.tar");
    let tenants = owner.page("/tenants").await;
    assert!(tenants.contains(">None</td>"), "{tenants}");

    owner.write_note("acme", "new");
    owner.empty("acme");
    let to = "/tenants/acme/restore";
    let page = owner.page(&format!("{to}?file={archive}")).await;
    assert!(
        page.contains("All files of the tenant are replaced"),
        "{page}"
    );
    assert!(
        page.contains("database is not in this backup and stays as it is"),
        "{page}"
    );
    let ended = owner.finished(&owner.send(&page, to, "acme").await).await;
    assert!(ended.contains("database was not changed"), "{ended}");
    assert_eq!(
        (owner.customers("acme"), owner.read_note("acme")),
        (0, "old".to_owned())
    );

    // A changed archive is another one than was confirmed.
    let archive = owner.folder("acme").join(&archive);
    let page = owner
        .page(&format!("{to}?file={}", owner.first(&archive)))
        .await;
    std::fs::write(&archive, b"something else").expect("writes");
    assert!(!hidden(&page, "seen").is_empty());
    let answer = owner.send(&page, to, "acme").await;
    super::assert_changed(&owner, &answer).await;
    assert_eq!(owner.read_note("acme"), "old");
}

impl Owner {
    fn first(&self, path: &std::path::Path) -> String {
        let name = path.file_name().expect("a name");
        name.to_str().expect("text").to_owned()
    }
}

#[laravel::test]
async fn one_click_backs_up_the_database_and_an_unknown_choice_nothing() {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    for page in ["/tenants/acme", "/tenants/acme/backups", "/backups"] {
        let text = owner.page(page).await;
        let chosen = "<option value=\"database\" selected>Database</option>";
        assert!(text.contains(chosen), "{page}: {text}");
        assert_eq!(text.matches("Back up now").count(), 1, "{page}");
        assert!(text.contains("S3 are in no"), "{page}");
    }
    let key = key_in(&owner.page("/backups").await);
    for (to, scope, tenant, status) in [
        ("/tenants/acme/backup", "all", "", 422),
        ("/backups", "none", "acme", 422),
        ("/backups", "both", "", 404),
        ("/backups", "both", "../acme", 404),
        ("/backups", "both", "nobody", 404),
    ] {
        let fields = [
            ("request", key.as_str()),
            ("scope", scope),
            ("tenant", tenant),
        ];
        let answer = owner.post(to, &fields).await;
        assert_eq!(answer.status().as_u16(), status, "{to} {scope} {tenant}");
    }
    owner.nothing_started("backup").await;
    // The path decides, not a field beside it.
    owner.add_tenant("other").await;
    let fields = [("scope", "database"), ("tenant", "other")];
    owner
        .back_up_as("/tenants/acme", "/tenants/acme/backup", &fields)
        .await;
    assert_eq!(owner.backups("acme").len(), 1);
    assert!(owner.backups("other").is_empty());

    owner.become_role(AdminRole::Viewer).await;
    for page in ["/tenants/acme/backups", "/backups"] {
        assert!(!owner.page(page).await.contains("Back up now"), "{page}");
    }
    let fields = [("request", key.as_str()), ("tenant", "acme")];
    assert_eq!(owner.post("/backups", &fields).await.status().as_u16(), 403);
}

#[laravel::test]
async fn a_deleted_tenants_files_are_in_the_last_backup() {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    owner.write_note("acme", "keep me");
    owner.due_in("acme", -60).await;
    let page = owner.page("/deletions/purge").await;
    assert!(
        page.contains("the database and the files is written"),
        "{page}"
    );
    let ended = owner
        .finished(&owner.send(&page, "/deletions/purge", "purge").await)
        .await;
    assert!(
        ended.contains("Deleted. backup of the database and 1 file"),
        "{ended}"
    );
    assert!(!owner.exists("acme").await);
    let archive = std::fs::read(owner.folder("acme").join(owner.one("acme", ".files.tar")));
    let archive = archive.expect("reads");
    assert!(archive.windows(7).any(|at| at == b"keep me"));
    owner.one("acme", ".both");
    // The files are in the backup, so the copy in the tenant's folder went.
    assert!(ended.contains("its backups stay in its folder"), "{ended}");
    assert!(!owner.note("acme").exists());
}
