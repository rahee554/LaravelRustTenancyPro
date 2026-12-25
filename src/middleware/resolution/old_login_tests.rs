//! `tenant:db-users` changed a tenant's login while a record from before the change is still
//! cached for one of its hosts. That record must be served, and must not bring the old login back
//! for the requests that already use the new one.

use std::collections::HashMap;
use std::sync::Mutex;

use super::cache_tests::{HOST, active_acme, registry_for, resolve, tenant};
use super::*;
use crate::middleware::{TenantContext, route};
use crate::pool::{ConnectionSink, PoolBudget, PoolLease, PoolLimits};
use crate::queue::{JobPolicy, TenantStamp, restore_tenant};
use crate::secret::Secret;
use crate::tenant::{Tenant, TenantStatus};

const OTHER_HOST: &str = "www.acme.example.test";
const THIRD_HOST: &str = "shop.acme.example.test";

/// The login each open connection has; a second registration replaces the first, as in the
/// framework.
#[derive(Default)]
struct Logins(Mutex<HashMap<String, String>>);

impl ConnectionSink for Logins {
    fn register(&self, name: &str, tenant: &Tenant, _max: u32) {
        let login = tenant.database.username.clone();
        self.0.lock().unwrap().insert(name.to_owned(), login);
    }
    fn unregister(&self, name: &str) {
        self.0.lock().unwrap().remove(name).expect("was open");
    }
}

impl Logins {
    fn of(&self, lease: &PoolLease) -> String {
        self.0.lock().unwrap()[lease.connection_name()].clone()
    }
}

fn with_login(login: &str) -> Tenant {
    let mut record = tenant("acme", TenantStatus::Active);
    record.database.username = login.to_owned();
    record.database.password = Secret::new(format!("password-of-{login}"));
    record
}

fn login(context: &TenantContext) -> &str {
    &context.tenant().database.username
}

/// Every way to learn the new login first (another host, a job), with that work running or done
/// when the old record is used again.
#[laravel::test]
async fn an_older_record_is_served_and_never_brings_the_old_login_back() {
    for by_job in [false, true] {
        for running in [false, true] {
            let case = format!("by job: {by_job}, running: {running}");
            let registry = registry_for(&TenancyConfig::default());
            let (backend, loader) = &active_acme();
            backend.add(OTHER_HOST, "acme");
            backend.add(THIRD_HOST, "acme");
            loader.put(with_login("old"));
            let pools = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
            let sink = Logins::default();
            let host = async |host| resolve(&registry, backend, loader, host).await.unwrap();

            let cached = host(HOST).await;
            let lease = route(Some(&cached), &pools, &sink).unwrap();
            assert_eq!(sink.of(&lease), "old", "{case}");
            drop(lease);

            loader.put(with_login("new"));
            let fresh = if by_job {
                let stamp = TenantStamp::from_payload(Some("acme")).unwrap();
                restore_tenant(&stamp, JobPolicy::default(), |id| async move {
                    loader.load(&id).await
                })
                .await
                .unwrap()
            } else {
                host(OTHER_HOST).await
            };
            let work = route(Some(&fresh), &pools, &sink).unwrap();
            assert_eq!(sink.of(&work), "new", "{case}");
            let work = running.then_some(work);

            let cached = host(HOST).await;
            assert_eq!(login(&cached), "old", "{case}: still cached");
            let lease = route(Some(&cached), &pools, &sink).expect("served");
            assert_eq!(sink.of(&lease), "new", "{case}");
            assert_eq!(pools.stats().leases, 1 + u64::from(running), "{case}");

            // A record read later still brings the next login, while both run.
            loader.put(with_login("next"));
            let lease_of_next = route(Some(&host(THIRD_HOST).await), &pools, &sink).unwrap();
            assert_eq!(sink.of(&lease_of_next), "next", "{case}");
            drop((lease, lease_of_next, work));
        }
    }
}
