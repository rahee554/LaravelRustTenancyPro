//! The job: the checks again, the shared create function, then the name.

use super::{Typed, checks};
use crate::admin_console::homepage;
use crate::admin_console::jobs::ItemContext;
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::admin_console::{audit_log, central};
use crate::backend::BoxFuture;
use crate::ops::admin::{AdminError, CreateStep, StepReport, rename_tenant};
use crate::ops::new_tenant::{self, NewTenantError, Order};
use crate::ops::tenant_start::start_typed;
use crate::optional::optional;
use crate::registry::TenantRegistry;
use crate::secret::Secret;

/// The text of a failed create step is dropped, not logged either.
const WITHHELD: &str = "The reason is not shown or logged here, because it may hold connection \
                        details.";

/// Shows each step on the job.
struct Told<'a>(&'a ItemContext);

impl StepReport for Told<'_> {
    fn begins(&self, step: CreateStep) -> BoxFuture<'_, ()> {
        let words = match step {
            CreateStep::Reserve => "Step 1 of 4: registering the tenant.",
            CreateStep::CreateDatabase => "Step 2 of 4: making its database.",
            CreateStep::Migrate => "Step 3 of 4: running the tenant migrations.",
            CreateStep::Finish => "Step 4 of 4: finishing.",
        };
        Box::pin(self.0.progress(words))
    }
}

/// A failure of the central database, not of a create step: it is logged, with the logins in URLs
/// masked, as every console failure is.
fn unexpected(error: laravel::Error) -> String {
    audit_log::log_failure("new tenant", &error);
    "The console could not read the central database. Look at the server's log.".to_owned()
}

pub(crate) async fn run(ctx: &ItemContext) -> Result<String, String> {
    let conn = central().map_err(unexpected)?;
    let port = tenant_port().await.map_err(unexpected)?;
    let port = port.ok_or_else(|| tenant_port::NONE.to_owned())?;
    let typed = Typed::of(&ctx.target, &ctx.options);
    let (typed, errors) = checks::check(&conn, &port, typed)
        .await
        .map_err(unexpected)?;
    if let Some(why) = errors.first() {
        return Err(why.to_owned());
    }
    let order = Order {
        id: &typed.id,
        domain: &typed.domain,
        database: None,
        host: None,
        server: typed.server(),
        // The application's user, or a limited one the server makes with a password of its own.
        username: None,
        password: Secret::new(""),
    };
    let created = new_tenant::create(port.admin(), order, &Told(ctx))
        .await
        .map_err(|error| explain(&error))?;
    // This process may have cached that nobody owns the domain.
    if let Ok(Some(registry)) = optional::<TenantRegistry>().await {
        registry.forget_host(&typed.domain).await;
    }
    let homepage = homepage::start(created.id.as_str(), typed.homepage).await;
    let name = Some(typed.name.as_str()).filter(|name| !name.is_empty());
    let named = match name {
        Some(name) => rename_tenant(&conn, &created.id, Some(name)).await,
        None => Ok(true),
    };
    let mut words = format!(
        "Created, inactive. Database: {}.",
        created.database.as_str()
    );
    if let Err(error) = homepage {
        audit_log::log_failure("new tenant homepage", &error);
        words.push_str(" The homepage switch could not be set: set it on its Homepage tab.");
    }
    let chosen = typed.modules.as_deref();
    match start_typed(&created.id, typed.tenant_type(), chosen, &ctx.actor).await {
        Ok(modules) if modules.is_empty() => {}
        Ok(modules) => words.push_str(&format!(" Modules: {}.", modules.join(", "))),
        Err(why) => words.push_str(&format!(" {why}")),
    }
    if let Err(error) = named {
        audit_log::log_failure("new tenant name", &error);
        words.push_str(" The name could not be stored: set it on the tenant's page.");
    }
    Ok(words)
}

/// What failed and what is left, built from the parts this crate wrote. The text of the
/// application's or the driver's error is never used: nothing guarantees it free of a login.
fn explain(error: &NewTenantError) -> String {
    let error = match error {
        // `ServerError` holds no password, user name or driver text.
        NewTenantError::Server(why) => return format!("Nothing was created: {why}."),
        NewTenantError::Create(error) => error,
    };
    match error {
        AdminError::CreateFailed {
            step, leftovers, ..
        } => {
            let doing = match step {
                CreateStep::Reserve => "registering the tenant",
                CreateStep::CreateDatabase => "making its database",
                CreateStep::Migrate => "running the tenant migrations",
                CreateStep::Finish => "finishing",
            };
            let left = if leftovers.is_empty() {
                "Everything was undone.".to_owned()
            } else {
                format!("Still there: {}.", leftovers.join(", "))
            };
            format!("It failed while {doing}. {left} {WITHHELD}")
        }
        AdminError::Backend(_) | AdminError::Ops(_) => {
            format!("Nothing was created: the tenants could not be read. {WITHHELD}")
        }
        // A refusal, in this crate's own words.
        refusal => format!("Nothing was created: {refusal}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::BackendError;

    #[test]
    fn the_text_of_a_failure_is_never_repeated() {
        let secret = "password=hunter2 host=db.internal";
        for error in [
            AdminError::Backend(BackendError::new(secret)),
            AdminError::CreateFailed {
                step: CreateStep::Migrate,
                cause: secret.to_owned(),
                leftovers: vec!["database tenant_acme".to_owned()],
            },
        ] {
            let shown = explain(&NewTenantError::Create(error));
            assert!(
                !shown.contains("hunter2") && !shown.contains("db.internal"),
                "{shown}"
            );
        }
        let taken = AdminError::DomainTaken("shop.example".to_owned());
        let shown = explain(&NewTenantError::Create(taken));
        assert!(shown.contains("already belongs"), "{shown}");
    }
}
