//! Compositor detection for `noir-compat`.
//!
//! Order: `NOIR_COMPOSITOR` wins when set, then `NIRI_SOCKET`, then
//! `HYPRLAND_INSTANCE_SIGNATURE`, otherwise probe `umbriel workspaces`
//! with a one second limit. Empty values count as unset.

use std::time::Duration;

use crate::backend::{Backend, RealRunner, Runner};

pub const UMBRIEL_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// Why detection refused to pick a backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectError {
    InvalidOverride(String),
}

/// Pick a backend from explicit inputs. `umbriel_ok` says whether
/// `umbriel workspaces` exited 0 inside the probe limit.
pub fn detect_with(
    forced: Option<&str>,
    niri_socket: Option<&str>,
    hypr_signature: Option<&str>,
    umbriel_ok: bool,
) -> Result<Backend, DetectError> {
    if let Some(name) = forced.filter(|value| !value.is_empty()) {
        return match name {
            "umbriel" => Ok(Backend::Umbriel),
            "niri" => Ok(Backend::Niri),
            "hyprland" => Ok(Backend::Hyprland),
            other => Err(DetectError::InvalidOverride(other.to_string())),
        };
    }
    if niri_socket.is_some_and(|value| !value.is_empty()) {
        return Ok(Backend::Niri);
    }
    if hypr_signature.is_some_and(|value| !value.is_empty()) {
        return Ok(Backend::Hyprland);
    }
    if umbriel_ok {
        Ok(Backend::Umbriel)
    } else {
        Ok(Backend::Unknown)
    }
}

/// True when `umbriel workspaces` exits 0 inside the probe limit.
pub fn probe_umbriel(runner: &dyn Runner) -> bool {
    runner
        .status("umbriel", &["workspaces"], UMBRIEL_PROBE_TIMEOUT)
        .is_some_and(|code| code == 0)
}

/// Detect from the process environment, probing Umbriel only when no
/// variable already named a compositor.
pub fn detect_from_env(runner: &dyn Runner) -> Result<Backend, DetectError> {
    let forced = std::env::var("NOIR_COMPOSITOR").ok();
    let niri = std::env::var("NIRI_SOCKET").ok();
    let hypr = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    if forced.as_deref().is_some_and(|value| !value.is_empty())
        || niri.as_deref().is_some_and(|value| !value.is_empty())
        || hypr.as_deref().is_some_and(|value| !value.is_empty())
    {
        return detect_with(forced.as_deref(), niri.as_deref(), hypr.as_deref(), false);
    }
    let umbriel_ok = probe_umbriel(runner);
    detect_with(None, None, None, umbriel_ok)
}

/// The environment-backed entry point used by the CLI.
pub fn detect() -> Result<Backend, DetectError> {
    detect_from_env(&RealRunner)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeRunner {
        code: Option<i32>,
    }

    impl Runner for FakeRunner {
        fn status(&self, _prog: &str, _args: &[&str], _timeout: Duration) -> Option<i32> {
            self.code
        }

        fn output(
            &self,
            _prog: &str,
            _args: &[&str],
            _timeout: Duration,
        ) -> Option<crate::backend::CmdOutput> {
            None
        }

        fn first_line(&self, _prog: &str, _args: &[&str], _timeout: Duration) -> Option<String> {
            None
        }

        fn stream(&self, _prog: &str, _args: &[&str], _emit: &mut dyn FnMut(&str)) -> Option<i32> {
            None
        }
    }

    #[test]
    fn detect_niri_socket_wins_over_hyprland_signature() {
        assert_eq!(
            detect_with(None, Some("/run/niri.sock"), Some("abc123"), true),
            Ok(Backend::Niri)
        );
    }

    #[test]
    fn detect_hyprland_when_only_signature_is_set() {
        assert_eq!(
            detect_with(None, None, Some("abc123"), false),
            Ok(Backend::Hyprland)
        );
    }

    #[test]
    fn detect_umbriel_when_probe_succeeds() {
        assert_eq!(detect_with(None, None, None, true), Ok(Backend::Umbriel));
    }

    #[test]
    fn detect_unknown_when_probe_fails() {
        assert_eq!(detect_with(None, None, None, false), Ok(Backend::Unknown));
    }

    #[test]
    fn detect_forced_override_ignores_everything_else() {
        assert_eq!(
            detect_with(Some("niri"), None, Some("abc123"), true),
            Ok(Backend::Niri)
        );
    }

    #[test]
    fn detect_invalid_override_is_a_usage_error() {
        assert_eq!(
            detect_with(Some("sway"), None, None, true),
            Err(DetectError::InvalidOverride("sway".to_string()))
        );
    }

    #[test]
    fn detect_empty_values_count_as_unset() {
        assert_eq!(
            detect_with(Some(""), Some(""), Some(""), true),
            Ok(Backend::Umbriel)
        );
    }

    #[test]
    fn detect_probe_exit_zero_means_umbriel_answers() {
        let runner = FakeRunner { code: Some(0) };
        assert!(probe_umbriel(&runner));
    }

    #[test]
    fn detect_probe_nonzero_means_no_umbriel() {
        let runner = FakeRunner { code: Some(1) };
        assert!(!probe_umbriel(&runner));
    }

    #[test]
    fn detect_probe_timeout_means_no_umbriel() {
        let runner = FakeRunner { code: None };
        assert!(!probe_umbriel(&runner));
    }

    #[test]
    fn detect_unknown_backend_reports_every_flag_false() {
        let caps = crate::backend::capabilities_for(Backend::Unknown);
        assert_eq!(caps.compositor, "unknown");
        assert!(!caps.corner_radius);
        assert!(!caps.output_position);
        assert!(!caps.workspace_events);
        assert!(!caps.blur_switch);
        assert!(!caps.keybinds);
        assert!(!caps.keybinds_list);
        assert!(!caps.shortcuts_inhibit);
        assert!(!caps.scratchpads);
    }

    #[test]
    fn detect_umbriel_backend_reports_every_flag_true() {
        let caps = crate::backend::capabilities_for(Backend::Umbriel);
        assert_eq!(caps.compositor, "umbriel");
        assert!(caps.corner_radius);
        assert!(caps.output_position);
        assert!(caps.workspace_events);
        assert!(caps.blur_switch);
        assert!(caps.keybinds);
        assert!(caps.keybinds_list);
        assert!(caps.shortcuts_inhibit);
        assert!(caps.scratchpads);
    }

    #[test]
    fn detect_niri_backend_reports_supported_flags_only() {
        let caps = crate::backend::capabilities_for(Backend::Niri);
        assert_eq!(caps.compositor, "niri");
        assert!(!caps.corner_radius);
        assert!(caps.output_position);
        assert!(caps.workspace_events);
        assert!(!caps.blur_switch);
        assert!(caps.keybinds);
        assert!(!caps.keybinds_list);
        assert!(!caps.shortcuts_inhibit);
        assert!(!caps.scratchpads);
    }

    #[test]
    fn detect_hyprland_backend_reports_supported_flags_only() {
        let caps = crate::backend::capabilities_for(Backend::Hyprland);
        assert_eq!(caps.compositor, "hyprland");
        assert!(!caps.corner_radius);
        assert!(caps.output_position);
        assert!(caps.workspace_events);
        assert!(!caps.blur_switch);
        assert!(caps.keybinds);
        assert!(caps.keybinds_list);
        assert!(!caps.shortcuts_inhibit);
        assert!(caps.scratchpads);
    }
}
