//! Shared compositor backends for `noir-compat`.
//!
//! Every adapter speaks to its compositor CLI through [`Runner`] so tests
//! can replay fixtures without a compositor. Exit codes are stable:
//! `0` ok, `2` usage, `3` unsupported, `4` compositor unreachable.

use std::io::Write;
use std::time::Duration;

pub const EXIT_OK: i32 = 0;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_UNSUPPORTED: i32 = 3;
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

/// The captured output of one finished child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdOutput {
    pub code: i32,
    pub stdout: String,
}

/// One process run with a fixed argument list, never through a shell.
///
/// Every method waits at most `timeout`, kills the child past it and
/// returns `None` when the spawn, wait or limit fails.
pub trait Runner {
    /// Run to exit, return the exit code only.
    fn status(&self, prog: &str, args: &[&str], timeout: Duration) -> Option<i32>;
    /// Run to exit, return the exit code with the captured stdout.
    fn output(&self, prog: &str, args: &[&str], timeout: Duration) -> Option<CmdOutput>;
    /// Return the first stdout line, then stop the child.
    fn first_line(&self, prog: &str, args: &[&str], timeout: Duration) -> Option<String>;
    /// Call `emit` with every stdout line until the stream ends, then
    /// return the exit code.
    fn stream(&self, prog: &str, args: &[&str], emit: &mut dyn FnMut(&str)) -> Option<i32>;
}

/// The real [`Runner`]: fixed argv, piped stdio, polled waits.
pub struct RealRunner;

impl RealRunner {
    fn spawn(
        prog: &str,
        args: &[&str],
        stdout: std::process::Stdio,
    ) -> Option<std::process::Child> {
        std::process::Command::new(prog)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(stdout)
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()
    }

    fn reap(mut child: std::process::Child) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Runner for RealRunner {
    fn status(&self, prog: &str, args: &[&str], timeout: Duration) -> Option<i32> {
        let mut child = Self::spawn(prog, args, std::process::Stdio::null())?;
        let start = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        Self::reap(child);
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
    }

    fn output(&self, prog: &str, args: &[&str], timeout: Duration) -> Option<CmdOutput> {
        let mut child = Self::spawn(prog, args, std::process::Stdio::piped())?;
        let start = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let mut text = String::new();
                    if let Some(handle) = child.stdout.take() {
                        use std::io::Read;
                        let mut reader = std::io::BufReader::new(handle);
                        let _ = reader.read_to_string(&mut text);
                    }
                    return status.code().map(|code| CmdOutput { code, stdout: text });
                }
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        Self::reap(child);
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
    }

    fn first_line(&self, prog: &str, args: &[&str], timeout: Duration) -> Option<String> {
        let mut child = Self::spawn(prog, args, std::process::Stdio::piped())?;
        let handle = child.stdout.take()?;
        let (send, recv) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let mut reader = std::io::BufReader::new(handle);
            let mut line = String::new();
            let done = reader.read_line(&mut line).is_ok();
            let _ = send.send(done.then_some(line));
        });
        let line = recv.recv_timeout(timeout).ok().flatten();
        Self::reap(child);
        line
    }

    fn stream(&self, prog: &str, args: &[&str], emit: &mut dyn FnMut(&str)) -> Option<i32> {
        use std::io::BufRead;
        let mut child = Self::spawn(prog, args, std::process::Stdio::piped())?;
        let handle = child.stdout.take()?;
        for line in std::io::BufReader::new(handle).lines() {
            match line {
                Ok(text) => emit(&text),
                Err(_) => break,
            }
        }
        child.wait().ok()?.code()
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
    pub scratchpads: bool,
}

/// Write `snapshot` when it differs from `last`, then update `last`.
/// `None` snapshots never print. Returns true when a line was written.
/// Every adapter shares this loop so subscribers never print two equal
/// snapshots in a row.
pub fn emit_snapshot_changed(
    out: &mut dyn Write,
    last: &mut Option<String>,
    snapshot: Option<String>,
) -> bool {
    match snapshot {
        Some(text) if last.as_ref() != Some(&text) => {
            let _ = writeln!(out, "{text}");
            *last = Some(text);
            true
        }
        _ => false,
    }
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
            scratchpads: true,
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
            scratchpads: false,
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
            scratchpads: true,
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
            scratchpads: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emit_snapshot_changed_prints_first_and_dedups() {
        let mut out = Vec::new();
        let mut last = None;
        assert!(emit_snapshot_changed(
            &mut out,
            &mut last,
            Some("a".to_string())
        ));
        assert!(!emit_snapshot_changed(
            &mut out,
            &mut last,
            Some("a".to_string())
        ));
        assert!(!emit_snapshot_changed(&mut out, &mut last, None));
        assert!(emit_snapshot_changed(
            &mut out,
            &mut last,
            Some("b".to_string())
        ));
        assert_eq!(String::from_utf8(out).unwrap(), "a\nb\n");
    }
}
