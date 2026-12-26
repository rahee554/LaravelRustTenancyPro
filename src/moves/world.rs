//! [`World`] on the real central tables and database servers.

use super::error::{MoveError, MoveResult};
use super::journal::{self, DEAD_AFTER, Move};
use super::names::random;
use super::state::{Kept, MoveState};
use super::steps::World;
use super::work::{Ask, Work};
use super::{MoveProgress, files, journal_steps, source, switch, wired};
use crate::maintenance::{MaintenanceStore as _, SqlMaintenanceStore};
use crate::optional::optional;
use crate::pool::ConnectionEngine;
use crate::queue::TenantLoader;

impl World for Work<'_> {
    async fn latest(&self) -> MoveResult<Option<Move>> {
        journal::latest(&self.central, &self.tenant).await
    }

    async fn reload(&self, m: &Move) -> MoveResult<Move> {
        journal::by_id(&self.central, &m.id).await
    }

    async fn check(&self) -> MoveResult {
        let looked = self.look().await?;
        if let Ok(mut plan) = self.plan.lock() {
            *plan = Some(looked);
        }
        Ok(())
    }

    async fn open(&self) -> MoveResult<Move> {
        let missing = || MoveError::failed("the checks have not run");
        let plan = {
            let plan = self.plan.lock().map_err(|_| missing())?;
            plan.as_ref().ok_or_else(missing)?.plan.clone()
        };
        let (from_tenant, domain) = match &self.ask {
            Ask::Copy { from, domain, .. } => {
                (Some(from.as_str().to_owned()), Some(domain.clone()))
            }
            _ => (None, None),
        };
        let m = Move {
            id: random(32)?,
            tenant: self.tenant.as_str().to_owned(),
            from_tenant,
            domain,
            run: self.run.clone(),
            proof: plan.proof,
            old: plan.old,
            new: plan.new,
            notes: (!plan.notes.is_empty()).then(|| plan.notes.join("\n")),
            started_at: journal::now(),
            ..Move::default()
        };
        switch::open(&self.central, &m).await?;
        Ok(m)
    }

    async fn take(&self, m: Move) -> MoveResult<Move> {
        let dead_after = self.options.dead_after.unwrap_or(DEAD_AFTER);
        journal_steps::take(&self.central, m, &self.run, dead_after).await
    }

    async fn step(&self, m: &mut Move, to: MoveState) -> MoveResult {
        journal_steps::step(&self.central, m, to).await?;
        Ok(())
    }

    async fn quiet(&self, m: &Move) -> MoveResult {
        if m.is_copy() {
            return Ok(());
        }
        self.beat(m).await?;
        self.say("maintenance on");
        let store = SqlMaintenanceStore::new(self.central.as_str());
        let (scope, state) = Self::own_entry(m)?;
        let cache = wired::maintenance(&self.central).await?;
        wired::drain_is_enough(&cache, self.options.drain)?;
        // An operator's own entry stays, and stays when the move is over.
        if store.load().await?.get(&scope).is_none() {
            store.put(&scope, &state).await?;
        }
        wired::sees(&cache, &scope).await?;
        self.drain(m).await
    }

    async fn resume(&self, m: &Move) -> MoveResult {
        if m.is_copy() {
            return Ok(());
        }
        let store = SqlMaintenanceStore::new(self.central.as_str());
        let (scope, state) = Self::own_entry(m)?;
        if store.load().await?.get(&scope) == Some(&state) {
            store.remove(&scope).await?;
            self.say("maintenance off");
        }
        Ok(())
    }

    async fn create(&self, m: &Move) -> MoveResult {
        self.stopped()?;
        self.say("creating the new database");
        let new = Self::new_database(m)?;
        let engine = m.new.engine_or(ConnectionEngine::MySql)?;
        let server = self.places.target(engine)?;
        self.alive(m, async { Ok(server.create(&new).await?) })
            .await
    }

    async fn fill(&self, m: &mut Move) -> MoveResult {
        let missing = || MoveError::failed("the checks have not run");
        let looked = self
            .plan
            .lock()
            .map_err(|_| missing())?
            .take()
            .ok_or_else(missing)?;
        let owner = m.clone();
        self.alive(&owner, self.fill_new(m, &looked)).await
    }

    async fn switch(&self, m: &mut Move) -> MoveResult {
        self.beat(m).await?;
        self.stopped()?;
        if !m.is_copy() {
            self.still_held().await?;
        }
        self.say("switching the tenant's record to the new database");
        switch::switch(&self.central, m).await?;
        Ok(())
    }

    async fn switch_back(&self, m: &mut Move) -> MoveResult {
        self.say("switching the tenant's record to the old database");
        // Opened first: a record must never name a database that is gone.
        let tenant = Self::tenant_of(&m.tenant)?;
        let (_, config) = self.places.as_tenant(&tenant, &m.old)?;
        source::answers(config, &tenant).await?;
        switch::switch_back(&self.central, m).await
    }

    async fn release(&self) {
        if let Some(session) = self.held.lock().await.take() {
            session.close().await;
        }
    }

    async fn probe(&self, m: &Move) -> MoveResult {
        if m.is_copy() && m.evidence.is_some() {
            let copying = self.copied_files(m).await?.ok_or_else(|| {
                MoveError::failed("no TenantFolders is registered, so the files stay aside")
            })?;
            self.say("giving the copied files to the new tenant");
            files::beside(move || copying.put_in_place()).await?;
        }
        self.say("opening the tenant the way a request does");
        let tenant = Self::tenant_of(&m.tenant)?;
        let unusable = |e: laravel::Error| MoveError::failed(e.to_string());
        if let Some(loader) = optional::<dyn TenantLoader>().await.map_err(unusable)? {
            let loaded = loader.load(&tenant).await?;
            let loaded = loaded.ok_or_else(|| MoveError::failed("the tenant is not found"))?;
            if Some(loaded.database.name.as_str()) != Self::expected(m).database.as_deref() {
                return Err(MoveError::failed(
                    "the application still reads the tenant's old record",
                ));
            }
            let (_, config) = self.places.as_loaded(&loaded)?;
            return source::answers(config, &tenant).await;
        }
        let (_, config) = self.places.as_tenant(&tenant, Self::expected(m))?;
        source::answers(config, &tenant).await
    }

    async fn drop_new(&self, m: &Move) -> MoveResult {
        // The last line of defence: whatever the journal says, a database that a record names
        // is not dropped.
        source::not_in_use(&self.central, &m.new).await?;
        if let Some(copying) = self.copied_files(m).await? {
            files::beside(move || copying.discard()).await?;
        }
        self.say("removing the unfinished new database");
        let new = Self::new_database(m)?;
        let (_, server) = self.places.server(&m.new)?;
        Ok(server.drop_new(&new).await?)
    }

    async fn back_up_kept(&self, m: &Move) -> MoveResult {
        let place = m
            .kept_place()
            .ok_or_else(|| MoveError::refused("no database is kept"))?;
        source::not_in_use(&self.central, place).await?;
        let tenant = Self::tenant_of(&m.tenant)?;
        if m.kept == Kept::Old && !self.options.discard_changed {
            self.say("checking that nothing was written to the old database since the move");
            self.compare_kept(&tenant, m).await?;
        }
        self.say("backing the kept database up");
        let database = self.places.open(place)?;
        let report = super::keep::back_up(&tenant, database, self.stop.clone()).await?;
        (self.tell)(MoveProgress::BackedUp(report.file));
        Ok(())
    }

    async fn drop_kept(&self, m: &Move) -> MoveResult {
        let place = m
            .kept_place()
            .ok_or_else(|| MoveError::refused("no database is kept"))?;
        source::not_in_use(&self.central, place).await?;
        self.beat(m).await?;
        self.say("removing the kept database");
        let tenant = Self::tenant_of(&m.tenant)?;
        let (_, server) = self.places.server(place)?;
        Ok(server.drop_kept(&tenant, place).await?)
    }

    async fn let_go(&self, m: &Move) {
        journal_steps::let_go(&self.central, m).await;
    }
}
