use af_multitenancy::TenantId;
use af_multitenancy::scope::TenantScope;

fn main() {
    let scope: &TenantScope = todo!();
    // The field is private: read it through `tenant_id()` only.
    let _: &TenantId = &scope.id;
}
