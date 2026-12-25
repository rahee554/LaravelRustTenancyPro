//! The backup files of one tenant, as the commands name them: `<id>-<time>.<extension>`, with an
//! optional `<file>.manifest`. A backup of the database and the files is three files; it is one line
//! here, under the name to restore it by. Listing reads only; it creates no folder.

use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::ops::backup::BackupScope;
use crate::ops::tenant_backup::scoped::set::parts_of;
use crate::tenant::TenantId;
use crate::tenant_folder::TenantFolders;

/// One backup file. No directory: a page must not show server paths.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct BackupFile {
    pub(crate) name: String,
    pub(crate) scope: BackupScope,
    /// Whether a restore loads it over the present data (MySQL), so that half of it can be there.
    pub(crate) in_place: bool,
    /// The time in the file name, Unix seconds.
    pub(crate) taken_at: i64,
    /// With both parts, for a backup of both.
    pub(crate) bytes: u64,
    /// When the file was last written, in nanoseconds; 0 when the system does not say.
    pub(crate) modified: u128,
    /// For a backup of both: that of its archive of files.
    pub(crate) manifest: bool,
}

/// The tenant's backups, newest first. A missing folder holds none.
pub(crate) async fn list(tenant: &TenantId) -> laravel::Result<Vec<BackupFile>> {
    Ok(list_in(&folder(tenant).await?, tenant.as_str()).await)
}

async fn folder(tenant: &TenantId) -> laravel::Result<PathBuf> {
    Ok(match super::settings::backup_dir() {
        Some(dir) => PathBuf::from(dir),
        None => laravel::resolve::<TenantFolders>().await?.backups(tenant),
    })
}

/// `text` with the tenant's backup folder taken out, so that a file is named without its path.
pub(crate) async fn without_folder(tenant: &TenantId, text: &str) -> String {
    match folder(tenant).await {
        Ok(dir) => names_only(&dir, text),
        Err(_) => text.to_owned(),
    }
}

fn names_only(dir: &Path, text: &str) -> String {
    let mut out = text.to_owned();
    // The real path first: on Windows it is the other one after `\\?\`.
    for form in [dir.canonicalize().ok(), Some(dir.to_path_buf())] {
        let Some(form) = form else { continue };
        let form = form.display().to_string();
        // A folder may be set with a separator at its end.
        let form = form.trim_end_matches([MAIN_SEPARATOR, '/']);
        if form.is_empty() {
            continue;
        }
        for end in [MAIN_SEPARATOR, '/'] {
            out = out.replace(&format!("{form}{end}"), "");
        }
    }
    out
}

async fn list_in(dir: &Path, tenant: &str) -> Vec<BackupFile> {
    let (dir, tenant) = (dir.to_path_buf(), tenant.to_owned());
    // Directory reads block, so they run beside the async workers.
    laravel::task::spawn_blocking(move || read(&dir, &tenant))
        .await
        .unwrap_or_default()
}

fn read(dir: &Path, tenant: &str) -> Vec<BackupFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<BackupFile> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let taken_at = time_of(&name, tenant)?;
            // Not following links: a backup is a plain file.
            let facts = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            Some(BackupFile {
                manifest: dir.join(format!("{name}.manifest")).is_file(),
                scope: BackupScope::of_file(&name),
                in_place: name.ends_with(".sql"),
                name,
                taken_at,
                bytes: facts.len(),
                modified: facts
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |since| since.as_nanos()),
            })
        })
        .collect();
    join_sets(dir, &mut files);
    files.sort_by(|a, b| {
        b.taken_at
            .cmp(&a.taken_at)
            .then_with(|| a.name.cmp(&b.name))
    });
    files
}

/// Makes one line of a backup of both. One without both its parts cannot be restored, so it is left
/// out and what there is of it stays by itself.
fn join_sets(dir: &Path, files: &mut Vec<BackupFile>) {
    let (sets, mut single): (Vec<_>, Vec<_>) = std::mem::take(files)
        .into_iter()
        .partition(|file| file.scope == BackupScope::Both);
    for mut set in sets {
        let Some(parts) = parts_of(&dir.join(&set.name)) else {
            continue;
        };
        single.retain(|part| {
            if !parts.contains(&part.name) {
                return true;
            }
            set.bytes += part.bytes;
            set.in_place |= part.in_place;
            set.modified = set.modified.max(part.modified);
            set.manifest |= part.scope == BackupScope::Files && part.manifest;
            false
        });
        files.push(set);
    }
    files.append(&mut single);
}

/// The time of `<tenant>-<digits>.<extension>`; `None` for any other name, so `acme` never lists
/// a file of `acme-2`.
fn time_of(name: &str, tenant: &str) -> Option<i64> {
    let rest = name.strip_prefix(tenant)?.strip_prefix('-')?;
    let (digits, extension) = rest.split_once('.')?;
    if !["sql", "sqlite", "dump", "files.tar", "both"].contains(&extension)
        || digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{names_only, time_of};

    #[test]
    fn a_message_names_the_file_and_not_its_folder() {
        let dir = std::env::temp_dir();
        let file = dir.join("acme-1.sql");
        let real = dir.canonicalize().expect("it exists").join("acme-2.sql");
        let text = format!("from {} to {}", file.display(), real.display());
        assert_eq!(names_only(&dir, &text), "from acme-1.sql to acme-2.sql");
        let text = format!("from {}", dir.join("backups").join("acme-1.sql").display());
        for ended in ["backups", "backups/"] {
            assert_eq!(names_only(&dir.join(ended), &text), "from acme-1.sql");
        }
    }

    #[test]
    fn only_the_tenants_own_backup_files_count() {
        assert_eq!(time_of("acme-1700000000.sql", "acme"), Some(1_700_000_000));
        assert_eq!(
            time_of("acme-2-1700000000.sqlite", "acme-2"),
            Some(1_700_000_000)
        );
        assert_eq!(time_of("acme-5.files.tar", "acme"), Some(5));
        assert_eq!(time_of("acme-5.both", "acme"), Some(5));
        for other in [
            "acme-2-1700000000.sql",
            "acmex-1.sql",
            "acme-1.sql.manifest",
            "acme-1.sql.partial",
            "acme-.sql",
            "acme-1.txt",
            "acme-1.tar",
            "acme-1.files.tar.manifest",
            "acme-2-1.files.tar",
            "acme.sql",
        ] {
            assert_eq!(time_of(other, "acme"), None, "{other}");
        }
    }
}
