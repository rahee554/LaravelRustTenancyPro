use af_multitenancy::scope::CentralScope;

fn main() {
    // Tenant request code cannot obtain the central scope.
    let _ = CentralScope::new();
}
