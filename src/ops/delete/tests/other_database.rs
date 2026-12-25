//! The backup hook must have saved the very database that is about to be dropped.

use std::io::Write;

use super::*;
use crate::backend::TenancyBackend;
use crate::domain::Domain;
use crate::ops::backup::{
    BackupError, BackupSettings, ProcessRunner, TenantConnections, ToolCommand, ToolIo, ToolOutput,
};
use crate::ops::delete::BackupBeforeDrop;
use crate::plan::Target;
use crate::secret::Secret;
use crate::tenant::TenantDatabase;

/// Knows one tenant, `old`, whose connection leads to the database named here.
struct Leads(&'static str);

impl TenancyBackend for Leads {
    fn tenant_for_domain<'a>(
        &'a self,
        _: &'a Domain,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        no()
    }
    fn tenant_ids(&self) -> BoxFuture<'_, Result<Vec<String>, BackendError>> {
        Box::pin(async { Ok(vec!["old".to_owned()]) })
    }
    fn expected_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        no()
    }
    fn recorded_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        no()
    }
    fn pending_seeders<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        no()
    }
    fn apply_migrations<'a>(
        &'a self,
        _: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        no()
    }
}

impl TenantConnections for Leads {
    fn connection<'a>(
        &'a self,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async {
            Ok(Some(TenantDatabase {
                host: "h".to_owned(),
                name: DatabaseName::new(self.0).unwrap(),
                username: "app".to_owned(),
                password: Secret::new("pw"),
                engine: None,
            }))
        })
    }
}

/// A dump tool that always succeeds.
struct Dumps;

impl ProcessRunner for Dumps {
    fn run<'a>(
        &'a self,
        _: &'a ToolCommand,
        io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        Box::pin(async move {
            let mut out = io.stdout.unwrap();
            out.write_all(b"-- Dump completed on 2026-01-01  0:00:00\n")
                .unwrap();
            Ok(ToolOutput {
                success: true,
                status: "exit 0".to_owned(),
                stderr: String::new(),
            })
        })
    }
}

#[test]
fn a_backup_of_another_database_means_no_drop() {
    let dir = std::env::temp_dir().join(format!("tp-otherdb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let settings = BackupSettings::new(&dir);
    let due = NOW + SECS_PER_DAY;
    let purge = |leads: Leads, unix_secs| {
        let a = admin(vec![row("old", TenantStatus::Suspended, "t_old")]);
        let s = Schedule::default();
        sched(&a, &s, "old", Some("old"), 1).unwrap();
        let hook = BackupBeforeDrop {
            backend: &leads,
            connections: &leads,
            runner: &Dumps,
            settings: &settings,
            unix_secs,
        };
        let out = run(purge_due(&a, &s, &hook, due, true)).unwrap();
        let dropped = a.dropped.lock().unwrap().len();
        let scheduled = s.0.lock().unwrap().len();
        (out[0].outcome.clone(), dropped, scheduled)
    };
    let other = purge(Leads("t_other"), 1);
    let same = purge(Leads("T_OLD"), 2);
    std::fs::remove_dir_all(&dir).unwrap();

    assert!(
        matches!(&other.0, PurgeOutcome::HookFailed(why) if why.to_string().contains("another database")),
        "{other:?}"
    );
    assert_eq!((other.1, other.2), (0, 1), "not dropped, still scheduled");
    assert!(matches!(same.0, PurgeOutcome::Purged(_)), "{same:?}");
    assert_eq!((same.1, same.2), (1, 0));
}
