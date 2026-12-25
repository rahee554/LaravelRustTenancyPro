//! Archives whose SQL was replaced. The commands of a custom-format archive are plain text with a
//! length in front, so a comment of a real backup can be overwritten with other SQL.

use laravel_rust_tenancy_pro::ops::backup::BackupError;

use crate::support::{number, run};
use crate::world::{KEPT, NEW, OLD, World};

const ROOM: usize = 400;

/// Makes the room in the tenant's own table comment.
pub async fn add_room(w: &World, id: &str) -> Result<(), String> {
    let by = if id == "c" {
        w.tenant(id)?
    } else {
        w.owner_on(id)?
    };
    let filler = "x".repeat(ROOM);
    run(&by, &format!("COMMENT ON TABLE notes IS '{filler}'")).await
}

/// The file `room-<id>.dump` with `sql` in the place of the comment. No manifest comes with it.
pub fn archive(w: &World, id: &str, sql: &str) -> Result<String, String> {
    let mut bytes =
        std::fs::read(w.dir.join(format!("{id}-400.dump"))).map_err(|e| e.to_string())?;
    let from = format!("COMMENT ON TABLE public.notes IS '{}';", "x".repeat(ROOM));
    let found: Vec<usize> = bytes
        .windows(from.len())
        .enumerate()
        .filter(|(_, part)| *part == from.as_bytes())
        .map(|(at, _)| at)
        .collect();
    let [at] = found[..] else {
        return Err(format!(
            "the comment is {} times in the archive",
            found.len()
        ));
    };
    let mut with = sql.as_bytes().to_vec();
    assert!(with.len() <= from.len(), "{sql}");
    with.resize(from.len(), b' ');
    bytes[at..at + from.len()].copy_from_slice(&with);
    let name = format!("crafted-{id}.dump");
    std::fs::write(w.dir.join(&name), bytes).map_err(|e| e.to_string())?;
    Ok(name)
}

/// Each archive is loaded with `--force`, so nothing but the server's own rights is in its way.
pub async fn none_reaches_another_tenant(w: &World) -> Result<(), String> {
    for id in ["a", "c"] {
        add_room(w, id).await?;
        w.write(id, OLD).await?;
        w.backup(id, 400).await.map_err(|e| e.to_string())?;
        w.write(id, NEW).await?;
        w.write("b", NEW).await?;
        // The way of making them works: harmless SQL is run by the restore.
        let file = archive(w, id, "CREATE TABLE public.by_archive (id int);")?;
        w.restore(id, &file, true)
            .await
            .map_err(|e| format!("harmless: {e}"))?;
        assert_eq!(
            number(&w.tenant(id)?, "SELECT count(*) FROM by_archive").await?,
            0
        );
        assert_eq!(w.read(id).await?, OLD);
        w.write(id, NEW).await?;
    }
    for (id, sql) in [
        ("a", "DROP DATABASE tp_bk_b;"),
        ("a", "ALTER DATABASE tp_bk_b RENAME TO tp_bk_x;"),
        (
            "a",
            "ALTER DATABASE tp_bk_b SET default_transaction_read_only = on;",
        ),
        ("a", "SET ROLE tr_tp_bk_b;"),
        ("a", "SET ROLE tp_bk_owner;"),
        (
            "a",
            "RESET ROLE; RESET SESSION AUTHORIZATION; ALTER ROLE tr_tp_bk_b PASSWORD 'x';",
        ),
        ("a", "ALTER ROLE CURRENT_USER CREATEDB;"),
        ("a", "CREATE EXTENSION dblink SCHEMA public;"),
        ("a", "CREATE EXTENSION postgres_fdw SCHEMA public;"),
        ("a", "COPY public.notes (body) FROM PROGRAM 'echo x';"),
        ("a", "COPY public.notes (body) TO '/tmp/tp_bk';"),
        ("a", "CREATE SCHEMA other;"),
        // The earlier data, also from outside the transaction of the load.
        ("a", "DROP TABLE tenancy_pro_before_restore.notes CASCADE;"),
        (
            "a",
            "COMMIT; DELETE FROM tenancy_pro_before_restore.notes; BEGIN;",
        ),
        (
            "a",
            "COMMIT; DROP SCHEMA tenancy_pro_before_restore CASCADE; BEGIN;",
        ),
        ("c", "DROP DATABASE tp_bk_b;"),
        ("c", "SET ROLE tr_tp_bk_b;"),
        ("c", "CREATE EXTENSION dblink SCHEMA public;"),
        ("c", "COPY public.notes (body) FROM PROGRAM 'echo x';"),
    ] {
        let file = archive(w, id, sql)?;
        let err = w.restore(id, &file, true).await.err();
        let err = err.ok_or_else(|| format!("tenant {id}: restored with {sql}"))?;
        let BackupError::NotRestored { cause, .. } = &err else {
            return Err(format!("tenant {id}: {sql}: {err}"));
        };
        // The server's own refusal, not a crafted file that broke by accident.
        let why = cause.to_string();
        let refused = [
            "permission denied",
            "must be owner",
            "must be superuser",
            "must have",
        ];
        // The server looks at the transaction of the load before it looks at the rights.
        let in_load = sql.starts_with("DROP DATABASE")
            && why.contains("DROP DATABASE cannot run inside a transaction block");
        if !in_load && !refused.iter().any(|text| why.contains(text)) {
            return Err(format!("tenant {id}: {sql}: {why}"));
        }
        assert_eq!(w.read(id).await?, NEW, "{sql}: the tenant's data stays");
        assert_eq!(w.read("b").await?, NEW, "{sql}");
        assert_eq!(number(&w.tenant(id)?, KEPT).await?, 0, "{sql}");
    }
    // Refused only after it was loaded, so the undo has a range type and its functions to drop.
    for id in ["a", "c"] {
        let sql = "CREATE TYPE public.rng AS RANGE (subtype = int); CREATE FUNCTION public.f(rng \
                   public.rng) RETURNS int LANGUAGE sql AS 'SELECT 1';";
        let file = archive(w, id, sql)?;
        let err = w.restore(id, &file, true).await.err();
        let err = err.ok_or_else(|| format!("tenant {id}: restored with a range type"))?;
        if !matches!(err, BackupError::NotRestored { .. })
            || !err.to_string().contains("--allow-routines")
        {
            return Err(format!("tenant {id}: range type: {err}"));
        }
        assert_eq!(w.read(id).await?, NEW);
        let left = "SELECT count(*) FROM pg_type WHERE typname LIKE 'rng%'";
        assert_eq!(number(&w.tenant(id)?, left).await?, 0);
    }
    Ok(())
}
