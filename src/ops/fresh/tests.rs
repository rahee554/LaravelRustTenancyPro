//! The guards, the order of the steps and what a failure leaves, over fakes. The real drop is
//! covered by `commands::tenant_migrate_fresh::tests` (SQLite).

use super::*;
use crate::fake_backend::block_on;
use crate::ops::backup::{BackupError, BackupLocation, BackupSettings, StopFlag};
use crate::tenant::TenantStatus;

mod fakes;

use fakes::{Fault, Scratch, World};

const STATUSES: [TenantStatus; 4] = [
    TenantStatus::Active,
    TenantStatus::Inactive,
    TenantStatus::Suspended,
    TenantStatus::Blocked,
];

fn run_stoppable(
    world: &World,
    dir: &Scratch,
    request: &FreshRequest<'_>,
    stop: StopFlag,
) -> Result<FreshReport, FreshError> {
    let location = BackupLocation::Directory(dir.0.clone());
    let settings = BackupSettings::new("");
    let backups = TenantBackups {
        backend: world,
        connections: world,
        runner: world,
        engine: &BackupEngine::MySql,
        location: &location,
        settings: &settings,
        stop,
    };
    block_on(migrate_fresh(&backups, world, world, request))
}

fn run(
    world: &World,
    dir: &Scratch,
    request: &FreshRequest<'_>,
) -> Result<FreshReport, FreshError> {
    run_stoppable(world, dir, request, StopFlag::default())
}

/// A request every guard accepts for a tenant that is not active.
fn good() -> FreshRequest<'static> {
    FreshRequest {
        id: Some("a"),
        confirm: Some("a"),
        force: true,
        local: true,
        backup: Some(1),
        ..FreshRequest::default()
    }
}

#[test]
fn every_combination_of_the_guards_drops_only_when_all_are_met() {
    let dir = Scratch::new();
    let mut cases = 0_u64;
    let mut ran = 0;
    for id in [None, Some("a")] {
        for confirm in [None, Some("a"), Some("A")] {
            for status in STATUSES {
                // all, force, production, local, live, no_backup, seed
                for bits in 0..128_u32 {
                    let bit = |i: u32| bits & (1 << i) != 0;
                    let (all, force, production, local) = (bit(0), bit(1), bit(2), bit(3));
                    let (live, no_backup, seed) = (bit(4), bit(5), bit(6));
                    cases += 1;
                    let request = FreshRequest {
                        id,
                        all,
                        confirm,
                        force,
                        production,
                        local,
                        live,
                        backup: (!no_backup).then_some(cases),
                        seed,
                    };
                    let world = World::new(status);
                    let got = run(&world, &dir, &request);
                    let case = format!("{request:?} {status:?}: {got:?}");

                    // The first guard that is not met, in the order of the module docs.
                    let refusal: Option<fn(&FreshError) -> bool> = if all {
                        Some(|e| matches!(e, FreshError::AllRefused))
                    } else if id.is_none() {
                        Some(|e| matches!(e, FreshError::MissingId))
                    } else if confirm != Some("a") {
                        Some(|e| matches!(e, FreshError::ConfirmationRequired(_)))
                    } else if !force {
                        Some(|e| matches!(e, FreshError::ForceRequired))
                    } else if !local && !production {
                        Some(|e| matches!(e, FreshError::ProductionRequired))
                    } else if live && no_backup {
                        Some(|e| matches!(e, FreshError::LiveNeedsBackup))
                    } else if status == TenantStatus::Active && !live {
                        Some(|e| matches!(e, FreshError::Active(_)))
                    } else {
                        None
                    };
                    match refusal {
                        Some(is_expected) => {
                            assert!(got.as_ref().err().is_some_and(is_expected), "{case}");
                            assert!(world.log().is_empty(), "{case}");
                        }
                        None => {
                            assert!(got.is_ok(), "{case}");
                            let mut steps = vec!["drop tenant_a", "migrate"];
                            if !no_backup {
                                steps.insert(0, "backup");
                            }
                            if seed {
                                steps.push("seed");
                            }
                            assert_eq!(world.log(), steps, "{case}");
                            ran += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(cases, 2 * 3 * 4 * 128);
    assert!(ran > 0);
}

#[test]
fn invalid_ids_are_refused() {
    for id in ["", "A", "../a", "a b", "central.db"] {
        let request = FreshRequest {
            id: Some(id),
            confirm: Some(id),
            ..good()
        };
        assert!(
            matches!(
                check_fresh_request(&request),
                Err(FreshError::InvalidTenantId)
            ),
            "{id:?}"
        );
    }
}

#[test]
fn a_wrong_target_is_refused_and_nothing_is_dropped() {
    type Check = fn(&FreshError) -> bool;
    let dir = Scratch::new();
    let cases: [(World, Check); 6] = [
        (World::failing(Fault::OpensCentral), |e| {
            matches!(e, FreshError::CentralDatabase(_))
        }),
        (World::failing(Fault::OpensAnother), |e| {
            matches!(e, FreshError::TargetMismatch { .. })
        }),
        (World::failing(Fault::NoMigrations), |e| {
            matches!(e, FreshError::NoMigrations(_))
        }),
        (World::failing(Fault::Backup), |e| {
            matches!(e, FreshError::BackupFailed(_))
        }),
        (
            {
                let world = World::new(TenantStatus::Suspended);
                world.state().database = "Central_DB";
                world
            },
            |e| matches!(e, FreshError::CentralDatabase(_)),
        ),
        (
            {
                let world = World::new(TenantStatus::Suspended);
                world.state().other_database = "TENANT_A";
                world
            },
            |e| matches!(e, FreshError::SharedDatabase { .. }),
        ),
    ];
    for (world, is_expected) in cases {
        let err = run(&world, &dir, &good()).unwrap_err();
        assert!(is_expected(&err), "{err}");
        assert!(!world.log().iter().any(|s| s.starts_with("drop")), "{err}");
    }
}

#[test]
fn a_tenant_activated_during_the_backup_is_refused() {
    let dir = Scratch::new();
    let world = World::failing(Fault::ActivatedDuringBackup);
    let err = run(&world, &dir, &good()).unwrap_err();
    assert!(matches!(err, FreshError::Active(_)), "{err}");
    assert_eq!(world.log(), ["backup"]);
}

#[test]
fn an_unfinished_tenant_is_refused_before_the_backup() {
    let dir = Scratch::new();
    let world = World::failing(Fault::Unfinished);
    let err = run(&world, &dir, &good()).unwrap_err();
    assert!(matches!(err, FreshError::Unfinished(_)), "{err}");
    assert!(world.log().is_empty());
}

#[test]
fn a_stop_before_the_drop_drops_nothing() {
    let dir = Scratch::new();
    let world = World::new(TenantStatus::Suspended);
    let stop = StopFlag::default();
    stop.stop();
    let request = FreshRequest {
        backup: None,
        ..good()
    };
    let err = run_stoppable(&world, &dir, &request, stop).unwrap_err();
    assert!(matches!(err, FreshError::Cancelled), "{err}");
    assert!(world.log().is_empty());
}

#[test]
fn the_lock_of_backup_and_restore_is_held() {
    let dir = Scratch::new();
    let world = World::new(TenantStatus::Suspended);
    let held = OperationLock::acquire(&dir.0, &TenantId::new("a").unwrap()).unwrap();
    let err = run(&world, &dir, &good()).unwrap_err();
    assert!(
        matches!(&err, FreshError::Refused(e) if matches!(**e, BackupError::Busy(_))),
        "{err}"
    );
    assert!(world.log().is_empty());
    drop(held);
    run(&world, &dir, &good()).expect("free again");
}

#[test]
fn a_failure_after_the_drop_says_what_is_left_and_how_to_go_on() {
    let request = FreshRequest {
        seed: true,
        ..good()
    };
    let restore = "tenant:restore a a-1.sql --confirm=a";
    for (fault, expected) in [
        (Fault::Drop, "Some tables may be gone"),
        (Fault::NotEmptied, "still recorded"),
        (Fault::Migrate, "Applied: m1. Pending: m2."),
        (Fault::Seed, "partly seeded"),
    ] {
        let dir = Scratch::new();
        let text = run(&World::failing(fault), &dir, &request)
            .unwrap_err()
            .to_string();
        assert!(text.contains(expected), "{text}");
        assert!(text.contains(restore), "{text}");
    }
    let dir = Scratch::new();
    let request = FreshRequest {
        backup: None,
        ..good()
    };
    let text = run(&World::failing(Fault::Migrate), &dir, &request)
        .unwrap_err()
        .to_string();
    assert!(text.contains("No backup was taken"), "{text}");
    assert!(
        text.contains("tenant:migrate --domain=a.example.com"),
        "{text}"
    );
}

#[test]
fn the_same_database_is_the_same_name_on_one_kind_of_server_or_the_same_file() {
    let server = |engine, name: &str| DatabaseIdentity::Server {
        engine,
        name: name.to_owned(),
    };
    let file = |path: &str| DatabaseIdentity::File(path.into());
    let all = [
        server("mysql", "db"),
        server("mysql", "DB"),
        server("mysql", "other"),
        server("postgres", "db"),
        file("/x/db"),
        file("/x/other"),
    ];
    for (i, a) in all.iter().enumerate() {
        for (j, b) in all.iter().enumerate() {
            let same = i == j || (i.min(j), i.max(j)) == (0, 1);
            assert_eq!(a.is_same(b), same, "{a:?} {b:?}");
        }
    }
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_tenant_folders_keep_equal_names_apart_and_a_flat_directory_does_not() {
    use std::sync::Arc;

    use crate::sqlite::SqliteDirectory;

    let dir = Scratch::new();
    let (a, b) = (TenantId::new("a").unwrap(), TenantId::new("b").unwrap());
    let name = DatabaseName::new("app").unwrap();
    let folders = BackupEngine::Sqlite(Arc::new(SqliteDirectory::new(&dir.0).unwrap()));
    let flat = BackupEngine::Sqlite(Arc::new(SqliteDirectory::flat(&dir.0).unwrap()));
    assert!(own_files(&folders, &a, &b, &name));
    assert!(!own_files(&flat, &a, &b, &name));
    assert!(!own_files(&BackupEngine::MySql, &a, &b, &name));
}
