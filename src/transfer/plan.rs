//! Which table goes where: every table and column must be on both sides.

use super::catalog::{Catalog, Table};
use super::encode::ColumnPair;
use super::error::{TransferResult, refused};
use super::family::{Column, Family, Route};

/// One table that is copied. `read`, `write` and `pairs` have the same columns in the same order.
#[derive(Debug, Clone)]
pub(crate) struct TablePlan {
    pub(crate) source: Table,
    pub(crate) target: Table,
    pub(crate) read: Vec<Column>,
    pub(crate) write: Vec<Column>,
    pub(crate) pairs: Vec<ColumnPair>,
}

impl TablePlan {
    pub(crate) fn name(&self) -> &str {
        &self.target.name
    }
}

/// Compares the two catalogs both ways. A table of `skip` is left as the migrations made it.
pub(crate) fn plan(
    route: Route,
    source: &Catalog,
    target: &Catalog,
    skip: &[String],
) -> TransferResult<Vec<TablePlan>> {
    let only = |name: &str, side: &str| {
        refused(format!(
            "table {name:?} is only in the {side} database; the tenant's migrations and its \
             database do not agree (leave the table out with --skip-table={name})"
        ))
    };
    if let Some(extra) = target
        .tables
        .iter()
        .find(|table| source.table(&table.name).is_none() && !skip.contains(&table.name))
    {
        return Err(only(&extra.name, "new"));
    }
    let mut plans = Vec::new();
    for table in source.tables.iter().filter(|t| !skip.contains(&t.name)) {
        let other = target
            .table(&table.name)
            .ok_or_else(|| only(&table.name, "current"))?;
        plans.push(table_plan(route, table, other)?);
    }
    Ok(plans)
}

fn table_plan(route: Route, source: &Table, target: &Table) -> TransferResult<TablePlan> {
    let name = &source.name;
    let wrong =
        |column: &str, what: &str| refused(format!("table {name:?}, column {column:?}: {what}"));
    if let Some(extra) = target
        .columns
        .iter()
        .find(|column| !source.columns.iter().any(|c| c.name == column.name))
    {
        return Err(wrong(&extra.name, "it is only in the new database"));
    }
    let (mut read, mut write, mut pairs) = (Vec::new(), Vec::new(), Vec::new());
    for column in &source.columns {
        let other = target
            .columns
            .iter()
            .find(|c| c.name == column.name)
            .ok_or_else(|| wrong(&column.name, "it is only in the current database"))?;
        if column.generated && other.generated {
            continue;
        }
        let pair = ColumnPair::new(route, column, other)
            .map_err(|problem| wrong(&column.name, &problem.to_string()))?;
        read.push(column.clone());
        write.push(other.clone());
        pairs.push(pair);
    }
    if pairs.is_empty() {
        return Err(refused(format!("table {name:?} has no column to copy")));
    }
    Ok(TablePlan {
        source: source.clone(),
        target: target.clone(),
        read,
        write,
        pairs,
    })
}

/// The widest target the source's columns can have on `route.to`: what does not fit it fits no
/// target. Used before a new database exists, so before its real columns are known.
pub(crate) fn widest(route: Route, source: &Catalog) -> Catalog {
    let mut target = source.clone();
    target.engine = route.to;
    target.problems.clear();
    for column in target.tables.iter_mut().flat_map(|t| &mut t.columns) {
        column.family = match column.family {
            Family::Integer { unsigned, .. } => Family::Integer { bytes: 8, unsigned },
            Family::Decimal { .. } => Family::Decimal { limit: None },
            Family::Float { .. } => Family::Float { bytes: 8 },
            Family::Time { .. } => Family::Time { digits: 6 },
            Family::DateTime { .. } => Family::DateTime { digits: 6 },
            Family::Timestamp { .. } => Family::Timestamp { digits: 6 },
            Family::Binary { .. } => Family::Binary {
                max: None,
                fixed: false,
            },
            Family::Text { .. } | Family::Char { .. } => Family::Text { max: None },
            same
            @ (Family::Boolean | Family::Date | Family::Json | Family::Enum | Family::Uuid) => same,
        };
    }
    target
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::ConnectionEngine as E;

    fn catalog(engine: E, tables: &[(&str, &[(&str, bool)])]) -> Catalog {
        let table = |(name, columns): &(&str, &[(&str, bool)])| Table {
            name: (*name).to_owned(),
            columns: columns
                .iter()
                .map(|(name, generated)| Column {
                    name: (*name).to_owned(),
                    family: Family::Text { max: None },
                    nullable: true,
                    generated: *generated,
                })
                .collect(),
            counter: None,
            identity: false,
            foreign_keys: Vec::new(),
        };
        Catalog {
            engine,
            tables: tables.iter().map(table).collect(),
            problems: Vec::new(),
            notes: Vec::new(),
        }
    }

    const ROUTE: Route = Route {
        from: E::Sqlite,
        to: E::MySql,
    };

    #[test]
    fn a_table_or_column_on_one_side_only_is_refused() {
        let both = catalog(E::Sqlite, &[("a", &[("x", false)])]);
        let more = catalog(E::MySql, &[("a", &[("x", false)]), ("b", &[("x", false)])]);
        let wide = catalog(E::MySql, &[("a", &[("x", false), ("y", false)])]);
        assert_eq!(plan(ROUTE, &both, &both, &[]).unwrap().len(), 1);
        for (from, to) in [
            (&both, &more),
            (&more, &both),
            (&both, &wide),
            (&wide, &both),
        ] {
            assert!(plan(ROUTE, from, to, &[]).is_err());
        }
        let skip = ["b".to_owned()];
        assert!(plan(ROUTE, &both, &more, &skip).is_ok());
        assert!(plan(ROUTE, &more, &both, &skip).is_ok());
    }

    #[test]
    fn a_column_generated_on_both_sides_is_left_out_and_on_one_side_is_refused() {
        let generated = catalog(E::Sqlite, &[("a", &[("x", false), ("y", true)])]);
        let plain = catalog(E::MySql, &[("a", &[("x", false), ("y", false)])]);
        let plans = plan(ROUTE, &generated, &generated, &[]).unwrap();
        assert_eq!(plans[0].read.len(), 1);
        assert!(plan(ROUTE, &generated, &plain, &[]).is_err());
        assert!(plan(ROUTE, &plain, &generated, &[]).is_err());
    }
}
