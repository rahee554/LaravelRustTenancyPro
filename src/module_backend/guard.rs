//! Keeps a wrong backend from being used without anyone noticing: a registration made later
//! replaces the package's, so the boot and `tenant:doctor` compare what the container hands out
//! with what the package registered. Also marks the one caller that may migrate an unfinished
//! tenant: its own create.

use std::sync::Arc;

use laravel::container::Registrar;
use laravel::context::Context;

use super::{ModuleBackend, ModuleTenantConnections, ModuleTenantLoader};
use crate::backend::TenancyBackend;
use crate::ops::backup::TenantConnections;
use crate::optional::optional;
use crate::queue::TenantLoader;

tokio::task_local! {
    static CREATING: ();
}

/// Runs a create's own migration step.
#[cfg(any(test, all(feature = "sqlite", feature = "admin-console")))]
pub(crate) async fn during_create<F: std::future::Future>(work: F) -> F::Output {
    CREATING.scope((), work).await
}

pub(super) fn creating() -> bool {
    CREATING.try_with(|()| ()).is_ok()
}

/// What one of the package's stacks registered.
struct Stack {
    name: &'static str,
    allow_replacement: bool,
    /// It sends the tenants of other engines to another stack.
    fronts_other: bool,
    backend: Arc<ModuleBackend>,
    loader: Arc<ModuleTenantLoader>,
    connections: Arc<ModuleTenantConnections>,
}

#[derive(Default)]
struct Stacks {
    stacks: Vec<Stack>,
    /// `MysqlTenancy` registered its ports too.
    mysql: bool,
}

/// Makes the list exist, so the boot finds it also when no stack registers.
pub(crate) fn declare_stacks(app: &mut Registrar) {
    app.builder::<Stacks>();
}

/// `MysqlTenancy::register` says it is there: a stack that replaces its backend without sending
/// MySQL tenants to it would leave them unserved.
#[cfg(any(test, feature = "mysql"))]
pub(crate) fn mysql_registered(app: &mut Registrar) {
    app.builder::<Stacks>().mysql = true;
}

/// Registers the three ports and records them.
pub(crate) fn serve(
    app: &mut Registrar,
    name: &'static str,
    allow_replacement: bool,
    fronts_other: bool,
    backend: Arc<ModuleBackend>,
    loader: Arc<ModuleTenantLoader>,
    connections: ModuleTenantConnections,
) {
    let connections = Arc::new(connections);
    app.instance_as::<dyn TenancyBackend>(backend.clone());
    app.instance_as::<dyn TenantLoader>(loader.clone());
    app.instance_as::<dyn TenantConnections>(connections.clone());
    app.builder::<Stacks>().stacks.push(Stack {
        name,
        allow_replacement,
        fronts_other,
        backend,
        loader,
        connections,
    });
}

const REPLACED: &str = "another registration replaced the package's";

/// Why the registered ports are not the ones the package's stack registered; `None` when they
/// are, when there is no such stack, or when the application allowed it.
pub(crate) async fn problem() -> Option<String> {
    // `resolve` panics outside the application.
    Context::current()?;
    let unknown = || Some("the registered tenancy backend cannot be checked".to_owned());
    let stacks = match optional::<Stacks>().await {
        Ok(Some(stacks)) => stacks,
        Ok(None) => return None,
        Err(_) => return unknown(),
    };
    if stacks.stacks.iter().any(|stack| stack.allow_replacement) {
        return None;
    }
    let stack = match stacks.stacks.as_slice() {
        [] => return None,
        [one] => one,
        [first, second, ..] => {
            return Some(format!(
                "both {} and {} register a tenancy backend; keep one, or call \
                 allow_replacement()",
                first.name, second.name
            ));
        }
    };
    if stacks.mysql && !stack.fronts_other {
        return Some(format!(
            "MysqlTenancy is registered and {} takes its place, so MySQL tenants are not served; \
             use in_front_of(&mysql), without_backend() or allow_replacement()",
            stack.name
        ));
    }
    let replaced = |port: &str| {
        Some(format!(
            "{REPLACED} {port} of {}; remove it, or call allow_replacement()",
            stack.name
        ))
    };
    let Ok(Some(backend)) = optional::<dyn TenancyBackend>().await else {
        return unknown();
    };
    if !std::ptr::addr_eq(&*backend, Arc::as_ptr(&stack.backend)) {
        return replaced("TenancyBackend");
    }
    let Ok(Some(loader)) = optional::<dyn TenantLoader>().await else {
        return unknown();
    };
    if !std::ptr::addr_eq(&*loader, Arc::as_ptr(&stack.loader)) {
        return replaced("TenantLoader");
    }
    let Ok(Some(connections)) = optional::<dyn TenantConnections>().await else {
        return unknown();
    };
    if !std::ptr::addr_eq(&*connections, Arc::as_ptr(&stack.connections)) {
        return replaced("TenantConnections");
    }
    None
}

#[cfg(test)]
mod tests;
