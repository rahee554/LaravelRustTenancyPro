//! The checks of the "New tenant" form, before a job is stored and again when it runs. The
//! create steps and the table's unique keys decide in the end.

use laravel::db::{Connection, col};

use super::{LONGEST, Typed, servers};
use crate::admin_console::forms::{self, Refused};
use crate::admin_console::tenant_port::TenantPort;
use crate::admin_console::{registry, tenant_domains};
use crate::config::TenancyConfig;
use crate::domain::Domain;
use crate::pending::default_database_name;
use crate::resolver::ReservedNames;
use crate::tenant::{DatabaseName, TenantId};
use crate::urls::UrlError;

/// `/tenants/new` is this console's form, so that tenant's page could not be opened.
const OWN_WORD: &str = "new";

/// What is wrong, by field.
#[derive(Debug, Default)]
pub(crate) struct Errors {
    pub(crate) id: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) domain: Option<String>,
    pub(crate) server: Option<String>,
    pub(crate) code: Option<String>,
}

impl Errors {
    pub(crate) fn first(&self) -> Option<&str> {
        [&self.id, &self.name, &self.domain, &self.server, &self.code]
            .into_iter()
            .find_map(Option::as_deref)
    }
}

/// `typed` with its values as they are stored, and what is wrong with it.
pub(crate) async fn check(
    conn: &Connection,
    port: &TenantPort,
    typed: Typed,
) -> laravel::Result<(Typed, Errors)> {
    let mut typed = typed;
    let mut errors = Errors::default();
    let id = match usable_id(&typed.id)? {
        Ok(id) => Some(id),
        Err(why) => {
            errors.id = Some(why);
            None
        }
    };
    match name(&typed.name, LONGEST) {
        Ok(name) => typed.name = name.unwrap_or_default(),
        Err(why) => errors.name = Some(why),
    }
    // A create that stopped half-way goes on with the same values.
    let mut resuming = false;
    if let Some(id) = &id
        && registry::find(conn, id.as_str()).await?.is_some()
    {
        match port.admin().provisioning(id).await {
            Ok(true) => resuming = true,
            Ok(false) => errors.id = Some("A tenant with this id exists already.".to_owned()),
            // The store's own words are not repeated.
            Err(_) => errors.id = Some("This id could not be looked up.".to_owned()),
        }
    }
    match domain(conn, port, id.as_ref(), &typed.domain, resuming).await? {
        Ok(domain) => typed.domain = domain,
        Err(why) => errors.domain = Some(why),
    }
    if let Some(name) = typed.server()
        && !servers::offered(port)
            .await?
            .choices
            .iter()
            .any(|c| c.name == name)
    {
        errors.server = Some("Choose one of the servers in the list.".to_owned());
    }
    Ok((typed, errors))
}

fn usable_id(text: &str) -> laravel::Result<Result<TenantId, String>> {
    let Ok(id) = TenantId::new(text) else {
        let words = "Use up to 64 small letters, digits, - and _, starting with a letter or digit. \
                     Names such as con and nul cannot be used.";
        return Ok(Err(words.to_owned()));
    };
    if DatabaseName::new(default_database_name(&id)).is_err() {
        let words = "This id is too long for a database name. Use at most 57 characters.";
        return Ok(Err(words.to_owned()));
    }
    let config = laravel::config();
    let reserved = match config.get::<TenancyConfig>() {
        Some(tenancy) => {
            let options = tenancy.resolver_options().map_err(laravel::Error::msg)?;
            options.reserved_names
        }
        None => ReservedNames::default(),
    };
    if id.as_str() == OWN_WORD || reserved.contains(id.as_str()) {
        return Ok(Err("This word is reserved. Choose another id.".to_owned()));
    }
    Ok(Ok(id))
}

/// A tenant's name as it is stored, `None` for no name.
pub(crate) fn name(text: &str, limit: usize) -> Result<Option<String>, String> {
    forms::line(Some(text.to_owned()), limit).map_err(|refused| match refused {
        Refused::TooLong => format!("Use at most {limit} characters."),
        Refused::NotPlain => "Use one line of ordinary text.".to_owned(),
    })
}

/// The first domain in its stored spelling.
async fn domain(
    conn: &Connection,
    port: &TenantPort,
    id: Option<&TenantId>,
    text: &str,
    resuming: bool,
) -> laravel::Result<Result<String, String>> {
    if text.is_empty() {
        return Ok(Err("Enter the tenant's first domain.".to_owned()));
    }
    let domain = match Domain::parse(text) {
        Ok(domain) => domain,
        Err(why) => return Ok(Err(tenant_domains::words(&UrlError::InvalidDomain(why)))),
    };
    if domain.as_str().len() > LONGEST {
        return Ok(Err(format!(
            "Use a domain of at most {LONGEST} characters."
        )));
    }
    if port.admin().is_central_domain(&domain) {
        return Ok(Err(tenant_domains::words(&UrlError::CentralDomain)));
    }
    // Whose subdomain it may be depends on the id.
    let Some(id) = id else {
        return Ok(Ok(domain.into_string()));
    };
    if let Err(why) = tenant_domains::rules().await?.check(id, &domain) {
        return Ok(Err(tenant_domains::words(&why)));
    }
    let owner = conn
        .table("domains")
        .select(["tenant_id"])
        .filter(col("domain").eq(domain.as_str()))
        .use_write_connection()
        .first::<(String,)>()
        .await?;
    Ok(match owner {
        Some((owner,)) if owner != id.as_str() => Err(tenant_domains::words(&UrlError::Taken)),
        None if resuming => {
            let own = registry::domains(conn, &[id.as_str().to_owned()]).await?;
            let own = own.get(id.as_str()).map(|d| d.join(", "));
            Err(format!(
                "This tenant was begun with another domain ({}). Enter that one to go on.",
                own.as_deref().unwrap_or("none")
            ))
        }
        _ => Ok(domain.into_string()),
    })
}
