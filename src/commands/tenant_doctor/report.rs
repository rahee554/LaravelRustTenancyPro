//! What `tenant:doctor` found, as text or JSON.

use serde_json::json;

/// How bad one finding is. Only [`Level::Fail`] makes the command exit non-zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    Ok,
    Warn,
    Fail,
    /// Not checked, and why.
    Skip,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
            Self::Skip => "skip",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Finding {
    pub(super) level: Level,
    /// `settings`, `wiring`, `central`, `server`, `folders`, `tools` or `tenant <id>`.
    pub(super) area: String,
    pub(super) message: String,
    pub(super) fix: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct Report {
    pub(super) findings: Vec<Finding>,
}

impl Report {
    fn push(&mut self, level: Level, area: &str, message: String, fix: Option<String>) {
        self.findings.push(Finding {
            level,
            area: area.to_owned(),
            message,
            fix,
        });
    }

    pub(super) fn ok(&mut self, area: &str, message: impl Into<String>) {
        self.push(Level::Ok, area, message.into(), None);
    }

    pub(super) fn skip(&mut self, area: &str, message: impl Into<String>) {
        self.push(Level::Skip, area, message.into(), None);
    }

    pub(super) fn warn(&mut self, area: &str, message: impl Into<String>, fix: impl Into<String>) {
        self.push(Level::Warn, area, message.into(), Some(fix.into()));
    }

    pub(super) fn fail(&mut self, area: &str, message: impl Into<String>, fix: impl Into<String>) {
        self.push(Level::Fail, area, message.into(), Some(fix.into()));
    }

    fn count(&self, level: Level) -> usize {
        self.findings.iter().filter(|f| f.level == level).count()
    }

    pub(super) fn failed(&self) -> bool {
        self.count(Level::Fail) > 0
    }

    pub(super) fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for f in &self.findings {
            let level = match f.level {
                Level::Fail => "FAIL",
                other => other.name(),
            };
            lines.push(format!("{level:<4}  {}: {}", f.area, f.message));
            if let Some(fix) = &f.fix {
                lines.push(format!("      fix: {fix}"));
            }
        }
        lines.push(format!(
            "tenant:doctor: {} failed, {} warning(s)",
            self.count(Level::Fail),
            self.count(Level::Warn)
        ));
        lines
    }

    /// `{"healthy":bool,"checks":[{"status","area","message","fix"}]}` on one line.
    pub(super) fn json(&self) -> String {
        let checks: Vec<_> = self
            .findings
            .iter()
            .map(|f| {
                json!({
                    "status": f.level.name(),
                    "area": f.area,
                    "message": f.message,
                    "fix": f.fix,
                })
            })
            .collect();
        json!({ "healthy": !self.failed(), "checks": checks }).to_string()
    }
}
