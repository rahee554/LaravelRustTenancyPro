use std::sync::Arc;

use laravel_rust_tenancy_pro::{DatabaseName, Secret, Tenant, TenantContext, TenantDatabase, TenantId, TenantStatus};

fn main() {
    let tenant = Tenant {
        id: TenantId::new("acme").unwrap(),
        status: TenantStatus::Active,
        database: TenantDatabase {
            host: "localhost".into(),
            name: DatabaseName::new("t").unwrap(),
            username: "u".into(),
            password: Secret::new("p"), engine: None,
        },
    };
    // Only the resolution path makes a context: `TenantContext::new` is crate-private.
    let _ = TenantContext::new(Arc::new(tenant));
}
