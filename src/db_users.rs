//! Each tenant's own database account: create, repair, rotate, retire (`tenant:db-users`,
//! ADR-0005 and ADR-0010, rotation in the ADR-0005 rotation amendment).
//!
//! A tenant has two fixed account names. One is in use (the tenant row names it); rotation makes
//! the *other* one with a new password, proves it logs in and only then points the row at it. The
//! account that was in use keeps working until `retire` drops it, so running servers that still
//! hold the old settings lose no request. A crash at any step leaves the row on an account that
//! works.
//!
//! The rules are in `db_users/plan.rs`; the engine's statements are behind [`DbAccounts`].

use std::sync::Arc;

use laravel::db::{self, Connection};

use crate::backend::{BackendError, BackendResult};
use crate::lifecycle::{DatabaseAccountRotated, fire};
use crate::secret::Secret;
use crate::tenant::TenantId;

mod plan;
mod port;
mod rows;

pub use plan::Action;
use plan::{Current, Facts, Plan, plan};
pub use port::{AccountTarget, DbAccounts, Found, Login};
#[cfg(any(feature = "mysql", feature = "postgres"))]
pub(crate) use port::{marker, try_login};
use rows::Row;

fn failed(context: &str, cause: impl std::fmt::Display) -> BackendError {
    BackendError::new(format!("{context}: {cause}"))
}

/// What one action did. Never holds a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// One line for the operator.
    pub message: String,
    /// The account the tenant was moved to, and whether that was a repair.
    pub switched: Option<(String, bool)>,
}

impl Report {
    fn said(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            switched: None,
        }
    }
}

/// `tenant:db-users` over the central `tenants` table and one engine. Register it with
/// `app.instance(..)`.
#[derive(Clone)]
pub struct DbUsers {
    central: String,
    accounts: Arc<dyn DbAccounts>,
}

impl DbUsers {
    /// Uses the framework connection `central` for the `tenants` table.
    pub fn new(central: impl Into<String>, accounts: Arc<dyn DbAccounts>) -> Self {
        Self {
            central: central.into(),
            accounts,
        }
    }

    fn central(&self) -> BackendResult<Connection> {
        db::connection(&self.central)
            .map_err(|e| failed("central database connection is unavailable", e))
    }

    /// Every tenant id, in order.
    ///
    /// # Errors
    ///
    /// When the central table cannot be read.
    pub async fn ids(&self) -> BackendResult<Vec<String>> {
        rows::ids(&self.central()?).await
    }

    /// One line on the state of a tenant's account. Read only.
    ///
    /// # Errors
    ///
    /// When the tenant cannot be read or the server cannot be asked.
    pub async fn state(&self, id: &str) -> BackendResult<(Option<String>, String)> {
        let id = tenant_id(id)?;
        let central = self.central()?;
        let row = rows::read(&central, &id).await?;
        let seen = self.look(&row).await?;
        let name = seen.own_name();
        let text = match (seen.current, seen.login) {
            (Current::None, _) => "shared server login (run create)".to_owned(),
            (Current::Foreign, _) => "operator-supplied login (left alone)".to_owned(),
            (Current::Own(_), Login::Refused) => "login refused (run repair)".to_owned(),
            (Current::Own(_), Login::Denied) => "no access to its database (run repair)".to_owned(),
            (Current::Own(at), Login::Works) if seen.other == Found::Ours => format!(
                "ok; {} still exists (run retire once every server has reloaded)",
                seen.names[1 - at]
            ),
            (Current::Own(_), Login::Works) => "ok".to_owned(),
        };
        Ok((name, text))
    }

    /// Runs one action on one tenant. The tenant's row is locked while it runs, so two runs on one
    /// tenant do not interleave. Sends [`DatabaseAccountRotated`] after a rotation or a repair that
    /// moved the tenant to another account.
    ///
    /// # Errors
    ///
    /// A refusal or a failed statement. The tenant still logs in as it did before.
    pub async fn run(&self, id: &str, action: Action) -> BackendResult<Report> {
        self.run_as(id, action, false).await
    }

    /// [`Action::Repair`] that may also drop the previous account, to use its name again. `run`
    /// refuses that: servers that have not reloaded the tenant may still log in with it. Call this
    /// only for one tenant the operator named, after checking that the login in use is refused from
    /// a host the account allows.
    ///
    /// # Errors
    ///
    /// As [`DbUsers::run`].
    pub async fn repair_dropping_previous(&self, id: &str) -> BackendResult<Report> {
        self.run_as(id, Action::Repair, true).await
    }

    async fn run_as(
        &self,
        id: &str,
        action: Action,
        replace_confirmed: bool,
    ) -> BackendResult<Report> {
        let id = tenant_id(id)?;
        let central = self.central()?;
        let report = central
            .transaction(async |tx| {
                let row = rows::lock(tx, &id).await?;
                let seen = self.look(&row).await.map_err(plain)?;
                rows::refuse_shared_names(tx, &id, &seen.names).await?;
                let (report, store) = self
                    .act(action, &seen, replace_confirmed)
                    .await
                    .map_err(plain)?;
                if let Some((user, password)) = store {
                    let host = self.accounts.new_user_host();
                    rows::store(tx, &id, &user, &password, host).await?;
                }
                Ok(report)
            })
            .await
            .map_err(|e| BackendError::new(e.to_string()))?;
        if let Some((account, repaired)) = &report.switched {
            fire(DatabaseAccountRotated {
                tenant: id.as_str().to_owned(),
                account: account.clone(),
                repaired: *repaired,
            })
            .await;
        }
        Ok(report)
    }

    /// Reads the server side of one row. Changes nothing.
    async fn look(&self, row: &Row) -> BackendResult<Seen> {
        let target = row.target.clone();
        self.accounts.check(&target).await?;
        let names = self.accounts.names(&target.database)?;
        let hosted = !self.accounts.needs_user_host() || target.user_host.is_some();
        let current = match row.username.as_deref() {
            None => Current::None,
            Some(user) => match names.iter().position(|name| name == user) {
                Some(at) if hosted => Current::Own(at),
                _ => Current::Foreign,
            },
        };
        let login = match (current, &row.password) {
            (Current::Own(at), Some(password)) => {
                self.accounts.login(&target, &names[at], password).await?
            }
            _ => Login::Refused,
        };
        let other = match current {
            Current::Own(at) => self.accounts.find(&target, &names[1 - at]).await?,
            Current::None => self.accounts.find(&target, &names[0]).await?,
            Current::Foreign => Found::Missing,
        };
        Ok(Seen {
            target,
            names,
            current,
            login,
            other,
        })
    }

    /// Carries out the plan. The second value is what to store in the tenant's row.
    async fn act(
        &self,
        action: Action,
        seen: &Seen,
        replace_confirmed: bool,
    ) -> BackendResult<(Report, Option<(String, Secret)>)> {
        let accounts = &self.accounts;
        let target = &seen.target;
        let facts = Facts {
            current: seen.current,
            login: seen.login,
            other: seen.other,
            replace_confirmed,
        };
        match plan(action, facts) {
            Plan::Nothing(why) => Ok((Report::said(why), None)),
            Plan::Refuse(why) => Err(BackendError::new(format!("refusing: {why}"))),
            Plan::Regrant => {
                let name = seen.current_name()?;
                accounts.grant(target, name).await?;
                let report = Report::said(format!("{name} works; its grants were applied again"));
                Ok((report, None))
            }
            Plan::Retire => {
                let previous = seen.spare_name();
                accounts.drop_account(target, previous).await?;
                Ok((Report::said(format!("dropped {previous}")), None))
            }
            Plan::Switch { replace } => {
                let next = seen.spare_name().to_owned();
                if let Current::Own(at) = seen.current {
                    let old = &seen.names[at];
                    if accounts.find(target, old).await? != Found::Missing {
                        accounts.adopt(target, old).await?;
                    }
                }
                if replace {
                    accounts.drop_account(target, &next).await?;
                }
                let password = accounts.create(target, &next).await?;
                // The row changes only after the new account has logged in.
                let proof = accounts.login(target, &next, &password).await;
                if !matches!(proof, Ok(Login::Works)) {
                    let left = match accounts.drop_account(target, &next).await {
                        Ok(()) => "it was dropped again",
                        Err(_) => {
                            "it was left behind; `retire` or the next run removes it (a repair then \
                             needs --confirm and --force)"
                        }
                    };
                    let cause = match proof {
                        Ok(_) => "the server refused its login".to_owned(),
                        Err(e) => e.to_string(),
                    };
                    return Err(BackendError::new(format!(
                        "the new account {next} does not work ({cause}); {left}; the tenant's row \
                         is unchanged"
                    )));
                }
                let repaired = action == Action::Repair;
                let message = match seen.current {
                    Current::Own(at) => format!(
                        "now logs in as {next}; {} is kept until `retire`",
                        seen.names[at]
                    ),
                    _ => format!("now logs in as {next}"),
                };
                let switched = (action != Action::Create).then(|| (next.clone(), repaired));
                Ok((Report { message, switched }, Some((next, password))))
            }
        }
    }
}

/// What one look at a tenant found.
struct Seen {
    target: AccountTarget,
    names: [String; 2],
    current: Current,
    login: Login,
    other: Found,
}

impl Seen {
    /// The account in use, when it is this crate's.
    fn own_name(&self) -> Option<String> {
        match self.current {
            Current::Own(at) => Some(self.names[at].clone()),
            _ => None,
        }
    }

    fn current_name(&self) -> BackendResult<&str> {
        match self.current {
            Current::Own(at) => Ok(&self.names[at]),
            _ => Err(BackendError::new("the tenant has no account of its own")),
        }
    }

    /// The name that is not in use: the first one for a tenant without an account.
    fn spare_name(&self) -> &str {
        match self.current {
            Current::Own(at) => &self.names[1 - at],
            _ => &self.names[0],
        }
    }
}

fn tenant_id(id: &str) -> BackendResult<TenantId> {
    TenantId::new(id).map_err(|_| BackendError::new("refusing: the tenant id is invalid"))
}

fn plain(error: BackendError) -> laravel::Error {
    laravel::Error::msg(error.to_string())
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
