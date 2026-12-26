//! The stored files of a copied tenant: `<tenants>/<id>/files` of the original, for the new one.
//!
//! They are gathered beside the new tenant's `files` folder under a name that only this copy uses,
//! and take their place by one rename after the new tenant's record exists. So a copy that is
//! undone removes that folder and nothing else, and one that is finished twice changes nothing.
//!
//! Each file is read back and compared by its SHA-256. A file that changed meanwhile is copied
//! again. The files are not of the same moment as the rows, which were read earlier.
//!
//! The files part of a tenant's backup (`ops::tenant_backup::scoped`) gathers the same folder into
//! an archive; its rules for names and links are the ones to share when both are in one tree.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

mod mirror;
use mirror::{WRITING, at, failed, folder, list, mirror, size};

use super::error::{MoveError, MoveResult};
use crate::ops::backup::StopFlag;
use crate::tenant::{DatabaseName, TenantId};
use crate::tenant_folder::{FILES, TenantFolders};

/// How many files there are, and their bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Size {
    pub(super) files: u64,
    pub(super) bytes: u64,
}

impl Size {
    pub(super) fn to_text(self) -> MoveResult<String> {
        serde_json::to_string(&self).map_err(|_| unreadable())
    }

    #[cfg(test)]
    pub(super) fn from_text(text: &str) -> MoveResult<Self> {
        serde_json::from_str(text).map_err(|_| unreadable())
    }
}

fn unreadable() -> MoveError {
    MoveError::failed("the journal's record of the copied files cannot be used")
}

/// Runs `work`, which blocks, beside the async workers.
pub(super) async fn beside<T: Send + 'static>(
    work: impl FnOnce() -> MoveResult<T> + Send + 'static,
) -> MoveResult<T> {
    laravel::task::spawn_blocking(work)
        .await
        .map_err(|_| MoveError::failed("the work on the stored files ended early"))?
}

/// The folders of one copy.
#[derive(Debug, Clone)]
pub(super) struct Copying {
    from: PathBuf,
    new: PathBuf,
    staged: PathBuf,
}

impl Copying {
    /// `database` is the new one's name: it ends in random text, so the folder is this copy's own.
    pub(super) fn of(
        folders: &TenantFolders,
        from: &TenantId,
        new: &TenantId,
        database: &DatabaseName,
    ) -> Self {
        let mut staged = String::from("copying-");
        staged.push_str(database.as_str());
        Self {
            from: folders.files(from),
            new: folders.files(new),
            staged: folders.folder(new).join(staged),
        }
    }

    fn parents(&self) -> MoveResult {
        for path in [&self.from, &self.new] {
            if let Some(parent) = path.parent() {
                folder(parent)?;
            }
        }
        Ok(())
    }

    /// What there is to copy. Refuses what cannot be copied, and a new tenant that has files.
    pub(super) fn look(&self, stop: &StopFlag) -> MoveResult<Size> {
        self.parents()?;
        if at(&self.new)?.is_some() {
            return Err(MoveError::refused(format!(
                "there is a folder `{FILES}` for the new tenant's id already; it may belong to an \
                 earlier tenant, so move it away first"
            )));
        }
        list(&self.from, stop).map(|found| size(&found))
    }

    /// Copies everything beside the new tenant's folder of files.
    pub(super) fn stage(&self, stop: &StopFlag) -> MoveResult<Size> {
        self.parents()?;
        if let Some(parent) = self.staged.parent() {
            fs::create_dir_all(parent).map_err(failed(WRITING))?;
        }
        fs::create_dir(&self.staged).map_err(failed(WRITING))?;
        mirror(&self.from, &self.staged, stop)
    }

    /// Gives the copied files to the new tenant. Done once, it does nothing again.
    pub(super) fn put_in_place(&self) -> MoveResult {
        self.parents()?;
        match (folder(&self.staged)?, at(&self.new)?.is_some()) {
            (false, true) => Ok(()),
            (true, false) => fs::rename(&self.staged, &self.new)
                .map_err(failed("giving the copied files to the new tenant")),
            (true, true) => Err(MoveError::refused(format!(
                "something made a folder `{FILES}` for the new tenant while its files were \
                 copied; move that folder away"
            ))),
            (false, false) => Err(MoveError::failed("the copied files are gone")),
        }
    }

    /// Removes what [`stage`](Self::stage) made, and nothing else.
    pub(super) fn discard(&self) -> MoveResult {
        self.parents()?;
        if !folder(&self.staged)? {
            return Ok(());
        }
        fs::remove_dir_all(&self.staged).map_err(failed("removing the copied files"))
    }
}

#[cfg(test)]
mod tests;
