//! A tenant's name and domains: what `tenant:domain:*` does, one form each. Owners only.

use laravel::db::{self, Connection, Values, col};
use laravel::http::{Request, Response, StatusCode};

use super::Post;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::new_tenant::checks;
use crate::admin_console::pages::tenant_details::{self as page, Refused};
use crate::admin_console::registry::{self, TenantRow};
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::admin_console::{audit_log, tenant_domains};
use crate::ops::admin::{DomainSet, rename_tenant};
use crate::tenant::TenantId;
use crate::urls::{DomainManager, UrlError};

/// Longest name, the column's size.
const NAME_LIMIT: usize = 255;
const INCOMPLETE: &str = "The form was not complete.";
const UNKNOWN: &str = "There is no tenant with this id.";
const LAST: &str = "It is the tenant's last domain, and the tenant's id was not typed.";

#[laravel::input]
struct NameForm {
    name: Option<String>,
}

#[laravel::input]
struct DomainForm {
    domain: Option<String>,
    confirm: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
    Add,
    Remove,
    Primary,
}

async fn tenant(post: &Post<'_>) -> laravel::Result<Option<(TenantRow, TenantId)>> {
    let row = registry::find(post.conn, post.id()).await?;
    Ok(row.and_then(|row| TenantId::new(&row.id).ok().map(|id| (row, id))))
}

pub(super) async fn rename(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let Some(form) = csrf::form::<NameForm>(request).await else {
        return Ok(post.refuse(unprocessable, INCOMPLETE));
    };
    // The framework makes an empty field `None`: it removes the name.
    let typed = form.name.unwrap_or_default();
    let Some((row, id)) = tenant(post).await? else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, UNKNOWN));
    };
    let name = match checks::name(&typed, NAME_LIMIT) {
        Ok(name) => name,
        Err(why) => {
            let refused = Refused {
                name: Some(typed),
                name_error: Some(why),
                ..Refused::default()
            };
            return page::again(&post.frame(), &row, &refused).await;
        }
    };
    let act = Act {
        actor: &post.session.operator,
        action: "tenant.rename",
        target: id.as_str(),
        detail: name.as_deref().unwrap_or("(no name)"),
    };
    let work = async {
        match rename_tenant(post.conn, &id, name.as_deref()).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(UNKNOWN.to_owned()),
            Err(error) => {
                audit_log::log_failure("rename", &error);
                Err("The name could not be stored.".to_owned())
            }
        }
    };
    Ok(
        match audited::run(post.conn, post.arrival, act, work).await? {
            Ok(()) => post.go(&format!("/tenants/{id}")),
            Err(why) => post.refuse(unprocessable, &why),
        },
    )
}

pub(super) async fn domain(
    post: &Post<'_>,
    request: &mut Request,
    change: Change,
) -> laravel::Result<Response> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let form = csrf::form::<DomainForm>(request).await;
    let Some(DomainForm { domain, confirm }) = form else {
        return Ok(post.refuse(unprocessable, INCOMPLETE));
    };
    let domain = domain.unwrap_or_default();
    let domain = domain.trim();
    let Some((row, id)) = tenant(post).await? else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, UNKNOWN));
    };
    let Some(port) = tenant_port().await? else {
        return Ok(post.refuse(unprocessable, tenant_port::NONE));
    };
    let manager = tenant_domains::manager(&port).await?;
    let confirm = confirm.as_deref().map(str::trim).unwrap_or_default();
    let confirmed = confirm == id.as_str();
    if change == Change::Remove {
        // Asked here for the answer without an audit row; `remove` below decides.
        match manager.list(id.as_str()).await {
            Ok(set) if is_last(&set) && !confirmed => return last_one(post, &row, confirm).await,
            Ok(_) => {}
            Err(why) => return refused(post, &row, change, domain, &why).await,
        }
    }
    let act = Act {
        actor: &post.session.operator,
        action: match change {
            Change::Add => "tenant.domain.add",
            Change::Remove => "tenant.domain.remove",
            Change::Primary => "tenant.domain.primary",
        },
        target: id.as_str(),
        detail: domain,
    };
    // The refusal's own type is needed below, the audit row takes its words.
    let mut why = None;
    let work = async {
        let done = match change {
            Change::Add => manager.attach(id.as_str(), domain).await.map(drop),
            Change::Remove => match remove(post.conn, &manager, &id, domain, confirmed).await {
                Ok(done) => done,
                Err(words) => return Err(words.to_owned()),
            },
            Change::Primary => manager.make_primary(id.as_str(), domain).await,
        };
        done.map_err(|error| {
            let words = tenant_domains::words(&error);
            why = Some(error);
            words
        })
    };
    let done = audited::run(post.conn, post.arrival, act, work).await?;
    match (done, why) {
        (Ok(()), _) => Ok(post.go(&format!("/tenants/{id}"))),
        (Err(_), Some(why)) => refused(post, &row, change, domain, &why).await,
        (Err(words), None) if words == LAST => last_one(post, &row, confirm).await,
        (Err(words), None) => Ok(post.refuse(unprocessable, &words)),
    }
}

/// Whatever is asked for: removing from a list of one leaves nothing.
fn is_last(set: &DomainSet) -> bool {
    set.all.len() <= 1
}

/// Counts and removes while the tenant's row is held, so of two removals sent at once the second
/// sees what the first left. `Err` is a sentence for the operator.
async fn remove(
    conn: &Connection,
    manager: &DomainManager<'_>,
    id: &TenantId,
    domain: &str,
    confirmed: bool,
) -> Result<Result<(), UrlError>, &'static str> {
    let done = conn
        .transaction(async |_| {
            // A write that changes nothing takes the lock on every engine.
            conn.table("tenants")
                .filter(col("id").eq(id.as_str()))
                .update(Values::new().set("status", db::raw!("status")))
                .await?;
            Ok(match manager.list(id.as_str()).await {
                Ok(set) if is_last(&set) && !confirmed => Err(LAST),
                Ok(_) => Ok(manager.detach(id.as_str(), domain).await),
                Err(why) => Ok(Err(why)),
            })
        })
        .await;
    // Again after the commit: a request in between may have cached the domain once more.
    tenant_domains::forget(id, domain).await;
    done.unwrap_or_else(|error| {
        audit_log::log_failure("remove a domain", &error);
        Err("The change could not be stored.")
    })
}

/// The forms again, asking for the tenant's id beside its last domain.
async fn last_one(post: &Post<'_>, row: &TenantRow, confirm: &str) -> laravel::Result<Response> {
    let refused = Refused {
        confirm: confirm.to_owned(),
        confirm_error: Some("This is not the tenant's id.".to_owned()),
        ..Refused::default()
    };
    page::again(&post.frame(), row, &refused).await
}

/// The forms again: beside the field that was typed, above them for a button.
async fn refused(
    post: &Post<'_>,
    row: &TenantRow,
    change: Change,
    domain: &str,
    why: &UrlError,
) -> laravel::Result<Response> {
    let words = tenant_domains::words(why);
    let refused = if change == Change::Add {
        Refused {
            domain: domain.to_owned(),
            domain_error: Some(words),
            ..Refused::default()
        }
    } else {
        Refused {
            error: Some(format!("Nothing was changed. {words}")),
            ..Refused::default()
        }
    };
    page::again(&post.frame(), row, &refused).await
}
