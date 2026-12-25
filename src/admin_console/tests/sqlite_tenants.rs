//! The create steps of the crate's own SQLite `TenantAdmin`: what is left of an earlier tenant,
//! and two runs of one create at the same time.

use std::path::PathBuf;

use laravel::Application;

use super::world::World;
use super::{Scratch, world_create};
use crate::admin_console::tenant_port::{TenantPort, tenant_port};
use crate::domain::Domain;
use crate::ops::admin::{NewTenant, create_tenant};
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantId};

pub(super) fn wanted(id: &str) -> NewTenant {
    let id = TenantId::new(id).expect("an id");
    NewTenant {
        domain: Domain::parse(&format!("{id}.example")).expect("a domain"),
        database: DatabaseName::new(crate::pending::default_database_name(&id)).expect("a name"),
        id,
        host: None,
        username: None,
        password: Secret::new(""),
    }
}

/// The port of an application that registers no `TenantAdmin`.
pub(super) async fn port() -> TenantPort {
    tenant_port().await.expect("reads").expect("a port")
}

pub(super) async fn application() -> (Scratch, World, Application) {
    application_with(&[]).await
}

pub(super) async fn application_with(env: &[(&str, &str)]) -> (Scratch, World, Application) {
    let scratch = Scratch::new();
    drop(scratch.migrated().await);
    let world = World::new(&scratch.0, &[]).without_admin();
    let app = scratch.app_with_world(env, &world);
    app.boot().await.expect("boots");
    (scratch, world, app)
}

/// The place of the tenant's file, in a folder that exists.
pub(super) fn place(world: &World, new: &NewTenant) -> PathBuf {
    let file = world_create::file(&world.base, &new.id);
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("the folder");
    file
}

/// An earlier create stopped after it was done but before it removed its record; the tenant was
/// then removed and its file kept.
#[laravel::test]
async fn a_new_tenant_never_takes_over_the_file_of_an_earlier_one() {
    let (_scratch, world, app) = application().await;
    let new = wanted("acme");
    let file = place(&world, &new);
    std::fs::write(&file, b"an earlier tenant").expect("the old file");
    std::fs::write(file.with_extension("creating"), b"").expect("the old record");
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        admin.reserve(&new).await.expect("reserves");
        let owned = admin.owns_database(&new.id, &new.database).await;
        assert_eq!(owned, Ok(false));
        // The run stopped here. The next one goes on with the row, not with the file.
        let empty = Secret::new("");
        let name = new.database.as_str();
        let again = create_tenant(admin, "acme", "acme.example", name, None, None, empty).await;
        let error = again.expect_err("the file is not its own").to_string();
        assert!(error.contains("did not make it"), "{error}");
        assert_eq!(admin.provisioning(&new.id).await, Ok(true));
    })
    .await;
    let kept = std::fs::read(&file).expect("the old file");
    assert_eq!(kept, b"an earlier tenant");
}

#[laravel::test]
async fn a_record_that_cannot_be_removed_stops_the_create() {
    let (_scratch, world, app) = application().await;
    let new = wanted("acme");
    let record = place(&world, &new).with_extension("creating");
    std::fs::create_dir(&record).expect("a folder in its place");
    app.scope(async || {
        let port = port().await;
        let error = port.admin().reserve(&new).await.expect_err("it stays");
        let words = error.to_string();
        assert!(words.contains("record of an earlier create"), "{words}");
        assert_eq!(port.admin().find(&new.id).await, Ok(None));
    })
    .await;
}

/// One run fails and undoes its work while another, which goes on with the same row, ends well.
#[laravel::test]
async fn a_finished_tenant_keeps_its_database_whoever_comes_first() {
    let (_scratch, world, app) = application().await;
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        for n in 0..6 {
            let new = wanted(&format!("t{n}"));
            admin.reserve(&new).await.expect("reserves");
            admin.create_database(&new).await.expect("creates");
            let undo = admin.drop_database(&new.database);
            let finish = admin.finish_create(&new.id);
            let (undone, finished) = match n {
                0 => {
                    let undone = undo.await;
                    (undone, finish.await)
                }
                1 => {
                    let finished = finish.await;
                    (undo.await, finished)
                }
                _ => futures_util::future::join(undo, finish).await,
            };
            assert_ne!(undone.is_ok(), finished.is_ok(), "{undone:?} {finished:?}");
            let file = world_create::file(&world.base, &new.id);
            assert_eq!(file.exists(), finished.is_ok(), "{n}");
            let open = admin.provisioning(&new.id).await;
            assert_eq!(open, Ok(undone.is_ok()), "{n}");
        }
    })
    .await;
}
