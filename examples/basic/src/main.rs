//! A standalone Laravel Rust app that uses laravel-rust-tenancy-pro with SQLite only.
//!
//! It boots with the tenancy provider, runs the central migrations, creates two tenants, runs the
//! tenant migrations on each tenant's own file, then serves one request per tenant domain.

mod app;
mod client;
mod migrations;
mod provisioning;
mod registry;
mod routes;

use std::process::ExitCode;
use std::time::Duration;

use laravel_rust_tenancy_pro::sqlite::SqliteDirectory;

const ADDRESS: &str = "127.0.0.1:9191";
const TENANTS: [(&str, &str, &str); 2] = [
    ("acme", "acme.example.test", "Acme Corporation"),
    ("globex", "globex.example.test", "Globex Industries"),
];

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let directory = app::tenants_dir()?;
    let application = app::configure(&directory).try_create()?;

    // Setup runs inside the application scope, which boots it first (the provider's boot checks).
    let dir = SqliteDirectory::new(&directory)?;
    application
        .scope(async || -> laravel::Result<()> {
            let central = registry::central()?;
            let ran = migrations::migrate(&central, migrations::CENTRAL).await?;
            println!("central: ran {} migration(s): {}", ran.len(), ran.join(", "));
            for (id, domain, company) in TENANTS {
                provisioning::create_tenant(&dir, id, domain, company).await?;
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;

    let server = tokio::spawn(application.serve(ADDRESS));
    let mut served = false;
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(ADDRESS).await.is_ok() {
            served = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !served {
        return Err("the server did not start".into());
    }

    let mut failed = false;
    for (id, domain, company) in TENANTS {
        let (status, body) = client::get(ADDRESS, domain, "/api/tenant").await?;
        println!("GET http://{domain}/api/tenant -> {status} {body}");
        failed |= !(status.contains("200") && body.contains(id) && body.contains(company));
    }
    let (status, body) = client::get(ADDRESS, "unknown.example.test", "/api/tenant").await?;
    println!("GET http://unknown.example.test/api/tenant -> {status} {body}");
    failed |= status.contains("200");

    server.abort();
    if failed { Err("a tenant request did not return that tenant's data".into()) } else { Ok(()) }
}

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(error) = std::fs::create_dir_all("storage") {
        eprintln!("cannot create storage: {error}");
        return ExitCode::FAILURE;
    }
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
