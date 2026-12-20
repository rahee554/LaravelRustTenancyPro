use laravel_rust_tenancy_pro::TenantId;
use laravel_rust_tenancy_pro::scope::TenantScope;

fn main() {
    let scope: &TenantScope = todo!();
    // The field is private: read it through `tenant_id()` only.
    let _: &TenantId = &scope.id;
}
