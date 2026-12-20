use laravel_rust_tenancy_pro::scope::CentralScope;

fn main() {
    // Tenant request code cannot obtain the central scope.
    let _ = CentralScope::new();
}
