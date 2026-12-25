//! `tenancy_admin_operators`: the default operator directory. Each row is sealed with a keyed
//! hash of name, role and disabled state under the console's token, so a row written or changed
//! by hand is no operator (ADR-0013 section 5).

use laravel::db::{Connection, Values, col};

use super::{sessions, sign_ins};
use crate::admin_console::role::AdminRole;
use crate::admin_console::secrets::{keyed, token_matches};
use crate::secret::Secret;

const TABLE: &str = "tenancy_admin_operators";
const COLUMNS: [&str; 5] = ["name", "role", "disabled_at", "created_at", "seal"];

/// One operator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Operator {
    pub(crate) name: String,
    pub(crate) role: AdminRole,
    pub(crate) disabled_at: Option<i64>,
    pub(crate) created_at: i64,
    /// Whether the row's seal is right under the current token.
    pub(crate) sealed: bool,
}

type Columns = (String, String, Option<i64>, i64, String);

/// Whether `name` is `[a-z0-9][a-z0-9._-]*`, at most 64 characters.
pub(crate) fn valid_name(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    name.len() <= 64
        && name.bytes().next().is_some_and(plain)
        && name
            .bytes()
            .all(|b| plain(b) || matches!(b, b'.' | b'_' | b'-'))
}

/// An error unless `name` is a [`valid_name`]. The stores check before they write: MySQL and
/// MariaDB ignore trailing spaces in a comparison, so `alice ` would reach the rows of `alice`.
pub(crate) fn check_name(name: &str) -> laravel::Result<()> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(laravel::Error::msg(
            "an operator name is [a-z0-9][a-z0-9._-]*, at most 64 characters",
        ))
    }
}

/// The seal of a row with these values. The stored form of the role is what is hashed.
pub(crate) fn seal(key: &Secret, name: &str, role: AdminRole, disabled_at: Option<i64>) -> Secret {
    let disabled = disabled_at.map_or_else(String::new, |at| at.to_string());
    keyed(key, &["operator", name, role.as_str(), &disabled])
}

/// A stored role that is not one of the three is an error, never a guess.
fn operator(key: &Secret, columns: Columns) -> laravel::Result<Operator> {
    let (name, role, disabled_at, created_at, stored) = columns;
    let role = AdminRole::parse(&role)
        .ok_or_else(|| laravel::Error::msg("an operator has an unknown stored role"))?;
    let sealed = token_matches(&stored, &seal(key, &name, role, disabled_at));
    Ok(Operator {
        name,
        role,
        disabled_at,
        created_at,
        sealed,
    })
}

/// The row of this name, enabled or not, sealed or not.
pub(crate) async fn find(
    conn: &Connection,
    key: &Secret,
    name: &str,
) -> laravel::Result<Option<Operator>> {
    if !valid_name(name) {
        return Ok(None);
    }
    conn.table(TABLE)
        .select(COLUMNS)
        .filter(col("name").eq(name))
        .use_write_connection()
        .first::<Columns>()
        .await?
        .map(|columns| operator(key, columns))
        .transpose()
}

/// The role of an enabled, sealed operator; `None` otherwise.
pub(crate) async fn role(
    conn: &Connection,
    key: &Secret,
    name: &str,
) -> laravel::Result<Option<AdminRole>> {
    Ok(find(conn, key, name)
        .await?
        // The name must be the one asked for: a collation may match another spelling.
        .filter(|operator| operator.sealed && operator.name == name)
        .filter(|operator| operator.disabled_at.is_none())
        .map(|operator| operator.role))
}

/// Every operator, by name.
pub(crate) async fn list(conn: &Connection, key: &Secret) -> laravel::Result<Vec<Operator>> {
    conn.table(TABLE)
        .select(COLUMNS)
        .order_by(col("name").asc())
        .get::<Columns>()
        .await?
        .into_iter()
        .map(|columns| operator(key, columns))
        .collect()
}

fn unsealed() -> laravel::Error {
    laravel::Error::msg(
        "this operator's row does not match the console's token: look at it with \
         `tenancy:admin-operator --list`, then run `tenancy:admin-operator --reseal`",
    )
}

/// Writes the seal of `operator` as given.
async fn write_seal(conn: &Connection, key: &Secret, operator: &Operator) -> laravel::Result<()> {
    let seal = seal(key, &operator.name, operator.role, operator.disabled_at);
    conn.table(TABLE)
        .filter(col("name").eq(operator.name.as_str()))
        .update(
            Values::new()
                .set("role", operator.role.as_str())
                .set("disabled_at", operator.disabled_at)
                .set("seal", seal.expose()),
        )
        .await?;
    Ok(())
}

/// Creates the operator, or changes the role of an existing one. A disabled one stays disabled.
/// A changed role ends the operator's sessions. An unsealed row is refused.
pub(crate) async fn save(
    conn: &Connection,
    key: &Secret,
    name: &str,
    role: AdminRole,
    now: i64,
) -> laravel::Result<()> {
    check_name(name)?;
    conn.transaction(async |_| {
        if let Some(existing) = find(conn, key, name).await? {
            if !existing.sealed {
                return Err(unsealed());
            }
            let changed = existing.role != role;
            write_seal(conn, key, &Operator { role, ..existing }).await?;
            if changed {
                sessions::end_operator(conn, name).await?;
            }
        } else {
            let row = Values::new()
                .set("name", name)
                .set("role", role.as_str())
                .set("created_at", now)
                .set("seal", seal(key, name, role, None).expose());
            conn.table(TABLE).insert(row).await?;
        }
        Ok(())
    })
    .await
}

/// Disables the operator and ends their sessions and links, in one transaction. Returns whether
/// the operator exists. An unsealed row is disabled too and stays unsealed.
pub(crate) async fn disable(
    conn: &Connection,
    key: &Secret,
    name: &str,
    now: i64,
) -> laravel::Result<bool> {
    conn.transaction(async |_| {
        let Some(existing) = find(conn, key, name).await? else {
            return Ok(false);
        };
        if existing.sealed {
            let disabled_at = Some(now);
            write_seal(
                conn,
                key,
                &Operator {
                    disabled_at,
                    ..existing
                },
            )
            .await?;
        } else {
            conn.table(TABLE)
                .filter(col("name").eq(name))
                .update(Values::new().set("disabled_at", now))
                .await?;
        }
        // Links first: a link used in the meantime has then already made its session.
        sign_ins::cancel(conn, name).await?;
        sessions::end_operator(conn, name).await?;
        Ok(true)
    })
    .await
}

/// Enables a disabled operator again. Returns whether a row changed. An unsealed row is refused.
pub(crate) async fn enable(conn: &Connection, key: &Secret, name: &str) -> laravel::Result<bool> {
    conn.transaction(async |_| {
        let Some(existing) = find(conn, key, name).await? else {
            return Ok(false);
        };
        if existing.disabled_at.is_none() {
            return Ok(false);
        }
        if !existing.sealed {
            return Err(unsealed());
        }
        let disabled_at = None;
        write_seal(
            conn,
            key,
            &Operator {
                disabled_at,
                ..existing
            },
        )
        .await?;
        Ok(true)
    })
    .await
}

/// Seals exactly the values given, which the caller has shown to a person.
pub(crate) async fn reseal(
    conn: &Connection,
    key: &Secret,
    looked_at: &[Operator],
) -> laravel::Result<()> {
    conn.transaction(async |_| {
        for operator in looked_at {
            write_seal(conn, key, operator).await?;
        }
        Ok(())
    })
    .await
}
