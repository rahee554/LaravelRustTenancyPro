//! The order of the Databases list and what its figures add up to. Nothing here reads a
//! database.

use std::collections::BTreeMap;

use super::size_words;
use crate::admin_console::params;
use crate::admin_console::sizes::change;
use crate::admin_console::store::sizes::Latest;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Sort {
    #[default]
    Size,
    Growth,
    Name,
    Measured,
}

impl Sort {
    pub(super) const ALL: [(Self, &'static str, &'static str); 4] = [
        (Self::Size, "size", "size"),
        (Self::Growth, "growth", "growth over 7 days"),
        (Self::Name, "name", "tenant"),
        (Self::Measured, "measured", "oldest figure"),
    ];

    /// Anything outside the list is by size.
    pub(super) fn of(query: &str) -> Self {
        let asked = params::get(query, "sort");
        Self::ALL
            .iter()
            .find(|(_, name, _)| asked.as_deref() == Some(*name))
            .map_or(Self::Size, |(sort, ..)| *sort)
    }
}

/// What the stored figures add up to. Shared and unmeasured tenants are counted, never added.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Totals {
    pub(super) bytes: i64,
    pub(super) measured: u64,
    pub(super) unmeasured: u64,
    pub(super) shared: u64,
    pub(super) failed: u64,
    pub(super) engines: BTreeMap<&'static str, (u64, i64)>,
}

pub(super) fn totals(tenants: &[(String, Option<Latest>)]) -> Totals {
    let mut sum = Totals::default();
    for (_, row) in tenants {
        let Some(row) = row else {
            sum.unmeasured += 1;
            continue;
        };
        sum.failed += u64::from(row.problem.is_some());
        match row.total {
            _ if row.is_shared() => sum.shared += 1,
            Some(bytes) => {
                sum.measured += 1;
                sum.bytes = sum.bytes.saturating_add(bytes);
                let engine = size_words::engine(row.engine.as_deref());
                let of = sum.engines.entry(engine).or_default();
                of.0 += 1;
                of.1 = of.1.saturating_add(bytes);
            }
            None => sum.unmeasured += 1,
        }
    }
    sum
}

/// `tenants` arrive by id; equal keys keep that order.
pub(super) fn order(tenants: &mut [(String, Option<Latest>)], sort: Sort) {
    let total = |row: &Option<Latest>| row.as_ref().and_then(|r| r.total);
    let week = |row: &Option<Latest>| row.as_ref().and_then(|r| change::growth(r.total, r.week));
    let taken = |row: &Option<Latest>| row.as_ref().and_then(|r| r.taken_at);
    match sort {
        Sort::Size => tenants.sort_by(|a, b| change::largest_first(total(&a.1), total(&b.1))),
        Sort::Growth => tenants.sort_by(|a, b| change::largest_first(week(&a.1), week(&b.1))),
        // Never measured comes first here: it is the oldest there is.
        Sort::Measured => tenants.sort_by_key(|(_, row)| taken(row)),
        Sort::Name => tenants.sort_by(|a, b| a.0.cmp(&b.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin_console::sizes::change::Point;

    fn tenant(id: &str, total: Option<i64>, week: Option<i64>) -> (String, Option<Latest>) {
        let row = Latest {
            total,
            taken_at: total.map(|_| 10),
            week: Point::of(week, Some(1)),
            ..Latest::default()
        };
        (id.to_owned(), Some(row))
    }

    fn ids(tenants: &[(String, Option<Latest>)]) -> Vec<&str> {
        tenants.iter().map(|(id, _)| id.as_str()).collect()
    }

    #[test]
    fn a_sort_outside_the_list_is_by_size() {
        assert_eq!(Sort::of("sort=growth"), Sort::Growth);
        for other in ["", "sort=", "sort=Growth", "sort=total_bytes%3Bdrop"] {
            assert_eq!(Sort::of(other), Sort::Size, "{other}");
        }
    }

    #[test]
    fn orders_put_the_unknown_last_and_shrinking_below_growing() {
        let mut all = vec![
            tenant("a", Some(10), None),
            tenant("b", Some(5), Some(9)),
            tenant("c", Some(30), Some(10)),
            ("d".to_owned(), None),
        ];
        order(&mut all, Sort::Size);
        assert_eq!(ids(&all), ["c", "a", "b", "d"]);
        order(&mut all, Sort::Growth);
        assert_eq!(ids(&all), ["c", "b", "a", "d"]);
        order(&mut all, Sort::Measured);
        assert_eq!(ids(&all)[0], "d");
    }

    #[test]
    fn totals_add_only_own_databases_and_do_not_overflow() {
        let shared = Latest {
            engine: Some("shared".to_owned()),
            ..Latest::default()
        };
        let all = vec![
            tenant("a", Some(i64::MAX), None),
            tenant("b", Some(5), None),
            tenant("c", Some(0), None),
            ("d".to_owned(), Some(shared)),
            ("e".to_owned(), None),
        ];
        let sum = totals(&all);
        assert_eq!(sum.bytes, i64::MAX);
        assert_eq!((sum.measured, sum.shared, sum.unmeasured), (3, 1, 1));
    }
}
