//! Creating a tenant from the console: what was typed, its checks, and the job that runs the
//! shared `ops::new_tenant`. No password is asked for, stored or shown: the server makes the
//! tenant's own as `tenant:create` does.

pub(crate) mod checks;
pub(crate) mod run;
pub(crate) mod servers;

use super::jobs::Options;

/// Longest name and domain typed here, in characters: a job reads back no more of a value.
pub(crate) const LONGEST: usize = 100;

/// What the form holds. Nothing in it is secret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Typed {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) domain: String,
    /// A registered server's name; empty for the application's default.
    pub(crate) server: String,
    /// The key of its type; empty for none.
    pub(crate) tenant_type: String,
    /// The ticked modules; `None` when the form offered none.
    pub(crate) modules: Option<Vec<String>>,
    /// Whether its homepage starts on.
    pub(crate) homepage: bool,
}

impl Typed {
    pub(crate) fn options(&self) -> Options {
        let mut options = self.fields();
        if let Some(modules) = &self.modules {
            options = options.with("modules", "1");
            for module in modules {
                options = options.with("m", module);
            }
        }
        options
    }

    fn fields(&self) -> Options {
        Options::default()
            .with("domain", &self.domain)
            .with("name", &self.name)
            .with("server", &self.server)
            .with("type", &self.tenant_type)
            .with("homepage", if self.homepage { "1" } else { "0" })
    }

    /// What the job for the tenant `id` was given.
    pub(crate) fn of(id: &str, options: &Options) -> Self {
        let get = |name| options.get(name).unwrap_or_default();
        Self {
            id: id.to_owned(),
            name: get("name"),
            domain: get("domain"),
            server: get("server"),
            tenant_type: get("type"),
            modules: options.flag("modules").then(|| options.all("m")),
            homepage: options.flag("homepage"),
        }
    }

    pub(crate) fn tenant_type(&self) -> Option<&str> {
        (!self.tenant_type.is_empty()).then_some(self.tenant_type.as_str())
    }

    pub(crate) fn server(&self) -> Option<&str> {
        (!self.server.is_empty()).then_some(self.server.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value cut on the way would create a tenant with another domain than the one typed.
    #[test]
    fn a_job_gets_back_exactly_what_was_typed() {
        for text in ["é".repeat(LONGEST), "a&domain=b%26 <c>+?".to_owned()] {
            let typed = Typed {
                id: "acme".to_owned(),
                name: text,
                domain: format!("{}.example.com", "a".repeat(60)),
                server: String::new(),
                tenant_type: "t".repeat(64),
                modules: Some(vec!["stock".to_owned(), "a".repeat(64)]),
                homepage: true,
            };
            assert_eq!(Typed::of("acme", &typed.options()), typed);
        }
    }
}
