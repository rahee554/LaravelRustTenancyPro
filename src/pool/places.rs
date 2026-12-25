//! The newest place (engine, server and database) this process has read for each tenant.
//!
//! A tenant can be moved while a record from before the move is still cached for one of its hosts.
//! [`Places::admit`] refuses such a record whether a pool is open or not, so it can never open the
//! old database again. The memory outlives the pool: it is not touched when a pool is evicted.

use std::collections::HashMap;

use super::connection::ConnectionEngine;
use super::read_time::ReadTime;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId};

/// The most tenants remembered. Ten times the default of `TENANCY_PRO_CACHE_MAX_ENTRIES`, so a
/// record is normally out of the registry cache long before its tenant is forgotten here.
const MOST: usize = 100_000;

/// Everything in the settings but the login. No password, and never printed.
struct Place {
    engine: Option<ConnectionEngine>,
    host: String,
    name: DatabaseName,
}

impl Place {
    fn of(database: &TenantDatabase) -> Self {
        Self {
            engine: database.engine,
            host: database.host.clone(),
            name: database.name.clone(),
        }
    }

    fn is_of(&self, database: &TenantDatabase) -> bool {
        self.engine == database.engine && self.host == database.host && self.name == database.name
    }
}

struct Seen {
    place: Place,
    /// Of all reads that saw this place, the one that ended last.
    read: ReadTime,
}

pub(super) struct Places {
    newest: HashMap<TenantId, Seen>,
    /// Of the reads of all forgotten tenants, the one that ended last.
    forgotten: Option<ReadTime>,
    most: usize,
}

impl Default for Places {
    fn default() -> Self {
        Self::with_room(MOST)
    }
}

impl Places {
    fn with_room(most: usize) -> Self {
        Self {
            newest: HashMap::new(),
            forgotten: None,
            most,
        }
    }

    /// Whether a record read at `read` may be used, and if so remembers its place. A record of
    /// another place than the remembered one is admitted only when its read began after every read
    /// that saw the remembered one had ended. Reads that overlap have no order, so the place stays
    /// as it is: the caller reads the record again.
    pub(super) fn admit(&mut self, tenant: &Tenant, read: ReadTime) -> bool {
        if self.is_outdated(tenant, read) {
            return false;
        }
        match self.newest.get_mut(&tenant.id) {
            Some(seen) if seen.place.is_of(&tenant.database) => {
                seen.read = seen.read.ended_last(read);
            }
            Some(seen) => {
                *seen = Seen {
                    place: Place::of(&tenant.database),
                    read,
                };
            }
            None => {
                self.make_room();
                let place = Place::of(&tenant.database);
                self.newest.insert(tenant.id.clone(), Seen { place, read });
            }
        }
        true
    }

    /// Whether [`admit`](Self::admit) refuses this record. For a tenant that was forgotten to make
    /// room every place could be the old one, so its record must be younger than that memory.
    pub(super) fn is_outdated(&self, tenant: &Tenant, read: ReadTime) -> bool {
        match self.newest.get(&tenant.id) {
            Some(seen) => !seen.place.is_of(&tenant.database) && !seen.read.is_before(read),
            None => self
                .forgotten
                .is_some_and(|forgotten| !forgotten.is_before(read)),
        }
    }

    /// When full, forgets the half whose last read ended first, and remembers when that was.
    fn make_room(&mut self) {
        if self.newest.len() < self.most {
            return;
        }
        let mut reads: Vec<ReadTime> = self.newest.values().map(|seen| seen.read).collect();
        let middle = reads.len() / 2;
        let (_, last, _) = reads.select_nth_unstable_by_key(middle, |read| read.end());
        let last = *last;
        self.newest.retain(|_, seen| seen.read.end() > last.end());
        self.forgotten = Some(
            self.forgotten
                .map_or(last, |before| before.ended_last(last)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{RecordingSink, id, tenant};
    use super::super::*;
    use super::*;

    fn moved(name: &str) -> Tenant {
        let mut tenant = tenant(name);
        tenant.database.host = "db2.internal".into();
        tenant
    }

    type Change = fn(&mut Tenant);

    /// Every way to have another place, and the login, which is none.
    #[test]
    fn the_place_is_the_engine_the_server_and_the_database() {
        let old = ReadTime::between(1, 1);
        let changes: [(Change, bool); 5] = [
            (|t| t.database.host = "db2.internal".into(), false),
            (
                |t| t.database.name = DatabaseName::new("other").unwrap(),
                false,
            ),
            (|t| t.database.engine = Some(ConnectionEngine::MySql), false),
            (|t| t.database.username = "other".into(), true),
            (|t| t.database.password = crate::Secret::new("other"), true),
        ];
        for (at, (change, admitted)) in changes.into_iter().enumerate() {
            let mut places = Places::default();
            assert!(places.admit(&tenant("a"), ReadTime::between(2, 2)));
            let mut other = tenant("a");
            change(&mut other);
            assert_eq!(places.admit(&other, old), admitted, "change {at}");
            assert!(places.admit(&other, ReadTime::between(3, 3)), "change {at}");
        }
    }

    /// Every order of two reads that saw the new place and one that saw another: it is admitted only
    /// when it began after both had ended.
    #[test]
    fn another_place_is_admitted_only_after_every_read_that_saw_this_one() {
        let times = || (1..7).flat_map(|begun| (begun..7).map(move |done| (begun, done)));
        let mut admitted = 0;
        for (first, second) in times().flat_map(|a| times().map(move |b| (a, b))) {
            for (begun, done) in times() {
                let mut places = Places::default();
                for (begun, done) in [first, second] {
                    assert!(places.admit(&moved("a"), ReadTime::between(begun, done)));
                }
                let got = places.admit(&tenant("a"), ReadTime::between(begun, done));
                let later = begun > first.1.max(second.1);
                assert_eq!(got, later, "{first:?} {second:?} {begun}..{done}");
                admitted += u32::from(got);
            }
        }
        assert!(admitted > 0);
    }

    /// The memory never grows past its room, and what it forgot still keeps old records out.
    #[test]
    fn a_full_memory_forgets_the_oldest_half_and_fails_closed() {
        let mut places = Places::with_room(4);
        for at in 1..=100 {
            assert!(places.admit(&moved(&format!("t{at}")), ReadTime::between(at, at)));
            assert!(places.newest.len() <= 4, "{at}");
            for old in 1..at {
                let old_place = tenant(&format!("t{old}"));
                // A cached record from before the move, for a tenant remembered or forgotten.
                let stale = ReadTime::between(old, old);
                assert!(places.is_outdated(&old_place, stale), "{at} {old}");
                // One that is read now is always admitted.
                let fresh = ReadTime::between(at + 1, at + 1);
                assert!(!places.is_outdated(&old_place, fresh), "{at} {old}");
            }
        }
        assert!(places.newest.len() >= 2 && places.forgotten.is_some());
    }

    /// The pool of the new place is idle, in use, evicted by hand or pushed out by other tenants: an
    /// older record of the old place is refused and changes nothing, and a later one is served.
    #[test]
    fn an_older_record_never_opens_the_old_place_again() {
        for then in ["idle", "in use", "evicted", "pushed out"] {
            let budget = PoolBudget::new(PoolLimits::new(1, 1, 1).unwrap());
            let sink = RecordingSink::default();
            let old = ReadTime::now();
            let lease = budget.acquire(&moved("a"), &sink).unwrap();
            let lease = (then == "in use").then_some(lease);
            match then {
                "evicted" => assert!(budget.evict(&id("a"), &sink)),
                "pushed out" => drop(budget.acquire(&tenant("b"), &sink).unwrap()),
                _ => {}
            }
            let before = sink.events.lock().unwrap().clone();
            let stats = budget.stats();
            let got = budget.acquire_read(&tenant("a"), old, &sink);
            assert_eq!(got.unwrap_err(), PoolError::SettingsChanged, "{then}");
            assert_eq!(*sink.events.lock().unwrap(), before, "{then}");
            assert_eq!(budget.stats(), stats, "{then}");
            drop(lease);
            assert!(budget.acquire(&tenant("a"), &sink).is_ok(), "{then}");
        }
    }

    /// The new record comes while the old pool is in use: it has to wait, and from then on the old
    /// record gets no more leases, so the old pool runs empty and the new one opens.
    #[test]
    fn a_pool_of_the_old_place_takes_no_new_work_once_the_move_is_known() {
        let budget = PoolBudget::new(PoolLimits::new(1, 1, 1).unwrap());
        let sink = RecordingSink::default();
        let old = ReadTime::now();
        let running = budget.acquire_read(&tenant("a"), old, &sink).unwrap();
        let new = ReadTime::now();
        for record in [(moved("a"), new), (tenant("a"), old), (moved("a"), new)] {
            let got = budget.acquire_read(&record.0, record.1, &sink);
            assert_eq!(got.unwrap_err(), PoolError::SettingsChanged);
            assert_eq!(budget.leases(&id("a")), 1);
        }
        drop(running);
        let got = budget.acquire_read(&tenant("a"), old, &sink);
        assert_eq!(got.unwrap_err(), PoolError::SettingsChanged);
        drop(budget.acquire_read(&moved("a"), new, &sink).unwrap());
        assert_eq!(
            *sink.events.lock().unwrap(),
            ["+tenant:a", "-tenant:a", "+tenant:a"]
        );
    }
}
