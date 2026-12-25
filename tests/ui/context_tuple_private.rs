// ISO-TEST-001 audit: `TenantContext`'s field is private, so the tuple-struct literal is refused
// as well as `TenantContext::new`. Only the resolution path builds a context.
use std::sync::Arc;

use laravel_rust_tenancy_pro::{
    DatabaseName, Secret, Tenant, TenantContext, TenantDatabase, TenantId, TenantStatus,
};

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
    let _ = TenantContext(Arc::new(tenant));
}
