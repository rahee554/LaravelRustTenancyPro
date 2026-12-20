use laravel_rust_tenancy_pro::mail::{Outgoing, TenantMailers};
use laravel_rust_tenancy_pro::scope::CentralScope;

// A central scope cannot be passed where a tenant scope is required.
fn send(mailers: &TenantMailers, central: &CentralScope) {
    let message = Outgoing {
        to: vec![],
        subject: String::new(),
        text: String::new(),
    };
    let _ = mailers.resolve(central, message);
}

fn main() {}
