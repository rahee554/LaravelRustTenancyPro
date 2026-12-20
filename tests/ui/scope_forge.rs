use af_multitenancy::TenantId;
use af_multitenancy::scope::TenantScope;

fn main() {
    let id = TenantId::new("acme").unwrap();
    // A scope cannot be built from a bare id by naming its field.
    let _ = TenantScope { id };
}
