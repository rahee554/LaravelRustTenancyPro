//! Links to a tenant's own site, for every page that shows a domain.

use super::parts;
use crate::admin_console::html::Html;
use crate::admin_console::tenant_domains;
use crate::domain::Domain;
use crate::ops::admin::DomainSet;
use crate::tenant::TenantId;
use crate::urls::{AppUrl, DomainRules};

/// What turns a stored domain into an address: the rules a domain must pass, and `APP_URL`'s
/// scheme and port.
pub(super) struct SiteLinks {
    rules: DomainRules,
    app: AppUrl,
}

impl SiteLinks {
    pub(super) async fn load() -> laravel::Result<Self> {
        Ok(Self {
            rules: tenant_domains::rules().await?,
            app: AppUrl::parse(&laravel::config().app.url),
        })
    }

    /// One stored domain: a link that opens in a new tab, or plain text when it is not a domain
    /// this tenant may use. The address is built from the parsed domain, never from the text.
    pub(super) fn one(&self, id: &str, stored: &str) -> Html {
        let host = TenantId::new(id).ok().and_then(|id| {
            let set = DomainSet {
                all: vec![stored.to_owned()],
                primary: None,
            };
            self.rules.hosts(&id, &set).into_iter().next()
        });
        match host {
            Some(host) => self.link(&host, stored),
            None => parts::text(stored),
        }
    }

    /// The first `most` of a tenant's domains and how many are left out. Without a stored one, the
    /// host its links use below the base domain, if there is a base domain.
    pub(super) fn some(&self, id: &str, stored: &[String], most: usize) -> (Html, usize) {
        if stored.is_empty() {
            let none = DomainSet {
                all: Vec::new(),
                primary: None,
            };
            let host = TenantId::new(id)
                .ok()
                .and_then(|id| self.rules.url_host(&id, &none).ok());
            let html = host.map_or_else(
                || parts::quiet("None"),
                |host| self.link(&host, host.as_str()),
            );
            return (html, 0);
        }
        let mut html = Html::default();
        for (n, domain) in stored.iter().take(most).enumerate() {
            if n > 0 {
                html = html.raw("<br>");
            }
            html = html.part(self.one(id, domain));
        }
        (html, stored.len().saturating_sub(most))
    }

    fn link(&self, host: &Domain, words: &str) -> Html {
        Html::default()
            .raw("<a href=\"")
            .text(&self.app.origin(host, self.app.https))
            .raw("/\" target=\"_blank\" rel=\"noopener noreferrer\">")
            .text(words)
            .raw("<span class=\"sr\"> (opens in a new tab)</span></a>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CentralDomains;

    fn links(url: &str, base: &[&str]) -> SiteLinks {
        let central = CentralDomains::parse(["admin.test"]).expect("valid domains");
        let base = base.iter().map(|b| Domain::parse(b).expect("a domain"));
        SiteLinks {
            rules: DomainRules::new(central, base.collect()),
            app: AppUrl::parse(url),
        }
    }

    #[test]
    fn a_link_has_the_applications_scheme_and_port() {
        for (url, address) in [
            (
                "http://localhost:8123",
                "href=\"http://acme.localhost:8123/\"",
            ),
            (
                "https://app.example.com",
                "href=\"https://acme.localhost/\"",
            ),
        ] {
            let html = links(url, &[]).one("acme", "acme.localhost").into_string();
            assert!(html.contains(address), "{html}");
            assert!(html.contains("target=\"_blank\" rel=\"noopener noreferrer\""));
            assert!(html.contains("opens in a new tab"));
        }
    }

    #[test]
    fn what_is_no_domain_of_the_tenant_stays_text() {
        let links = links("https://app.example.com", &["shops.test"]);
        for text in [
            "javascript:alert(1)",
            "\"><script>a()</script>",
            "a.test/\" onclick=\"b()",
            "user@evil.test/x",
            "admin.test",
            "other.shops.test",
            "",
        ] {
            let html = links.one("acme", text).into_string();
            assert!(!html.contains("<a ") && !html.contains("<script"), "{html}");
        }
    }

    #[test]
    fn the_rest_is_counted_and_a_base_domain_fills_in() {
        let stored = ["a.test", "b.test", "c.test", "d.test"].map(str::to_owned);
        let (html, left) = links("https://x.test", &[]).some("acme", &stored, 2);
        let html = html.into_string();
        assert_eq!((html.matches("<a ").count(), left), (2, 2), "{html}");
        let (html, _) = links("https://x.test", &["shops.test"]).some("acme", &[], 2);
        assert!(html.into_string().contains("https://acme.shops.test/"));
        let (html, _) = links("https://x.test", &[]).some("acme", &[], 2);
        assert!(!html.into_string().contains("<a "));
    }
}
