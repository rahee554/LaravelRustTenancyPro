use laravel_rust_tenancy_pro::TenantId;
use laravel_rust_tenancy_pro::mail::{Outgoing, TenantMailers};

fn main() {
    let mailers = TenantMailers::new();
    let id = TenantId::new("acme").unwrap();
    let message = Outgoing {
        to: vec![],
        subject: String::new(),
        text: String::new(),
    };
    // A bare id, even a valid one, is not a scope.
    let _ = mailers.resolve(&id, message);
}
