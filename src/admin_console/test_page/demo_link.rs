//! `tenancy:demo-link`: the one command of `TenancyConsoleProvider::demo()`. It prints the
//! settings that are still missing, or the first operator's sign-in link.

use laravel::config::Config;
use laravel::console::{Console, clap};
use laravel::container::Registrar;

use crate::admin_console::auth::link::make_link;
use crate::admin_console::directory::seal_key;
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::settings::AdminSettings;
use crate::admin_console::start::Switch;
use crate::admin_console::store::operators;
use crate::admin_console::{audit_log, token};
use crate::central_console::{self, ConsoleConfig, DemoPage};
use crate::config::TenancyConfig;

/// The demo's operator.
const OPERATOR: &str = "demo";

/// Say what the demo still needs, or print a sign-in link for its test page.
#[derive(clap::Parser)]
#[command(name = "tenancy:demo-link")]
pub(crate) struct DemoLink;

pub(crate) fn register(app: &mut Registrar) {
    app.commands().add::<DemoLink>();
}

#[laravel::console::command]
impl DemoLink {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let config = laravel::config();
        let page = central_console::demo_page(&config);
        if let DemoPage::Refused(reason) = page {
            return Err(laravel::Error::msg(reason));
        }
        let console_on = laravel::resolve::<Switch>()
            .await
            .is_ok_and(|switch| switch.0.get().is_some());
        if page == DemoPage::Off || !console_on {
            console.line("The demo is off. Add these lines to the application's .env:");
            for line in missing(&config)? {
                console.line(line);
            }
            console.line("Then run this command again for the sign-in link.");
            return Ok(());
        }
        // From here the console, its tables and the operator are the demo's own.
        let conn = crate::admin_console::central()?;
        let key = seal_key()?;
        if operators::find(&conn, &key, OPERATOR).await?.is_none() {
            conn.transaction(async |_| {
                let now = crate::admin_console::now();
                operators::save(&conn, &key, OPERATOR, AdminRole::Owner, now).await?;
                audit_log::command(&conn, "operator.save", OPERATOR).await
            })
            .await?;
        }
        if config.section::<AdminSettings>().second_factor {
            console.line("This operator needs a one-time code: tenancy:admin-totp demo");
        }
        let link = make_link(OPERATOR, "cli").await?;
        console.line(at_the_server(&link, config.server.port));
        console.line("Valid for 10 minutes and one sign-in. Start the server, open the link and");
        console.line("enter the value of TENANCY_PRO_ADMIN_TOKEN. The page is under Tests.");
        Ok(())
    }
}

/// The `.env` lines the demo needs and does not have, where `APP_ENV` already allows it. The token
/// is a new random one.
fn missing(config: &Config) -> laravel::Result<Vec<String>> {
    let admin = config.get::<AdminSettings>().cloned().unwrap_or_default();
    let console = config.get::<ConsoleConfig>().is_some_and(|c| c.enabled);
    let strict = config
        .get::<TenancyConfig>()
        .is_none_or(|tenancy| tenancy.strict_mode);
    let mut lines = Vec::new();
    let mut need = |missing: bool, line: &str| {
        if missing {
            lines.push(line.to_owned());
        }
    };
    need(strict, "TENANCY_PRO_STRICT_MODE=false");
    need(!console, "TENANCY_PRO_CONSOLE=true");
    need(!admin.enabled, "TENANCY_PRO_ADMIN=true");
    need(admin.second_factor, "TENANCY_PRO_ADMIN_SECOND_FACTOR=false");
    if token::check(&admin.token).is_err() {
        let token = token::generate()?;
        lines.push(format!("TENANCY_PRO_ADMIN_TOKEN={}", token.expose()));
    }
    Ok(lines)
}

/// The link at the address the server listens on. `APP_URL` often names no port, or another
/// scheme; the demo's console is always plain HTTP on this machine.
fn at_the_server(link: &str, port: u16) -> String {
    let path = link.find(PREFIX).map_or(link, |at| &link[at..]);
    let origin = link.strip_suffix(path).unwrap_or_default();
    let named = origin
        .strip_prefix("http://")
        .and_then(|rest| rest.rsplit_once(':'));
    match named {
        Some(_) => link.to_owned(),
        None => format!("http://localhost:{port}{path}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_without_a_port_gets_the_servers() {
        let path = format!("{PREFIX}/sign-in/abc#def");
        for origin in ["http://localhost", "https://localhost"] {
            let link = at_the_server(&format!("{origin}{path}"), 8000);
            assert_eq!(link, format!("http://localhost:8000{path}"));
        }
        let own = format!("http://localhost:9090{path}");
        assert_eq!(at_the_server(&own, 8000), own);
    }

    #[test]
    fn a_fresh_application_is_told_every_line() {
        let lines = missing(&Config::default()).expect("lines");
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert!(lines[4].starts_with("TENANCY_PRO_ADMIN_TOKEN="));
    }
}
