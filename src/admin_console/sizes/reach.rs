//! Reaches one tenant for a measurement, on the same loader and engines the pages use. No case
//! carries a driver message.

use crate::config::TenancyConfig;
use crate::middleware::{ConnectionSettings, registered_engines};
use crate::ops::admin::TenantAdmin;
use crate::ops::usage::{DatabaseMeter as _, EngineMeter};
use crate::queue::TenantLoader;
use crate::tenant::{Tenant, TenantId};

/// A tenant whose database can be measured.
pub(crate) struct Reached {
    pub(crate) id: TenantId,
    pub(crate) tenant: Tenant,
    pub(crate) meter: EngineMeter,
    /// The stored name of the engine.
    pub(crate) engine: Option<&'static str>,
}

/// Why a tenant is not measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Its data is in the shared database: the size cannot be split (ADR-0014).
    Shared,
    Failed(&'static str),
}

pub(crate) async fn reach(id: &str) -> Result<Reached, Refused> {
    const UNKNOWN: Refused = Refused::Failed("The application does not know this tenant");
    let id = TenantId::new(id).map_err(|_| UNKNOWN)?;
    let engines = registered_engines()
        .await
        .ok()
        .flatten()
        .ok_or(Refused::Failed("No tenant database engine is registered"))?;
    let loader = laravel::resolve::<dyn TenantLoader>()
        .await
        .map_err(|_| Refused::Failed("No tenant loader is registered"))?;
    let tenant = loader
        .load(&id)
        .await
        .map_err(|_| Refused::Failed("The tenant could not be loaded"))?
        .ok_or(UNKNOWN)?;
    if tenant.is_shared() {
        return Err(Refused::Shared);
    }
    // Never the central database's size as one tenant's.
    if let Ok(admin) = laravel::resolve::<dyn TenantAdmin>().await
        && tenant
            .database
            .name
            .as_str()
            .eq_ignore_ascii_case(admin.central_database())
    {
        return Err(Refused::Failed(
            "The tenant record names the central database",
        ));
    }
    let config = laravel::config();
    let settings = ConnectionSettings::from_config(config.section::<TenancyConfig>());
    let meter = EngineMeter::new(Some(engines), settings);
    let engine = meter.engine(&tenant.database).map(|kind| kind.as_str());
    Ok(Reached {
        id,
        tenant,
        meter,
        engine,
    })
}
