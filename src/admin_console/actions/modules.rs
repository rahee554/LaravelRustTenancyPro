//! Turning a tenant's module on or off and the jobs for migrations and default data. The rules
//! are in `modules/rules.rs`, a tenant's type in `modules/tenant_type.rs`.

mod rules;
mod tenant_type;

use laravel::http::{Request, Response, StatusCode};
pub(super) use rules::rules;
pub(super) use tenant_type::tenant_type;

use super::Post;
use crate::admin_console::audit_log;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::jobs::{self, JobKind, NewRun, Options, Started};
use crate::admin_console::module_view;
use crate::admin_console::registry;
use crate::module_rules::Change;
use crate::modules::validate_key;
use crate::tenant::TenantId;

/// Most tenants one job takes.
const MOST: usize = 1000;

#[laravel::input]
struct ModuleForm {
    request: Option<String>,
    module: Option<String>,
    on: Option<String>,
    backup: Option<String>,
}

fn refused(post: &Post<'_>, words: &str) -> Response {
    post.refuse(StatusCode::UNPROCESSABLE_ENTITY, words)
}

const INCOMPLETE: &str = "The form was not complete.";

/// The tenant of the path, as the registry spells it.
async fn tenant(post: &Post<'_>) -> laravel::Result<Option<TenantId>> {
    let found = registry::find(post.conn, post.id()).await?;
    Ok(found.and_then(|row| TenantId::new(&row.id).ok()))
}

fn no_tenant(post: &Post<'_>) -> Response {
    post.refuse(StatusCode::NOT_FOUND, "There is no tenant with this id.")
}

pub(super) async fn switch(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let Some(form) = csrf::form::<ModuleForm>(request).await else {
        return Ok(refused(post, INCOMPLETE));
    };
    let (Some(module), Some(on)) = (form.module, form.on) else {
        return Ok(refused(post, INCOMPLETE));
    };
    // Checked before it is written to the audit log.
    if validate_key(&module).is_err() {
        return Ok(refused(post, "This is no module name."));
    }
    let on = on == "1";
    let Some(id) = tenant(post).await? else {
        return Ok(no_tenant(post));
    };
    let Some(modules) = module_view::registered().await? else {
        return Ok(refused(post, "No modules are registered."));
    };
    let change = if on {
        Change::On(module.clone())
    } else {
        Change::Off(module.clone())
    };
    let act = Act {
        actor: &post.session.operator,
        action: if on { "module.on" } else { "module.off" },
        target: id.as_str(),
        detail: &module,
    };
    let work = async {
        match modules
            .store
            .change(&id, &change, &post.session.operator)
            .await
        {
            Ok(Some(Ok(_))) => Ok(()),
            Ok(Some(Err(refusal))) => Err(format!("{refusal}.")),
            Ok(None) => Err("The module store does not know this tenant.".to_owned()),
            Err(error) => {
                audit_log::log_failure("module", &laravel::Error::msg(error.to_string()));
                Err("The change could not be stored.".to_owned())
            }
        }
    };
    Ok(
        match audited::run(post.conn, post.arrival, act, work).await? {
            Ok(()) => post.go(&format!("/tenants/{}/modules", id.as_str())),
            Err(why) => refused(post, &why),
        },
    )
}

async fn start(
    post: &Post<'_>,
    kind: JobKind,
    targets: &[String],
    options: Options,
    key: &str,
) -> laravel::Result<Response> {
    Ok(match begin(post, kind, targets, options, key).await? {
        Started::New(id) | Started::Same(id) => post.go(&format!("/jobs/{id}")),
        Started::Busy(id) => post.go(&format!("/jobs/{id}?busy=1")),
    })
}

async fn begin(
    post: &Post<'_>,
    kind: JobKind,
    targets: &[String],
    options: Options,
    key: &str,
) -> laravel::Result<Started> {
    let new = NewRun {
        kind,
        targets,
        options,
        stop_on_failure: false,
        request_key: key,
    };
    jobs::start(post.conn, post.arrival, &post.session.operator, new).await
}

/// Migrate and seed (`setup`), or default data only.
pub(super) async fn tenant_job(
    post: &Post<'_>,
    request: &mut Request,
    kind: JobKind,
) -> laravel::Result<Response> {
    let Some(form) = csrf::form::<ModuleForm>(request).await else {
        return Ok(refused(post, INCOMPLETE));
    };
    let Some(key) = form.request.filter(|key| jobs::is_request_key(key)) else {
        return Ok(refused(post, INCOMPLETE));
    };
    let Some(id) = tenant(post).await? else {
        return Ok(no_tenant(post));
    };
    let mut options = Options::default();
    if kind == JobKind::Setup {
        let backup = if form.backup.as_deref() == Some("1") {
            "1"
        } else {
            "0"
        };
        options = options.with("backup", backup);
    } else if let Some(module) = form.module {
        if validate_key(&module).is_err() {
            return Ok(refused(post, "This is no module name."));
        }
        options = options.with("module", &module);
    }
    start(post, kind, &[id.as_str().to_owned()], options, &key).await
}

pub(super) async fn seed_all(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let Some(form) = csrf::form::<ModuleForm>(request).await else {
        return Ok(refused(post, INCOMPLETE));
    };
    let Some(key) = form.request.filter(|key| jobs::is_request_key(key)) else {
        return Ok(refused(post, INCOMPLETE));
    };
    let Some(modules) = module_view::registered().await? else {
        return Ok(refused(post, "No modules are registered."));
    };
    let seedable: Vec<String> = modules
        .catalog()
        .keys()
        .filter(|module| modules.seedable(module))
        .map(str::to_owned)
        .collect();
    let usage = module_view::usage(post.conn, &modules).await?;
    let mut targets = usage.needing(&seedable);
    targets.truncate(MOST);
    if targets.is_empty() {
        return Ok(refused(post, "No active tenant needs default data."));
    }
    start(post, JobKind::Seed, &targets, Options::default(), &key).await
}
