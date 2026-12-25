//! A job's choices, stored as one query string. They are shown in the audit log, so they never
//! hold a password, a token or another secret.

use crate::admin_console::params;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options(String);

impl Options {
    /// Adds `name=value`. A value is read back trimmed and at most 100 characters long.
    pub(crate) fn with(mut self, name: &'static str, value: &str) -> Self {
        if !self.0.is_empty() {
            self.0.push('&');
        }
        self.0.push_str(name);
        self.0.push('=');
        self.0.push_str(&params::encode(value));
        self
    }

    pub(crate) fn get(&self, name: &str) -> Option<String> {
        params::get(&self.0, name)
    }

    pub(crate) fn flag(&self, name: &str) -> bool {
        self.get(name).as_deref() == Some("1")
    }

    /// Every value of `name`, in order.
    pub(crate) fn all(&self, name: &str) -> Vec<String> {
        self.0
            .split('&')
            .filter_map(|pair| params::get(pair, name))
            .collect()
    }

    pub(crate) fn encode(&self) -> String {
        self.0.clone()
    }

    pub(crate) fn decode(stored: String) -> Self {
        Self(stored)
    }
}
