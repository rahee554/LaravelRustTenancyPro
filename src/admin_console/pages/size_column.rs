//! The Size column of the tenants list, and sorting by it. Only stored values are read.

use std::collections::HashMap;

use laravel::db::Connection;

use super::parts;
use super::size_words;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::registry::{self, PER_PAGE, TenantRow};
use crate::admin_console::routes::PREFIX;
use crate::admin_console::sizes::{change, settings};
use crate::admin_console::store::sizes::{self as store, Latest};

/// How the list is ordered. Anything else in the address means by id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Order {
    #[default]
    Id,
    Largest,
    Smallest,
}

impl Order {
    pub(super) fn of(query: &str) -> Self {
        match params::get(query, "sort").as_deref() {
            Some("size") => Self::Largest,
            Some("size-asc") => Self::Smallest,
            _ => Self::Id,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Largest => "size",
            Self::Smallest => "size-asc",
        }
    }
}

/// One page of the matching tenants in this order, and how many match.
pub(super) async fn page(
    conn: &Connection,
    search: Option<&str>,
    number: u64,
    order: Order,
) -> laravel::Result<(Vec<TenantRow>, u64)> {
    if order == Order::Id {
        return registry::page(conn, search, number).await;
    }
    let mut tenants = registry::matching(conn, search).await?;
    let sizes = store::all(conn).await?;
    let of = |tenant: &TenantRow| sizes.get(&tenant.id).and_then(|row| row.total);
    // Stable: equal sizes stay in the order of their ids.
    tenants.sort_by(|a, b| match order {
        Order::Smallest => change::smallest_first(of(a), of(b)),
        _ => change::largest_first(of(a), of(b)),
    });
    let total = tenants.len() as u64;
    let before =
        usize::try_from(number.saturating_sub(1).saturating_mul(PER_PAGE)).unwrap_or(usize::MAX);
    let tenants = tenants
        .into_iter()
        .skip(before)
        .take(usize::try_from(PER_PAGE).unwrap_or(usize::MAX))
        .collect();
    Ok((tenants, total))
}

/// The stored sizes and the warning limit.
pub(super) struct Sizes {
    rows: HashMap<String, Latest>,
    warn_mb: u64,
}

pub(super) async fn load(conn: &Connection) -> laravel::Result<Sizes> {
    Ok(Sizes {
        rows: store::all(conn).await?,
        warn_mb: settings::current().warn_mb,
    })
}

impl Sizes {
    pub(super) fn cell(&self, id: &str) -> Html {
        let Some(row) = self.rows.get(id) else {
            return parts::quiet("not measured");
        };
        if row.is_shared() {
            return parts::quiet("shared database");
        }
        let mut cell = match row.total {
            Some(total) => parts::text(&size_words::size(Some(total), row.engine.as_deref())),
            None => parts::quiet("not measured"),
        };
        if change::over(row.total, self.warn_mb) {
            cell = cell.raw("<br><strong>over the warning limit</strong>");
        }
        if row.problem.is_some() {
            cell = cell
                .raw("<br>")
                .part(parts::quiet("last try failed; older figure"));
        }
        cell
    }
}

fn address(order: Order, search: Option<&str>, number: u64) -> Html {
    let mut query = format!("?sort={}&page={number}", order.name());
    if let Some(search) = search {
        query.push_str("&q=");
        query.push_str(&params::encode(search));
    }
    Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .raw("/tenants")
        .text(&query)
        .raw("\">")
}

/// The choice of order, keeping the search.
pub(super) fn choices(order: Order, search: Option<&str>) -> Html {
    let mut html = Html::default().raw("<p>Order by: ");
    for (choice, label) in [
        (Order::Id, "id"),
        (Order::Largest, "size, largest first"),
        (Order::Smallest, "size, smallest first"),
    ] {
        html = if choice == order {
            html.raw("<strong>").raw(label).raw("</strong> ")
        } else {
            html.part(address(choice, search, 1))
                .raw(label)
                .raw("</a> ")
        };
    }
    html.raw("</p>")
}

/// Previous and next, keeping the search and the order.
pub(super) fn pager(order: Order, search: Option<&str>, number: u64, total: u64) -> Html {
    if order == Order::Id {
        return parts::pager("tenants", search, number, total, PER_PAGE);
    }
    let pages = total.div_ceil(PER_PAGE).max(1);
    if pages == 1 {
        return Html::default();
    }
    let mut html = Html::default().raw("<nav class=\"pager\" aria-label=\"Pages\">");
    if number > 1 {
        let previous = number.min(pages + 1) - 1;
        html = html
            .part(address(order, search, previous))
            .raw("Previous</a>");
    }
    html = html
        .raw("<span>Page ")
        .text(&number.to_string())
        .raw(" of ")
        .text(&pages.to_string())
        .raw("</span>");
    if number < pages {
        html = html
            .part(address(order, search, number + 1))
            .raw("Next</a>");
    }
    html.raw("</nav>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_orders_are_taken() {
        assert_eq!(Order::of("sort=size"), Order::Largest);
        assert_eq!(Order::of("sort=size-asc"), Order::Smallest);
        for other in [
            "",
            "sort=",
            "sort=SIZE",
            "sort=id%20desc",
            "sort=%3Cscript%3E",
        ] {
            assert_eq!(Order::of(other), Order::Id, "{other}");
        }
    }
}
