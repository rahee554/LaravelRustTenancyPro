//! Giving a tenant a type. The form carries what its page said would be turned on; when that is no
//! longer true, nothing is written.

use laravel::http::{Request, Response, StatusCode};

use super::{INCOMPLETE, Post, no_tenant, refused, tenant};
use crate::admin_console::audit_log;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::module_view;
use crate::module_rules::Refusal;
use crate::module_types::TypeOrder;

#[laravel::input]
struct TypeForm {
    #[serde(rename = "type")]
    tenant_type: Option<String>,
    adds: Option<String>,
}

/// What a refused change of plan answers with.
const CHANGED: &str = "The tenant's modules or the rules changed since this page was opened. \
    Nothing was changed: look at the new plan.";

pub(crate) async fn tenant_type(
    post: &Post<'_>,
    request: &mut Request,
) -> laravel::Result<Response> {
    let Some(form) = csrf::form::<TypeForm>(request).await else {
        return Ok(refused(post, INCOMPLETE));
    };
    let (Some(type_key), adds) = (form.tenant_type, form.adds.unwrap_or_default()) else {
        return Ok(refused(post, INCOMPLETE));
    };
    let Some(modules) = module_view::registered().await? else {
        return Ok(refused(post, "No modules are registered."));
    };
    // Checked before it is written to the audit log.
    if modules.catalog().types().get(&type_key).is_none() {
        return Ok(refused(post, "Choose a type from the list."));
    }
    let Some(id) = tenant(post).await? else {
        return Ok(no_tenant(post));
    };
    let expected = adds.split(',').filter(|key| !key.is_empty());
    let order = TypeOrder {
        type_key: type_key.clone(),
        modules: None,
        expected: Some(expected.map(str::to_owned).collect()),
    };
    let act = Act {
        actor: &post.session.operator,
        action: "module.type",
        target: id.as_str(),
        detail: &type_key,
    };
    let work = async {
        match modules
            .store
            .set_type(&id, &order, &post.session.operator)
            .await
        {
            Ok(Some(Ok(_))) => Ok(()),
            Ok(Some(Err(Refusal::PlanChanged))) => Err(CHANGED.to_owned()),
            Ok(Some(Err(refusal))) => Err(format!("{refusal}.")),
            Ok(None) => Err("The module store does not know this tenant.".to_owned()),
            Err(error) => {
                audit_log::log_failure("tenant type", &laravel::Error::msg(error.to_string()));
                Err("The type could not be stored.".to_owned())
            }
        }
    };
    Ok(
        match audited::run(post.conn, post.arrival, act, work).await? {
            Ok(()) => post.go(&format!("/tenants/{}/modules", id.as_str())),
            Err(why) if why == CHANGED => post.refuse(StatusCode::CONFLICT, &why),
            Err(why) => refused(post, &why),
        },
    )
}
