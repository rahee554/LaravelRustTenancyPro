//! What the application registers: which central rows, which columns, which tenants.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use laravel::db::Value;

use crate::tenant::TenantId;

/// The type of a copied column. It is declared so that one value reads the same on MySQL, MariaDB,
/// PostgreSQL and SQLite; a column that does not decode as its declared type fails the tenant.
/// Every column may be NULL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColumnType {
    /// `CHAR`, `VARCHAR`, `TEXT`.
    Text,
    /// Signed integers up to 64 bits.
    Integer,
    /// Floating point numbers.
    Float,
    /// Booleans.
    Boolean,
    /// Exact decimals.
    Decimal,
    /// Binary data.
    Bytes,
    /// A date.
    Date,
    /// A date and time without a time zone.
    DateTime,
    /// An instant.
    Timestamp,
    /// A UUID.
    Uuid,
}

/// Why a resource could not be registered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncError {
    /// A table or column name is not `[a-z_][a-z0-9_]{0,62}`, or starts with `tenancy_`
    /// (a table), or the resource name is unusable.
    InvalidName(String),
    /// A column is listed twice, or the key is listed again.
    DuplicateColumn(String),
    /// The key is not text, integer or UUID.
    KeyType,
    /// A resource with this name is registered already.
    DuplicateResource(String),
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(f, "invalid sync name `{}`", name.escape_default()),
            Self::DuplicateColumn(name) => write!(f, "sync column `{name}` is listed twice"),
            Self::KeyType => f.write_str("a sync key must be text, integer or UUID"),
            Self::DuplicateResource(name) => {
                write!(f, "sync resource `{name}` is registered twice")
            }
        }
    }
}

impl std::error::Error for SyncError {}

#[derive(Debug, Clone)]
pub(super) struct Column {
    pub(super) name: String,
    pub(super) kind: ColumnType,
}

/// Central rows that are copied into tenant databases. Only the key and the columns added with
/// [`column`](Self::column) are ever read or written. The tenant table must exist already (make it
/// with a tenant migration) and the key must be its primary or unique key. Use a key the tenant
/// never generates itself, such as a UUID or a code, not the tenant table's own auto increment.
#[derive(Clone)]
pub struct SyncResource {
    pub(super) name: String,
    pub(super) central_table: String,
    pub(super) tenant_table: String,
    pub(super) key: Column,
    pub(super) columns: Vec<Column>,
    pub(super) filters: Vec<(String, Value<'static>)>,
    pub(super) tenant_column: Option<String>,
    pub(super) tenants: Option<BTreeSet<TenantId>>,
    pub(super) adopt: bool,
    pub(super) max_rows: usize,
}

// The filter values are left out: they are the application's data.
impl fmt::Debug for SyncResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncResource")
            .field("name", &self.name)
            .field("central_table", &self.central_table)
            .field("tenant_table", &self.tenant_table)
            .finish_non_exhaustive()
    }
}

impl SyncResource {
    /// Rows of the central `table` (a view works too), matched by the column `key`. The tenant
    /// table has the same name unless [`tenant_table`](Self::tenant_table) says otherwise.
    pub fn new(
        name: impl Into<String>,
        table: impl Into<String>,
        key: impl Into<String>,
        key_type: ColumnType,
    ) -> Self {
        let table = table.into();
        Self {
            name: name.into(),
            central_table: table.clone(),
            tenant_table: table,
            key: Column {
                name: key.into(),
                kind: key_type,
            },
            columns: Vec::new(),
            filters: Vec::new(),
            tenant_column: None,
            tenants: None,
            adopt: false,
            max_rows: 10_000,
        }
    }

    /// Copies this column too. It has the same name in both tables.
    #[must_use]
    pub fn column(mut self, name: impl Into<String>, kind: ColumnType) -> Self {
        self.columns.push(Column {
            name: name.into(),
            kind,
        });
        self
    }

    /// The name of the table in the tenant database.
    #[must_use]
    pub fn tenant_table(mut self, table: impl Into<String>) -> Self {
        self.tenant_table = table.into();
        self
    }

    /// Copies only the central rows whose `column` equals `value`.
    #[must_use]
    pub fn only_where(
        mut self,
        column: impl Into<String>,
        value: impl Into<Value<'static>>,
    ) -> Self {
        self.filters.push((column.into(), value.into()));
        self
    }

    /// Gives each tenant only the central rows whose `column` holds its tenant id.
    #[must_use]
    pub fn per_tenant(mut self, column: impl Into<String>) -> Self {
        self.tenant_column = Some(column.into());
        self
    }

    /// Syncs into these tenants only. Without it, into every tenant.
    #[must_use]
    pub fn only_tenants(mut self, tenants: impl IntoIterator<Item = TenantId>) -> Self {
        self.tenants = Some(tenants.into_iter().collect());
        self
    }

    /// Overwrites a row the tenant already had under a synced key, instead of reporting a
    /// conflict. Such a row is still never deleted: the sync did not insert it.
    #[must_use]
    pub fn adopt_existing(mut self) -> Self {
        self.adopt = true;
        self
    }

    /// The most central rows one tenant may get (default 10 000). More than this fails the tenant
    /// and changes nothing.
    #[must_use]
    pub fn max_rows(mut self, rows: usize) -> Self {
        self.max_rows = rows;
        self
    }

    /// The registered name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The key, then the copied columns.
    pub(super) fn all_columns(&self) -> impl Iterator<Item = &Column> {
        std::iter::once(&self.key).chain(&self.columns)
    }

    fn check(&self) -> Result<(), SyncError> {
        let name_ok = !self.name.is_empty()
            && self.name.len() <= 64
            && self
                .name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b":-_".contains(&b));
        if !name_ok {
            return Err(SyncError::InvalidName(self.name.clone()));
        }
        // `tenancy_` tables are the package's own, the sync ledger among them.
        for table in [&self.central_table, &self.tenant_table] {
            if !identifier(table) || table.starts_with("tenancy_") {
                return Err(SyncError::InvalidName(table.clone()));
            }
        }
        let others = self.filters.iter().map(|(column, _)| column);
        if let Some(bad) = self
            .all_columns()
            .map(|column| &column.name)
            .chain(others)
            .chain(&self.tenant_column)
            .find(|name| !identifier(name))
        {
            return Err(SyncError::InvalidName(bad.clone()));
        }
        let mut seen = BTreeSet::new();
        if let Some(twice) = self.all_columns().find(|c| !seen.insert(c.name.as_str())) {
            return Err(SyncError::DuplicateColumn(twice.name.clone()));
        }
        match self.key.kind {
            ColumnType::Text | ColumnType::Integer | ColumnType::Uuid => Ok(()),
            _ => Err(SyncError::KeyType),
        }
    }
}

/// A plain lower-case SQL identifier, safe to quote on every engine.
fn identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 63
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The resources that may be synced. Fill it in a service provider and register it with
/// `app.instance(resources)`.
#[derive(Debug, Clone, Default)]
pub struct SyncResources(BTreeMap<String, Arc<SyncResource>>);

impl SyncResources {
    /// An empty list: every sync is refused.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `resource`.
    ///
    /// # Errors
    ///
    /// [`SyncError`] for an unusable name or column list, or a name used already.
    pub fn register(&mut self, resource: SyncResource) -> Result<&mut Self, SyncError> {
        resource.check()?;
        if self.0.contains_key(&resource.name) {
            return Err(SyncError::DuplicateResource(resource.name));
        }
        self.0.insert(resource.name.clone(), Arc::new(resource));
        Ok(self)
    }

    /// The resource registered as `name`.
    pub fn get(&self, name: &str) -> Option<&Arc<SyncResource>> {
        self.0.get(name)
    }

    /// The registered names, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}
