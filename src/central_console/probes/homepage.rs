//! The tenant homepage (`site::serve_homepage_for`). A tenant without a site profile must get the
//! canonical 404, the same bytes as an unknown host. Which tenants have one here is a fixed rule
//! on the id, so both answers are tested on any set of tenants: those whose id ends in an odd
//! character code (`tenant1`, `tenant3`, `mysql1`).

use laravel::http::{Request, Response};

use crate::central_console::state::tenant_of;
use crate::site::{MemorySiteSource, SiteProfile, serve_homepage_for};

/// Whether this probe gives the tenant a homepage.
pub(super) fn has_homepage(id: &str) -> bool {
    id.bytes().last().is_some_and(|byte| byte % 2 == 1)
}

/// The homepage title of a tenant, which the console looks for (and for no one else's).
pub(in crate::central_console) fn title_of(id: &str) -> Option<String> {
    has_homepage(id).then(|| format!("{id} home"))
}

/// `GET /probe/homepage`.
pub(super) async fn show(request: Request) -> laravel::Result<Response> {
    let context = tenant_of(&request)?;
    let tenant = &context.tenant().id;
    let mut source = MemorySiteSource::new();
    if let Some(title) = title_of(tenant.as_str()) {
        let about = format!("This is the homepage of {tenant}, served from its own site profile.");
        let profile = SiteProfile::new(&title, "#1f6feb", "#ffffff")
            .and_then(|profile| profile.with_section("About", &about))
            .map_err(|e| laravel::Error::msg(e.to_string()))?;
        source.insert(tenant.clone(), profile);
    }
    Ok(Response::from(serve_homepage_for(&source, Some(context))))
}

#[cfg(test)]
mod tests {
    use super::title_of;

    #[test]
    fn the_rule_gives_both_kinds() {
        assert_eq!(title_of("tenant1").as_deref(), Some("tenant1 home"));
        assert_eq!(title_of("tenant2"), None);
        assert!(title_of("mysql1").is_some() && title_of("tenant10").is_none());
    }
}
