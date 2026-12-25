//! `/tenants/{id}/modules`: the tenant's modules, their migrations and default data, and the
//! buttons to change them.

use std::collections::{BTreeMap, BTreeSet};

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{Look, form, hidden, line_form};
use super::parts::{self, Frame};
use super::tenant_type;
use crate::admin_console::checker::{self, Migrations};
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::admin_console::module_view::{self, Registered};
use crate::admin_console::registry::{self, TenantRow};
use crate::admin_console::role::AdminRole;
use crate::modules::{CORE, TenantModules};
use crate::plan::Target;
use crate::tenant::TenantId;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let id = frame.arrival.param.clone().unwrap_or_default();
    let Some(tenant) = registry::find(conn, &id).await? else {
        return Ok(parts::no_tenant(frame));
    };
    let content = match module_view::registered().await? {
        Some(modules) => content(frame, &tenant, &modules).await?,
        None => parts::paragraph(module_view::NONE),
    };
    Ok(frame.answer(StatusCode::OK, "tenants", "Modules", content))
}

/// What one tenant has.
struct State<'a> {
    frame: &'a Frame<'a>,
    tenant: &'a TenantRow,
    modules: &'a Registered,
    on: BTreeSet<String>,
    seeded: BTreeMap<String, Option<String>>,
    run: Option<Migrations>,
}

async fn content(
    frame: &Frame<'_>,
    tenant: &TenantRow,
    modules: &Registered,
) -> laravel::Result<Html> {
    let failed = |error: crate::backend::BackendError| laravel::Error::msg(error.to_string());
    let id = TenantId::new(&tenant.id).map_err(|_| laravel::Error::msg("not a tenant id"))?;
    let Some(stored) = modules.store.stored(&id).await.map_err(failed)? else {
        return Ok(parts::paragraph(
            "The module store does not know this tenant.",
        ));
    };
    let catalog = modules.catalog();
    let (known, unknown): (Vec<&String>, Vec<&String>) =
        stored.iter().partition(|key| catalog.contains(key));
    let on = TenantModules::from_selection(catalog, known.iter().map(|k| k.as_str()))
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let mut seeded = BTreeMap::new();
    if let Some(ledger) = &modules.ledger {
        match ledger.records(Some(&tenant.id)).await.map_err(failed)? {
            Some(rows) => seeded.extend(rows.into_iter().map(|row| (row.module, row.at))),
            None => {
                let done = ledger.seeded(&tenant.id).await.map_err(failed)?;
                seeded.extend(done.into_iter().map(|module| (module, None)));
            }
        }
    }
    let state = State {
        frame,
        tenant,
        modules,
        on: on.keys().map(str::to_owned).collect(),
        seeded,
        run: checker::migrations(&Target::Tenant(tenant.id.clone())).await,
    };

    let mut rows = Html::default();
    let mut unseeded = Vec::new();
    for key in catalog.keys() {
        if state.waits_for_data(key) {
            unseeded.push(key);
        }
        rows = rows.part(parts::row([
            parts::text(catalog.label(key)),
            parts::text(if state.on.contains(key) { "on" } else { "off" }),
            state.migrations(key),
            state.data(key)?,
            state.switch(key),
        ]));
    }
    let profile = modules.store.profile(&id).await.map_err(failed)?;
    let mut content = parts::paragraph(
        "Turning a module off keeps its tables and data. Turning one on adds what it needs; its \
         migrations and default data are a second step below.",
    )
    .part(parts::table(
        "Modules of the tenant",
        &["Module", "State", "Migrations", "Default data", "Change"],
        rows,
    ))
    .part(tenant_type::section(
        frame, &tenant.id, modules, &profile, &stored,
    )?);
    for key in unknown {
        content = content.part(parts::paragraph(
            "A module is stored for this tenant that the code no longer has. Nothing can be \
             migrated or turned on until it is turned off.",
        ));
        content = content.part(state.button(key, false));
    }
    let waiting = state.run.as_ref().map_or(0, |run| run.pending.len());
    content = content.part(parts::heading("Waiting"));
    content = content.part(parts::paragraph(&match &state.run {
        Some(_) => format!(
            "Migrations waiting: {waiting}. Modules without their default data: {}.",
            unseeded.len()
        ),
        None => "The tenant's migrations could not be read.".to_owned(),
    }));
    if frame.role >= AdminRole::Operator && (waiting > 0 || !unseeded.is_empty()) {
        if tenant.status != "active" && !unseeded.is_empty() {
            content = content.part(parts::paragraph(
                "Default data can be added once the tenant is active.",
            ));
        }
        let fields = hidden("request", &jobs::request_key()?);
        let first = Html::default().raw(
            "<label class=\"tick\"><input type=\"checkbox\" name=\"backup\" value=\"1\" checked> \
             Back up first</label>",
        );
        content = content.part(line_form(
            frame,
            &format!("/tenants/{}/modules/setup", tenant.id),
            fields.part(first),
            "Migrate and seed",
            Look::Plain,
        ));
    }
    Ok(content)
}

impl State<'_> {
    fn waits_for_data(&self, key: &str) -> bool {
        self.on.contains(key) && self.modules.seedable(key) && !self.seeded.contains_key(key)
    }

    fn migrations(&self, key: &str) -> Html {
        let (Some(names), Some(run)) = (self.modules.migrations_of(key), &self.run) else {
            return parts::quiet("not known");
        };
        if !self.on.contains(key) {
            return parts::text(&format!("{}, not run while off", names.len()));
        }
        let count = |list: &[String]| names.iter().filter(|n| list.contains(&n.name)).count();
        let html = parts::text(&format!(
            "{} applied, {} waiting",
            count(&run.applied),
            count(&run.pending)
        ));
        // Modules that a migration of this one also needs.
        let mut others: Vec<&str> = names
            .iter()
            .filter(|line| !run.applied.contains(&line.name))
            .flat_map(|line| &line.with)
            .filter(|other| !self.on.contains(*other))
            .map(|other| self.modules.catalog().label(other))
            .collect();
        others.sort_unstable();
        others.dedup();
        if others.is_empty() {
            return html;
        }
        html.part(parts::quiet(&format!(
            "; more together with {}",
            others.join(", ")
        )))
    }

    fn data(&self, key: &str) -> laravel::Result<Html> {
        if !self.modules.seedable(key) {
            return Ok(parts::quiet("none"));
        }
        if let Some(at) = self.seeded.get(key) {
            return Ok(match at {
                Some(at) => parts::moment(&format!("added {}", format::minute(at))),
                None => parts::text("added"),
            });
        }
        if !self.on.contains(key) {
            return Ok(parts::quiet("not added"));
        }
        let waiting = parts::text("waiting ");
        if self.frame.role < AdminRole::Operator || self.tenant.status != "active" {
            return Ok(waiting);
        }
        let fields = hidden("request", &jobs::request_key()?).part(hidden("module", key));
        let path = format!("/tenants/{}/modules/seed", self.tenant.id);
        Ok(waiting.part(form(self.frame, &path, fields, "Seed", Look::Plain)))
    }

    /// The button, or why there is none.
    fn switch(&self, key: &str) -> Html {
        if key == CORE {
            return parts::quiet("Always on.");
        }
        let operator = self.frame.role >= AdminRole::Operator;
        if !self.on.contains(key) {
            let adds: Vec<String> = self
                .modules
                .needs(key)
                .into_iter()
                .filter(|need| !self.on.contains(need))
                .collect();
            let mut html = Html::default();
            if !adds.is_empty() {
                html = parts::quiet(&format!("Also turns on {}. ", adds.join(", ")));
            }
            return if operator {
                html.part(self.button(key, true))
            } else {
                html
            };
        }
        if self.modules.for_everyone(key) {
            return parts::quiet("Every tenant has it.");
        }
        let needed: Vec<&str> = self
            .on
            .iter()
            .filter(|other| self.modules.needs(other).iter().any(|need| need == key))
            .map(String::as_str)
            .collect();
        if !needed.is_empty() {
            let why = format!("Cannot be turned off: {} needs it.", needed.join(", "));
            return parts::quiet(&why);
        }
        if operator {
            self.button(key, false)
        } else {
            Html::default()
        }
    }

    fn button(&self, key: &str, on: bool) -> Html {
        if self.frame.role < AdminRole::Operator {
            return Html::default();
        }
        let fields = hidden("module", key).part(hidden("on", if on { "1" } else { "0" }));
        let path = format!("/tenants/{}/modules", self.tenant.id);
        let label = if on { "Turn on" } else { "Turn off" };
        form(self.frame, &path, fields, label, Look::Plain)
    }
}
