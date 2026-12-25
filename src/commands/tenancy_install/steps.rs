//! The lines `tenancy:install` prints: what to add to files that already exist. Every value is made
//! up.

use std::path::Path;

use super::Engine;

const DEPENDENCIES: &str = r#"
1. Cargo.toml, under [dependencies] (keep your own path and framework features):
     laravel-rust = { version = "0.5.0", features = ["database-mysql"] }
     laravel-rust-tenancy-pro = { path = "<CRATE_PATH>", features = ["mysql"] }"#;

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

const BUILD_AND_ENV: &str = r#"
4. build.rs, in main(), so that a new tenant migration is compiled in:
     println!("cargo::rerun-if-changed=src/tenant_migrations");

5. src/testing.rs, if you have one, in with_envs:
     ("SESSION_DRIVER", "database"),

6. .env (tenancy:install does not read or write it). Every value here is made up:
     DB_CONNECTION=mysql
     DATABASE_URL={url}://central_user:made-up-password@127.0.0.1:3306/central
     SESSION_DRIVER=database
     CENTRAL_DB_NAME=central
     CENTRAL_DOMAIN=central.example.test
     TENANT_DB_HOST=127.0.0.1:3306
     TENANT_DB_USERNAME=tenant_server_user
     TENANT_DB_PASSWORD=made-up-password

7. Then run:
     cargo run -- migrate --database=mysql
     cargo run -- tenant:doctor"#;

/// The printed steps for the application at `base`.
pub(super) fn lines(base: &Path, engine: Engine) -> Vec<String> {
    let url = match engine {
        Engine::MySql => "mysql",
        Engine::MariaDb => "mariadb",
    };
    let wiring = if base.join("src/app.rs").is_file() {
        APP_RS
    } else {
        MAIN_RS
    };
    let text = [
        "\nAdd these lines yourself; no existing file was changed.",
        DEPENDENCIES,
        wiring,
        &BUILD_AND_ENV.replace("{url}", url),
    ]
    .join("\n");
    text.lines().map(str::to_owned).collect()
}
