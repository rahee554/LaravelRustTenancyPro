use laravel_rust_tenancy_pro::mail::{Outgoing, TenantMailers};

fn main() {
    let mailers = TenantMailers::new();
    let message = Outgoing {
        to: vec![],
        subject: String::new(),
        text: String::new(),
    };
    // No scope argument: a tenant-owned call cannot run unscoped.
    let _ = mailers.resolve(message);
}
