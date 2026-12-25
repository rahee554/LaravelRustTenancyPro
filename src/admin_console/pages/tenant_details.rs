//! "Name and domains" on a tenant's page, for owners. The rules are those of `tenant:domain:*`.

use laravel::http::{Response, StatusCode};

use super::abandon;
use super::actions::{Look, form, group, hidden, line_form};
use super::field::Field;
use super::parts::{self, Frame};
use super::site_link::SiteLinks;
use crate::admin_console::html::Html;
use crate::admin_console::registry::TenantRow;
use crate::admin_console::tenant_port::{self, TenantPort, tenant_port};
use crate::ops::admin::DomainSet;
use crate::tenant::TenantId;

/// What a refused form held and why it was refused. Empty when the page is first shown.
#[derive(Debug, Default)]
pub(crate) struct Refused {
    /// `None` shows the stored name.
    pub(crate) name: Option<String>,
    pub(crate) name_error: Option<String>,
    pub(crate) domain: String,
    pub(crate) domain_error: Option<String>,
    /// The typed id beside the last domain's Remove.
    pub(crate) confirm: String,
    pub(crate) confirm_error: Option<String>,
    /// A refusal that belongs to no field.
    pub(crate) error: Option<String>,
}

/// The panel of the tenant's page.
pub(super) async fn section(
    frame: &Frame<'_>,
    tenant: &TenantRow,
    refused: &Refused,
) -> laravel::Result<Html> {
    let path = format!("/tenants/{}", tenant.id);
    let name = Field {
        name: "name",
        label: "Name",
        hint: "Empty for none.",
        attributes: " maxlength=\"255\" autocomplete=\"off\"",
        value: refused
            .name
            .as_deref()
            .or(tenant.name.as_deref())
            .unwrap_or_default(),
        error: refused.name_error.as_deref(),
    };
    let html = Html::default()
        .raw("<section class=\"sheet\" aria-labelledby=\"details\">")
        .raw("<h2 id=\"details\">Name and domains</h2>");
    let name = line_form(
        frame,
        &format!("{path}/name"),
        name.html(),
        "Save name",
        Look::Plain,
    );
    let domains = match tenant_port().await? {
        Some(port) => {
            domains(
                frame,
                &port,
                tenant,
                &path,
                &SiteLinks::load().await?,
                refused,
            )
            .await
        }
        None => parts::paragraph(tenant_port::NONE),
    };
    Ok(html
        .part(group("Name", "What people call this tenant.", name))
        .part(group(
            "Domains",
            "The addresses visitors use. Other servers follow a change when their cache expires.",
            domains,
        ))
        .raw("</section>"))
}

async fn domains(
    frame: &Frame<'_>,
    port: &TenantPort,
    tenant: &TenantRow,
    path: &str,
    links: &SiteLinks,
    refused: &Refused,
) -> Html {
    let unreadable = || parts::paragraph("The domains could not be read.");
    let Ok(id) = TenantId::new(&tenant.id) else {
        return unreadable();
    };
    // The store's own words are not repeated.
    let Ok(Some(set)) = port.admin().tenant_domains(&id).await else {
        return unreadable();
    };
    let mut html = Html::default();
    if matches!(port.admin().provisioning(&id).await, Ok(true)) {
        html = html.part(abandon::section(
            frame,
            port,
            &tenant.id,
            &abandon::Refused::default(),
        ));
    }
    let add = Field {
        name: "domain",
        label: "Another domain",
        hint: "Such as shop.example.com, without https://.",
        attributes: " maxlength=\"253\" autocomplete=\"off\" autocapitalize=\"none\" \
                     spellcheck=\"false\" required",
        value: &refused.domain,
        error: refused.domain_error.as_deref(),
    };
    html.part(list(frame, &set, links, tenant, refused))
        .part(line_form(
            frame,
            &format!("{path}/domains"),
            add.html(),
            "Add domain",
            Look::Plain,
        ))
}

fn list(
    frame: &Frame<'_>,
    set: &DomainSet,
    links: &SiteLinks,
    tenant: &TenantRow,
    refused: &Refused,
) -> Html {
    if set.all.is_empty() {
        return parts::paragraph("This tenant has no domain, so visitors cannot reach it by one.");
    }
    let path = format!("/tenants/{}", tenant.id);
    let last = set.all.len() == 1;
    let mut html = Html::default().raw("<ul class=\"domains\">");
    for (n, domain) in set.all.iter().enumerate() {
        let n = n.to_string();
        let primary = set.primary.as_ref() == Some(domain);
        // The group's name tells the equal buttons apart.
        html = html
            .raw("<li><div role=\"group\" aria-labelledby=\"domain-")
            .text(&n)
            .raw("\"><span id=\"domain-")
            .text(&n)
            .raw("\">")
            .part(links.one(&tenant.id, domain))
            .raw("</span>");
        if primary {
            html = html.raw(" <span class=\"second\">primary</span>");
        } else {
            let to = format!("{path}/domains/primary");
            let field = hidden("domain", domain);
            html = html.part(form(frame, &to, field, "Make primary", Look::Plain));
        }
        let mut fields = hidden("domain", domain);
        if last {
            let confirm = Field {
                name: "confirm",
                label: "Type the tenant's id to remove its last domain",
                hint: "Visitors can then no longer reach this tenant by a domain.",
                attributes: " maxlength=\"64\" autocomplete=\"off\" autocapitalize=\"none\" \
                             spellcheck=\"false\" required",
                value: &refused.confirm,
                error: refused.confirm_error.as_deref(),
            };
            fields = fields.part(confirm.html());
        }
        let to = format!("{path}/domains/remove");
        html = html
            .part(form(frame, &to, fields, "Remove", Look::Danger))
            .raw("</div></li>");
    }
    html = html.raw("</ul>");
    if set.primary.is_none() {
        html = html.part(parts::paragraph(
            "No domain is primary, so links to this tenant have no fixed host. Make one primary.",
        ));
    }
    html
}

/// The forms alone after a refusal, with what was typed.
pub(crate) async fn again(
    frame: &Frame<'_>,
    tenant: &TenantRow,
    refused: &Refused,
) -> laravel::Result<Response> {
    let words = refused
        .error
        .as_deref()
        .unwrap_or("Nothing was changed. Correct what is marked below.");
    let content = Html::default()
        .raw("<div class=\"sheet\"><p class=\"message\" role=\"alert\">")
        .text(words)
        .raw("</p></div>")
        .part(section(frame, tenant, refused).await?);
    let status = StatusCode::UNPROCESSABLE_ENTITY;
    Ok(frame.panels(status, "tenants", "Name and domains", content))
}
