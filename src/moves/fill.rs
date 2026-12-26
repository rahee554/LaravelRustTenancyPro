//! What a move does with the tenant's data: the look before anything is made, and the clone with its
//! checks.

use super::error::{MoveError, MoveResult};
use super::evidence::Evidence;
use super::files::{self, Copying};
use super::journal::{self, Move};
use super::names::{copy_name, new_name, new_proof};
use super::server::NewDatabase;
use super::work::{Ask, Looked, Plan, Work};
use super::{MoveProgress, source, wired};
use crate::module_backend::run_locked;
use crate::tenant::TenantId;
use crate::transfer::run::{self as transfer, Choices};
use crate::transfer::session::{Hold, Session};
use crate::transfer::{Route, catalog, verify};

impl Work<'_> {
    /// What to leave out. A copy leaves out [`super::NOT_COPIED`], as far as those tables exist.
    async fn choices(&self, session: &mut Session) -> MoveResult<Choices> {
        let mut choices = self.options.choices();
        if matches!(self.ask, Ask::Copy { .. }) && !self.options.all_rows {
            let found = catalog::read(&mut session.tx, session.engine).await?;
            let more = super::NOT_COPIED
                .iter()
                .filter(|name| found.table(name).is_some());
            choices.skip.extend(more.map(|name| (*name).to_owned()));
            choices.skip.sort();
            choices.skip.dedup();
        }
        Ok(choices)
    }

    /// The checks before anything is made, and everything the move will use.
    pub(super) async fn look(&self) -> MoveResult<Looked> {
        let (from, to) = match &self.ask {
            Ask::Existing => return Err(MoveError::refused("there is no move to begin")),
            Ask::Convert { to } => (&self.tenant, Some(*to)),
            Ask::Copy { from, to, .. } => (from, *to),
        };
        self.say("checking the tenant and the new server");
        let cache = wired::maintenance(&self.central).await?;
        if matches!(self.ask, Ask::Convert { .. }) {
            wired::drain_is_enough(&cache, self.options.drain)?;
        }
        let old = journal::current_place(&self.central, from.as_str()).await?;
        let (engine, reader) = self.places.as_reader(from, &old)?;
        let to = to.unwrap_or(engine);
        if to == engine && matches!(self.ask, Ask::Convert { .. }) {
            return Err(MoveError::refused(format!(
                "the tenant is on `{to}` already"
            )));
        }
        let route = Route { from: engine, to };
        let server = self.places.target(to)?;
        wired::serves(to).await?;
        let base = match &self.ask {
            Ask::Copy { from, .. } => copy_name(old.name()?.as_str(), from, &self.tenant),
            _ => old.name()?.as_str().to_owned(),
        };
        let new = NewDatabase {
            tenant: self.tenant.clone(),
            name: new_name(server.prefix(), &base)?,
            proof: new_proof()?,
        };
        server.ready(&new).await?;
        source::belongs_to(reader.clone(), from).await?;
        let sets = source::sets(from).await?;
        let tell = |progress| (self.tell)(MoveProgress::Rows(progress));
        let mut session = Session::source(engine, reader, Hold::Snapshot, &[]).await?;
        let found = async {
            let ran = source::migrations_run(&mut session).await?;
            let set = sets.matching(&ran)?;
            let choices = self.choices(&mut session).await?;
            let watch = self.watch(&tell);
            let found = transfer::look(&mut session, route, &choices, watch).await?;
            Ok::<_, MoveError>((set, choices, found))
        }
        .await;
        session.close().await;
        let (set, choices, found) = found?;
        let mut notes = found.notes.clone();
        let mut files = None;
        if !choices.skip.is_empty() {
            notes.push(format!("without their rows: {}", choices.skip.join(", ")));
        }
        if matches!(self.ask, Ask::Copy { .. }) {
            files = self.look_at_files(from, &new, &mut notes).await?;
        }
        let plan = Plan {
            old,
            new: server.planned(&new)?,
            proof: new.proof,
            route,
            tables: found
                .digests
                .iter()
                .map(|(name, digest)| (name.clone(), digest.rows))
                .collect(),
            notes,
        };
        Ok(Looked {
            plan,
            found,
            set,
            choices,
            files,
        })
    }

    async fn look_at_files(
        &self,
        from: &TenantId,
        new: &NewDatabase,
        notes: &mut Vec<String>,
    ) -> MoveResult<Option<Copying>> {
        if !self.options.with_files {
            notes.push(
                "the stored files of the original are not copied (--with-files copies them)"
                    .to_owned(),
            );
            return Ok(None);
        }
        let copying = self.files_of(from, &new.tenant, &new.name).await?;
        let copying = copying.ok_or_else(|| {
            MoveError::refused(
                "it is not known where the stored files of tenants are; register the \
                 TenantFolders, or copy without the files",
            )
        })?;
        let (there, stop) = (copying.clone(), self.stop.clone());
        let size = files::beside(move || there.look(&stop)).await?;
        notes.push(format!(
            "{} stored files, {} bytes, from the tenant's folder on this server; files on S3 or \
             another disk are not copied",
            size.files, size.bytes
        ));
        Ok(Some(copying))
    }

    /// Lock, migrate, clone, mark, verify.
    pub(super) async fn fill_new(&self, m: &mut Move, looked: &Looked) -> MoveResult {
        let (route, found, choices) = (looked.plan.route, &looked.found, &looked.choices);
        let tenant = Self::tenant_of(m.source_tenant())?;
        let new = Self::new_database(m)?;
        let server = self.places.target(route.to)?;
        let filling = server.filling(&new)?;
        let tell = |progress| (self.tell)(MoveProgress::Rows(progress));
        let watch = self.watch(&tell);
        let hold = if m.is_copy() {
            Hold::Snapshot
        } else {
            Hold::Locked
        };
        self.say("creating the tables of the new database");
        run_locked(filling.clone(), &looked.set).await?;
        self.stopped()?;
        self.say("copying every row");
        let (engine, reader) = self.places.as_reader(&tenant, &m.old)?;
        let session = Session::source(engine, reader.clone(), hold, &found.tables).await?;
        let mut held = self.held.lock().await;
        let session = held.insert(session);
        let copied = transfer::copy(session, &filling, route, choices, found, watch).await?;
        self.say("marking the new database as the tenant's");
        source::mark(filling.clone(), &new.tenant).await?;
        self.say("making the tenant's login");
        m.new = server.login(&new).await?;
        self.say("verifying the new database: rows, contents, keys and next ids");
        verify::verify(session, &filling, &copied, &choices.skip, watch).await?;
        self.say("verifying it through the tenant's own login");
        let (engine, config) = self.places.as_tenant(&new.tenant, &m.new)?;
        source::probe_as_tenant(engine, config, &new.tenant, &copied.digests).await?;
        if !m.is_copy() {
            self.say("verifying that the old database has not changed");
            let mut again = Session::source(route.from, reader, Hold::Snapshot, &[]).await?;
            let sealed = verify::unchanged(&mut again, &copied, choices, watch).await;
            again.close().await;
            m.evidence = Some(Evidence::of(&sealed?, self.options, route.to).to_text()?);
        }
        if let Some(copying) = looked.files.clone() {
            self.say("copying and verifying the stored files");
            let stop = self.stop.clone();
            let size = files::beside(move || copying.stage(&stop)).await?;
            m.evidence = Some(size.to_text()?);
        }
        Ok(())
    }

    /// The source is still locked: its transaction answers.
    pub(super) async fn still_held(&self) -> MoveResult {
        let mut held = self.held.lock().await;
        let lost = || MoveError::failed("the lock on the old database was lost");
        let session = held.as_mut().ok_or_else(lost)?;
        let answer = session.tx.query("SELECT 1").scalar::<i64>().await;
        match answer {
            Ok(Some(1)) => Ok(()),
            _ => Err(lost()),
        }
    }
}

impl Work<'_> {
    /// Refuses when the old database is not what it was at the switch: a server or a script that
    /// went on using it has data there that the tenant does not see.
    pub(super) async fn compare_kept(&self, tenant: &TenantId, m: &Move) -> MoveResult {
        let Some(evidence) = m.evidence.as_deref() else {
            return Ok(());
        };
        let evidence = Evidence::from_text(evidence)?;
        let (from, config) = self.places.as_reader(tenant, &m.old)?;
        let route = Route {
            from,
            to: evidence.route_to()?,
        };
        let tell = |progress| (self.tell)(MoveProgress::Rows(progress));
        let mut session = Session::source(from, config, Hold::Snapshot, &[]).await?;
        let now = transfer::look(&mut session, route, &evidence.choices(), self.watch(&tell)).await;
        session.close().await;
        if verify::seal(&now?.digests) == evidence.seal {
            return Ok(());
        }
        Err(MoveError::refused(
            "the old database was written to after the move; look at what is in it first, then \
             remove it with --changed",
        ))
    }
}
