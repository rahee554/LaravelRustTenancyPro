//! The links of the console: its sections, and the tabs of one tenant.
//!
//! A link is shown when the route table has its page and the role may open it. A slice that adds a
//! page listed here therefore adds its route and nothing else.

use laravel::http::Method;

use super::html::Html;
use super::params;
use super::role::AdminRole;
use super::routes::{self, Access, AdminRoute, PREFIX};

/// Path and label, in the order shown.
const SECTIONS: [(&str, &str); 10] = [
    ("tenants", "Tenants"),
    ("modules", "Modules"),
    ("migrations", "Migrations"),
    ("backups", "Backups"),
    ("deletions", "Deletions"),
    ("databases", "Databases"),
    ("errors", "Errors"),
    ("jobs", "Jobs"),
    ("tests", "Tests"),
    ("audit", "Audit"),
];

/// What the path of a tenant's page ends with, and its label.
const TABS: [(&str, &str); 6] = [
    ("", "Overview"),
    ("/database", "Database"),
    ("/modules", "Modules"),
    ("/homepage", "Homepage"),
    ("/backups", "Backups"),
    ("/errors", "Errors"),
];

/// The pattern of a tenant's first page; the others begin with it.
const TENANT: &str = "/tenants/{id}";

/// The page at `path` below the prefix, when there is one and this role may open it.
fn page(path: &str, role: AdminRole) -> Option<&'static AdminRoute> {
    let (entry, _) = routes::find(&Method::GET, &format!("{PREFIX}{path}"))?;
    match entry.access {
        Access::Session(least) if role >= least => Some(entry),
        _ => None,
    }
}

/// `current` is the value of `aria-current`.
fn link(path: &str, label: &'static str, current: Option<&'static str>) -> Html {
    let mut html = Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .text(path)
        .raw("\"");
    if let Some(current) = current {
        html = html.raw(" aria-current=\"").raw(current).raw("\"");
    }
    html.raw(">").raw(label).raw("</a>")
}

/// Whether `path` is where the viewer is. `section` is `jobs` on the page of that name and `jobs/`
/// on one below it.
fn current(path: &str, section: &str) -> Option<&'static str> {
    match section.strip_prefix(path)? {
        "" => Some("page"),
        rest if rest.starts_with('/') => Some("true"),
        _ => None,
    }
}

fn section_link(name: &str, label: &'static str, role: AdminRole, section: &str) -> Html {
    let path = format!("/{name}");
    match page(&path, role) {
        Some(_) => link(&path, label, current(name, section)),
        None => Html::default(),
    }
}

/// The links to the sections this role may open.
pub(crate) fn sections(role: AdminRole, section: &str) -> Html {
    let mut html = Html::default().raw("<nav aria-label=\"Sections\">");
    for (name, label) in SECTIONS {
        html = html.part(section_link(name, label, role, section));
    }
    html.raw("</nav>")
}

/// The link beside the sign-out button, for owners.
pub(crate) fn sessions(role: AdminRole, section: &str) -> Html {
    section_link("sessions", "Sessions", role, section)
}

/// The id of the tenant whose page this is, if `pattern` is one of a tenant's.
pub(crate) fn tenant<'a>(pattern: &str, param: Option<&'a str>) -> Option<&'a str> {
    let rest = pattern.strip_prefix(TENANT)?;
    param.filter(|_| rest.is_empty() || rest.starts_with('/'))
}

/// The tabs of the tenant `id`; `pattern` is that of the page shown.
pub(crate) fn tabs(role: AdminRole, id: &str, pattern: &str) -> Html {
    let mut html = Html::default().raw("<nav class=\"tabs\" aria-label=\"This tenant\">");
    for (end, label) in TABS {
        let path = format!("/tenants/{}{end}", params::encode(id));
        let own = format!("{TENANT}{end}");
        if page(&path, role).is_some_and(|entry| entry.pattern == own) {
            html = html.part(link(&path, label, (own == pattern).then_some("page")));
        }
    }
    html.raw("</nav>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_sees_only_the_sections_it_may_open() {
        let viewer = sections(AdminRole::Viewer, "tenants").into_string();
        let owner = sections(AdminRole::Owner, "tenants").into_string();
        for name in ["tenants", "migrations", "backups", "jobs"] {
            let link = format!("href=\"{PREFIX}/{name}\"");
            assert!(viewer.contains(&link) && owner.contains(&link), "{name}");
        }
        assert!(owner.contains("/audit\"") && !viewer.contains("/audit\""));
        assert!(!sessions(AdminRole::Owner, "").into_string().is_empty());
        assert!(sessions(AdminRole::Operator, "").into_string().is_empty());
    }

    /// Every link leads to a page of the table, so none can end at "not found".
    #[test]
    fn no_link_leads_nowhere() {
        let html = sections(AdminRole::Owner, "")
            .part(sessions(AdminRole::Owner, ""))
            .part(tabs(AdminRole::Owner, "acme", TENANT))
            .into_string();
        let mut links = 0;
        for piece in html.split("href=\"").skip(1) {
            let path = piece.split('"').next().unwrap_or_default();
            assert!(routes::find(&Method::GET, path).is_some(), "{path}");
            links += 1;
        }
        assert!(links >= 9, "{html}");
    }

    #[test]
    fn exactly_one_section_and_one_tab_are_current() {
        let html = sections(AdminRole::Owner, "jobs/").into_string();
        assert_eq!(html.matches("aria-current").count(), 1);
        assert!(html.contains("/jobs\" aria-current=\"true\""), "{html}");
        // A section whose name begins with another's is not that one.
        assert_eq!(current("test", "tests"), None);

        let pattern = "/tenants/{id}/backups";
        let html = tabs(AdminRole::Viewer, "acme", pattern).into_string();
        assert_eq!(html.matches("aria-current").count(), 1);
        let here = format!("{PREFIX}/tenants/acme/backups\" aria-current=\"page\"");
        assert!(html.contains(&here), "{html}");
    }

    #[test]
    fn only_a_tenants_pages_have_tabs() {
        assert_eq!(tenant("/tenants/{id}/name", Some("acme")), Some("acme"));
        assert_eq!(tenant("/tenants/new", None), None);
        assert_eq!(tenant("/jobs/{job}", Some("x")), None);
    }
}
