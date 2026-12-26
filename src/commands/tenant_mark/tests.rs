use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use laravel::testing::MakesConsoleRequests;

use super::*;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::domain::Domain;
use crate::plan::Target;

/// The mark in each tenant's database; `None` has none, `Some("?")` does not answer, and in
/// `Some("~")` a restore did not finish.
#[derive(Default)]
struct Marks {
    marks: Mutex<BTreeMap<&'static str, Option<&'static str>>>,
    writes: Mutex<Vec<String>>,
}

impl TenancyBackend for Marks {
    fn tenant_for_domain<'a>(
        &'a self,
        _: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        let ids = self.marks.lock().unwrap();
        let ids = ids.keys().map(|id| (*id).to_owned()).collect();
        Box::pin(async move { Ok(ids) })
    }

    fn expected_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn recorded_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn pending_seeders<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        _: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Ok(()) })
    }

    fn database_mark<'a>(
        &'a self,
        tenant: &'a TenantId,
        action: MarkAction,
    ) -> BoxFuture<'a, BackendResult<MarkState>> {
        Box::pin(async move {
            let mut marks = self.marks.lock().unwrap();
            let Some((id, mark)) = marks.iter_mut().find(|(id, _)| **id == tenant.as_str()) else {
                return Err(BackendError::new("tenant is unknown"));
            };
            if action != MarkAction::Read {
                self.writes.lock().unwrap().push(tenant.to_string());
                *mark = mark.or(Some(*id));
            }
            Ok(match *mark {
                None => MarkState::Missing,
                Some("?") => return Err(BackendError::new("no answer")),
                Some("~") => MarkState::Unfinished,
                Some(owner) if owner == *id => MarkState::Own,
                Some(owner) => MarkState::Other(TenantId::new(owner).ok()),
            })
        })
    }
}

fn app(marks: &Arc<Marks>) -> laravel::Application {
    let marks = marks.clone();
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            register(app);
            app.instance_as::<dyn TenancyBackend>(marks);
        })
        .create()
}

fn marks(of: &[(&'static str, Option<&'static str>)]) -> Arc<Marks> {
    let marks = Marks::default();
    marks.marks.lock().unwrap().extend(of.iter().copied());
    Arc::new(marks)
}

#[laravel::test]
async fn nothing_is_written_without_apply_and_a_foreign_mark_never_changes() {
    let store = marks(&[
        ("a", None),
        ("b", Some("b")),
        ("c", Some("a")),
        ("d", Some("?")),
        ("e", None),
        ("f", Some("~")),
    ]);
    let app = app(&store);
    app.command("tenant:mark --all")
        .await
        .assert_failed()
        .assert_output_contains("a: would be marked")
        .assert_output_contains("b: has its mark already")
        .assert_output_contains("c: refused: its database is marked as the tenant `a`")
        .assert_output_contains("d: failed")
        .assert_output_contains("f: refused: a restore of this tenant did not finish")
        .assert_output_contains("Nothing was written. 2 databases");
    assert!(store.writes.lock().unwrap().is_empty());

    app.command("tenant:mark --all --apply")
        .await
        .assert_failed()
        .assert_output_contains("a: marked")
        .assert_output_contains("e: marked");
    assert_eq!(*store.writes.lock().unwrap(), ["a", "e"]);
    assert_eq!(store.marks.lock().unwrap()["c"], Some("a"));
}

#[laravel::test]
async fn one_tenant_or_all_must_be_named() {
    let store = marks(&[("a", None), ("b", None)]);
    let app = app(&store);
    app.command("tenant:mark --apply").await.assert_failed();
    app.command("tenant:mark a --all --apply")
        .await
        .assert_failed();
    app.command("tenant:mark nobody --apply")
        .await
        .assert_failed();
    app.command("tenant:mark ../b --apply")
        .await
        .assert_failed();
    assert!(store.writes.lock().unwrap().is_empty());
    app.command("tenant:mark a --apply")
        .await
        .assert_successful();
    assert_eq!(*store.writes.lock().unwrap(), ["a"]);
}
