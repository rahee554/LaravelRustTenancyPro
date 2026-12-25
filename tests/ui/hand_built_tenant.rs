use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::{DatabaseName, Secret, Tenant, TenantDatabase, TenantId, TenantStatus};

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
    // A hand-built tenant cannot become a scope.
    let _ = TenantScope::for_tenant(&tenant);
}
