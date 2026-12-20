use laravel_rust_tenancy_pro::TenantId;
use laravel_rust_tenancy_pro::scope::TenantScope;

fn main() {
    let id = TenantId::new("acme").unwrap();
    // A scope cannot be built from a bare id by naming its field.
    let _ = TenantScope { id };
}
