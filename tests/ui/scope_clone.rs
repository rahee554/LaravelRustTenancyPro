use af_multitenancy::scope::TenantScope;

fn must_be_clone<T: Clone>() {}

fn main() {
    // A scope cannot be copied out of the context it came from.
    must_be_clone::<TenantScope>();
}
