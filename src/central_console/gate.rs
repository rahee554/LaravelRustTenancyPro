//! The console's mount gate: a pure function with no framework types (ADR-0011 decision 3).

/// The only `APP_ENV` values that may mount the console. An allowlist: `production` (the
/// framework's default), `staging`, `Production` (parsing is case-sensitive) and any other name
/// are refused.
pub const ALLOWED_ENVS: [&str; 2] = ["local", "testing"];

/// What the provider does with the console.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// `TENANCY_PRO_CONSOLE` is unset or `false`: no route, no state, no error.
    Off,
    /// The console is asked for and allowed: mount its routes behind the guard.
    Mount,
    /// The console is asked for but not allowed: boot fails with this reason.
    Refuse(String),
}

/// Decides whether the console mounts.
///
/// - `env_name` is `APP_ENV` as the framework spells it (`None` when unknown, which is refused).
/// - `flag` is `TENANCY_PRO_CONSOLE`.
/// - `strict` is `TENANCY_PRO_STRICT_MODE`; strict mode refuses the console (owner answer Q1).
///
/// A flag in a disallowed environment is a configuration error, not a silent skip (Q6).
pub fn decide(env_name: Option<&str>, flag: bool, strict: bool) -> Decision {
    if !flag {
        return Decision::Off;
    }
    match env_name {
        Some(name) if ALLOWED_ENVS.contains(&name) => {}
        Some(name) => {
            return Decision::Refuse(format!(
                "TENANCY_PRO_CONSOLE=true is refused: APP_ENV must be exactly `local` or `testing`, not {name:?}"
            ));
        }
        None => {
            return Decision::Refuse(
                "TENANCY_PRO_CONSOLE=true is refused: APP_ENV is unset, which means production"
                    .to_owned(),
            );
        }
    }
    if strict {
        return Decision::Refuse(
            "TENANCY_PRO_CONSOLE=true is refused while TENANCY_PRO_STRICT_MODE=true".to_owned(),
        );
    }
    Decision::Mount
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(decision: &Decision, needle: &str) {
        match decision {
            Decision::Refuse(reason) => assert!(reason.contains(needle), "{reason}"),
            other => panic!("expected a refusal containing {needle:?}, got {other:?}"),
        }
    }

    #[test]
    fn flag_off_is_off_in_every_environment_and_mode() {
        for env in [
            Some("local"),
            Some("testing"),
            Some("production"),
            Some("staging"),
            Some("Production"),
            Some("preview"),
            Some(""),
            None,
        ] {
            for strict in [true, false] {
                assert_eq!(
                    decide(env, false, strict),
                    Decision::Off,
                    "{env:?} {strict}"
                );
            }
        }
    }

    #[test]
    fn flag_on_outside_the_allowlist_is_refused_even_with_strict_off() {
        for env in [
            "production",
            "staging",
            "Production",
            "preview",
            "LOCAL",
            "Testing",
            " local",
            "",
        ] {
            for strict in [true, false] {
                refused(&decide(Some(env), true, strict), "APP_ENV must be exactly");
            }
        }
    }

    #[test]
    fn flag_on_with_env_unset_is_refused() {
        for strict in [true, false] {
            refused(&decide(None, true, strict), "APP_ENV is unset");
        }
    }

    #[test]
    fn flag_on_with_strict_mode_is_refused_in_allowed_environments() {
        for env in ALLOWED_ENVS {
            refused(
                &decide(Some(env), true, true),
                "TENANCY_PRO_STRICT_MODE=true",
            );
        }
    }

    #[test]
    fn flag_on_with_local_or_testing_and_strict_off_mounts() {
        assert_eq!(decide(Some("local"), true, false), Decision::Mount);
        assert_eq!(decide(Some("testing"), true, false), Decision::Mount);
    }

    #[test]
    fn a_refused_environment_name_is_quoted_not_echoed_raw() {
        refused(&decide(Some("x\ny"), true, false), "\"x\\ny\"");
    }
}
