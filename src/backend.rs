//! Shared compositor backends for `noir-compat`.
//!
//! Every adapter speaks to its compositor CLI through [`Runner`] so tests
//! can replay fixtures without a compositor. Exit codes are stable:
//! `0` ok, `2` usage, `3` unsupported, `4` compositor unreachable.

use std::time::Duration;

pub const EXIT_OK: i32 = 0;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_UNREACHABLE: i32 = 4;

/// Which compositor answers, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Umbriel,
    Niri,
    Hyprland,
    Unknown,
}

impl Backend {
    pub fn name(&self) -> &'static str {
        match self {
            Backend::Umbriel => "umbriel",
            Backend::Niri => "niri",
            Backend::Hyprland => "hyprland",
            Backend::Unknown => "unknown",
        }
    }
}

/// One process run with a fixed argument list, never through a shell.
/// Returns the exit code, or `None` when the spawn, wait or limit fails.
pub trait Runner {
    fn status(&self, prog: &str, args: &[&str], timeout: Duration) -> Option<i32>;
}

/// The real [`Runner`]: spawns the child, polls it and kills it past the limit.
pub struct RealRunner;

impl Runner for RealRunner {
    fn status(&self, prog: &str, args: &[&str], timeout: Duration) -> Option<i32> {
        let mut child = std::process::Command::new(prog)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let start = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
    }
}

/// The feature flags `capabilities` reports for one backend.
///
/// Umbriel supports everything. Niri and Hyprland support output moves and
/// workspace events plus writing the generated keybind file (both configs
/// have an include directive); only Hyprland can also list live binds
/// (`hyprctl -j binds`), so Niri reports `keybinds_list` false.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Capabilities {
    pub compositor: &'static str,
    pub corner_radius: bool,
    pub output_position: bool,
    pub workspace_events: bool,
    pub blur_switch: bool,
    pub keybinds: bool,
    pub keybinds_list: bool,
    pub shortcuts_inhibit: bool,
}

pub fn capabilities_for(backend: Backend) -> Capabilities {
    match backend {
        Backend::Umbriel => Capabilities {
            compositor: "umbriel",
            corner_radius: true,
            output_position: true,
            workspace_events: true,
            blur_switch: true,
            keybinds: true,
            keybinds_list: true,
            shortcuts_inhibit: true,
        },
        Backend::Niri => Capabilities {
            compositor: "niri",
            corner_radius: false,
            output_position: true,
            workspace_events: true,
            blur_switch: false,
            keybinds: true,
            keybinds_list: false,
            shortcuts_inhibit: false,
        },
        Backend::Hyprland => Capabilities {
            compositor: "hyprland",
            corner_radius: false,
            output_position: true,
            workspace_events: true,
            blur_switch: false,
            keybinds: true,
            keybinds_list: true,
            shortcuts_inhibit: false,
        },
        Backend::Unknown => Capabilities {
            compositor: "unknown",
            corner_radius: false,
            output_position: false,
            workspace_events: false,
            blur_switch: false,
            keybinds: false,
            keybinds_list: false,
            shortcuts_inhibit: false,
        },
    }
}
