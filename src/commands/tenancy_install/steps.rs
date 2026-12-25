//! The lines `tenancy:install` prints: what to add to files that already exist. Every value is made
//! up.

use std::path::Path;

use super::Engine;

const DEPENDENCIES: &str = r#"
1. Cargo.toml, under [dependencies] (keep your own path and framework features):
     laravel-rust = { version = "0.5.0", features = ["{driver}"] }
     laravel-rust-tenancy-pro = { path = "<CRATE_PATH>", features = ["{feature}"] }"#;

/// A new application: `src/app.rs` holds `configure()`, `src/lib.rs` the modules.
const APP_RS: &str = r#"
2. src/lib.rs, add:
     pub mod tenancy;

3. src/app.rs, in configure(). Remove the line that adds TenancyServiceProvider::new(), then add:
     let wiring = crate::tenancy::Wiring::from_env(&laravel::config::Env::from_process())
         .expect("tenancy configuration");
     let (http, services, routes) = (wiring.clone(), wiring.clone(), wiring);
   and on the builder:
     .with_providers(move |providers| { providers.add(http.provider()); })
     .with_services(move |app| services.register(app))
   and inside with_routing:
     routing.web(routes.web_routes());
     routing.routes(routes.central_routes());"#;

/// An application that builds everything in `src/main.rs`.
const MAIN_RS: &str = r#"
2. src/main.rs, add:
     mod tenancy;

3. src/main.rs, before the builder. Remove the line that adds TenancyServiceProvider::new():
     let env = laravel::config::Env::from_process();
     let wiring = tenancy::Wiring::from_env(&env).expect("tenancy configuration");
     let (http, services, routes) = (wiring.clone(), wiring.clone(), wiring);
   and on the builder:
     .with_providers(move |providers| { providers.add(http.provider()); })
     .with_services(move |app| services.register(app))
     .with_routing(move |routing, _config| {
         routing.web(routes.web_routes());
         routing.routes(routes.central_routes());
     })"#;

/// Only for PostgreSQL: the administrator's connection has typed options, which `.env` cannot give.
const POSTGRES_CONFIG: &str = r#"
   PostgreSQL only: take one more clone of `wiring`, named `connections`, and add on the builder:
     .with_config(move |config, _env| connections.configure(config))"#;

const BUILD_AND_ENV: &str = r#"
4. build.rs, in main(), so that a new tenant migration is compiled in:
     println!("cargo::rerun-if-changed=src/tenant_migrations");

5. src/testing.rs, if you have one, in with_envs:
     ("SESSION_DRIVER", "database"),

6. .env (tenancy:install does not read or write it). Every value here is made up:
{env}

7. Then run:
{run}"#;

const MYSQL_ENV: &str = "     DB_CONNECTION=mysql
     DATABASE_URL={url}://central_user:made-up-password@127.0.0.1:3306/central
     SESSION_DRIVER=database
     CENTRAL_DB_NAME=central
     CENTRAL_DOMAIN=central.example.test
     TENANT_DB_HOST=127.0.0.1:3306
     TENANT_DB_USERNAME=tenant_server_user
     TENANT_DB_PASSWORD=made-up-password";

/// No server and no password: each tenant is a file under `storage/tenants`.
const SQLITE_ENV: &str = "     DB_CONNECTION=sqlite
     DATABASE_URL=sqlite://storage/central.sqlite?mode=rwc
     SESSION_DRIVER=database
     CENTRAL_DOMAIN=central.example.test";

const POSTGRES_ENV: &str = "     DB_CONNECTION=postgres
     DATABASE_URL=postgres://central_user:made-up-password@127.0.0.1:5432/central
     SESSION_DRIVER=database
     CENTRAL_DB_NAME=central
     CENTRAL_DOMAIN=central.example.test
     TENANT_DB_HOST=127.0.0.1:5432
     TENANT_DB_USERNAME=tenant_admin_role
     TENANT_DB_PASSWORD=made-up-password
     TENANT_DB_SSL_MODE=require
     TENANCY_PRO_DATABASE_IDENTITY=true
   The role needs CREATEDB and CREATEROLE (PostgreSQL 14 and older: superuser). Without TLS on the
   server set TENANT_DB_SSL_MODE=disable.
   The last line lets a tenant use only a database that is marked as its own; tenant:create marks
   the ones it makes. If you have tenants already, leave it out, run `tenant:mark --all`, then
   `tenant:mark --all --apply`, and add it afterwards.";

const RUN: &str = "     cargo run -- migrate --database={connection}
     cargo run -- tenant:doctor
     cargo run -- tenant:create acme --domain=acme.example.test";

/// `tenant:create` refuses while a database of the server is open to every role.
const POSTGRES_RUN: &str = "     cargo run -- migrate --database=postgres
     In the central database's server, once, or a tenant could connect to it:
       REVOKE CONNECT, TEMPORARY ON DATABASE central FROM PUBLIC;
     cargo run -- tenant:doctor
     cargo run -- tenant:create acme --domain=acme.example.test";

/// The Admin Console is off until all of this is there.
const CONSOLE: &str = r#"
8. Optional: the Admin Console, pages for signed-in operators at /tenancy-pro on the central domain.
   Cargo.toml: add "admin-console" to the features of laravel-rust-tenancy-pro.
   In with_providers, after the line that adds http.provider():
     providers.add(
         laravel_rust_tenancy_pro::admin_console::TenancyAdminProvider::new().with_central_domains(
             laravel_rust_tenancy_pro::CentralDomains::parse(["central.example.test"])
                 .expect("a central domain"),
         ),
     );
   Then run `cargo run -- tenancy:admin-token`. It prints a new secret for .env:
     TENANCY_PRO_ADMIN=true
     TENANCY_PRO_ADMIN_TOKEN=<the printed value>
     TENANCY_PRO_ADMIN_HOST=central.example.test
     TENANCY_PRO_ADMIN_ALLOW_IPS=203.0.113.7
   The last one names who may reach it; it is needed unless APP_ENV is local or testing. Then run:
     cargo run -- migrate --database={connection}
     cargo run -- tenancy:admin-operator alice --role=owner
     cargo run -- tenancy:admin-link alice"#;

/// The printed steps for the application at `base`.
pub(super) fn lines(base: &Path, engine: Engine) -> Vec<String> {
    let (feature, _) = engine.feature();
    let (driver, connection, env, run) = match engine {
        Engine::MySql | Engine::MariaDb => ("database-mysql", "mysql", MYSQL_ENV, RUN),
        Engine::Sqlite => ("database-sqlite", "sqlite", SQLITE_ENV, RUN),
        Engine::Postgres => ("database-postgres", "postgres", POSTGRES_ENV, POSTGRES_RUN),
    };
    let url = if engine == Engine::MariaDb {
        "mariadb"
    } else {
        "mysql"
    };
    let wiring = if base.join("src/app.rs").is_file() {
        APP_RS
    } else {
        MAIN_RS
    };
    let mut parts = vec![
        "\nAdd these lines yourself; no existing file was changed.",
        DEPENDENCIES,
        wiring,
    ];
    if engine == Engine::Postgres {
        parts.push(POSTGRES_CONFIG);
    }
    parts.extend([BUILD_AND_ENV, CONSOLE]);
    let text = parts
        .join("\n")
        .replace("{env}", env)
        .replace("{run}", run)
        .replace("{url}", url)
        .replace("{connection}", connection)
        .replace("{driver}", driver)
        .replace("{feature}", feature);
    text.lines().map(str::to_owned).collect()
}
