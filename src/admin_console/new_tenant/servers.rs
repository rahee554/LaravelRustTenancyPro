//! The registered database servers a new tenant may be placed on. A page names a server and its
//! engine, never its address or login.

use crate::admin_console::tenant_port::TenantPort;
use crate::middleware::registered_engines;
use crate::optional::optional;
use crate::servers::ServerRegistry;

#[derive(Debug)]
pub(crate) struct Choice {
    pub(crate) name: String,
    pub(crate) engine: &'static str,
}

#[derive(Debug, Default)]
pub(crate) struct Offered {
    pub(crate) choices: Vec<Choice>,
    /// The list could not be read, so there may be more.
    pub(crate) unreadable: bool,
}

/// The trusted servers of an engine the application has configured. The job checks the chosen one
/// again, on a connection to it.
pub(crate) async fn offered(port: &TenantPort) -> laravel::Result<Offered> {
    if !port.has_commands() {
        return Ok(Offered::default());
    }
    let Some(registry) = optional::<ServerRegistry>().await? else {
        return Ok(Offered::default());
    };
    let engines = registered_engines()
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let Ok(records) = registry.list().await else {
        return Ok(Offered {
            choices: Vec::new(),
            unreadable: true,
        });
    };
    let choices = records
        .into_iter()
        .filter(|record| record.fingerprint.is_some())
        .filter(|record| {
            let engine = record.engine.engine();
            engines.as_ref().is_none_or(|e| e.get(engine).is_some())
        })
        .map(|record| Choice {
            engine: record.engine.name(),
            name: record.name,
        })
        .collect();
    Ok(Offered {
        choices,
        unreadable: false,
    })
}
