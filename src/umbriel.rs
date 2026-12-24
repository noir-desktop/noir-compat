//! Umbriel adapter: the reference backend for `noir-compat`.
//!
//! One-shot snapshots relay the first line of `umbriel subscribe <topic>`
//! verbatim so the QML parsers keep working unchanged. Every value that
//! reaches a compositor command is validated before anything runs.

use std::io::Write;
use std::time::Duration;

use crate::backend::{emit_snapshot_changed, Runner, EXIT_OK, EXIT_UNREACHABLE, EXIT_USAGE};
use crate::cli::SubscribeTopic;
use crate::model;

/// Seconds for the one-shot snapshot read, per the plan.
pub const FIRST_LINE_TIMEOUT: Duration = Duration::from_secs(2);
/// Seconds for one-shot compositor commands.
pub const CMD_TIMEOUT: Duration = Duration::from_secs(5);

fn failed(message: &str) -> i32 {
    eprintln!("noir-compat: {message}");
    EXIT_UNREACHABLE
}

fn succeeded(runner: &dyn Runner, prog: &str, args: &[&str]) -> i32 {
    match runner.status(prog, args, CMD_TIMEOUT) {
        Some(0) => EXIT_OK,
        _ => failed("compositor command failed"),
    }
}

/// Take one `umbriel subscribe <topic>` first line, or `None` when the
/// stream gives no snapshot. Shared by the CLI and the daemon.
pub fn snapshot_runner(runner: &dyn Runner, args: &[&str]) -> Option<String> {
    match runner.first_line("umbriel", args, FIRST_LINE_TIMEOUT) {
        Some(line) if !line.trim().is_empty() => Some(line.trim_end().to_string()),
        _ => None,
    }
}

/// Print the first `umbriel subscribe workspaces` line verbatim.
pub fn workspaces(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    match snapshot_runner(runner, &["subscribe", "workspaces"]) {
        Some(line) => {
            let _ = writeln!(out, "{line}");
            EXIT_OK
        }
        None => failed("umbriel subscribe workspaces gave no snapshot"),
    }
}

/// Print the first `umbriel subscribe outputs` line verbatim.
pub fn outputs(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    match snapshot_runner(runner, &["subscribe", "outputs"]) {
        Some(line) => {
            let _ = writeln!(out, "{line}");
            EXIT_OK
        }
        None => failed("umbriel subscribe outputs gave no snapshot"),
    }
}

/// Print the normalized focused window. Exits 4 when no window is focused.
pub fn focused_window(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let line = match runner.output("umbriel", &["focused-window"], CMD_TIMEOUT) {
        Some(result) if result.code == 0 => result.stdout,
        _ => return failed("umbriel focused-window failed"),
    };
    let Some(parsed) = model::parse_focused_window_line(&line) else {
        return failed("no window is focused");
    };
    let output = match runner.output("umbriel", &["workspaces"], CMD_TIMEOUT) {
        Some(result) if result.code == 0 => model::parse_focused_output(&result.stdout),
        _ => String::new(),
    };
    let _ = writeln!(
        out,
        "{}",
        model::encode_focused_window(&parsed.id, &parsed.title, &output, parsed.geometry)
    );
    EXIT_OK
}

/// Switch workspace after validating the index and output name.
pub fn workspace_switch(
    runner: &dyn Runner,
    out: &mut dyn Write,
    index: &str,
    output: &str,
) -> i32 {
    let _ = out;
    let Some(index) = model::parse_workspace_index(index) else {
        eprintln!("noir-compat: invalid workspace index: {index}");
        return EXIT_USAGE;
    };
    if !model::is_valid_output_name(output) {
        eprintln!("noir-compat: invalid output name: {output}");
        return EXIT_USAGE;
    }
    succeeded(
        runner,
        "umbriel",
        &[
            "msg",
            "workspace-switch",
            "--index",
            &index.to_string(),
            "--output",
            output,
        ],
    )
}

/// Log out through the compositor.
pub fn session_quit(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let _ = out;
    succeeded(
        runner,
        "umbriel",
        &["msg", "session-quit", "skip-confirmation"],
    )
}

/// Apply one or more `NAME X Y` triples with `wlr-randr`, in order.
pub fn output_position(
    runner: &dyn Runner,
    out: &mut dyn Write,
    triples: &[(String, i64, i64)],
) -> i32 {
    let _ = out;
    if triples.is_empty() {
        eprintln!("noir-compat: output-position needs NAME X Y triples");
        return EXIT_USAGE;
    }
    for (name, x, y) in triples {
        if !model::is_valid_output_name(name)
            || !(model::POSITION_MIN..=model::POSITION_MAX).contains(x)
            || !(model::POSITION_MIN..=model::POSITION_MAX).contains(y)
        {
            eprintln!("noir-compat: invalid output position: {name} {x} {y}");
            return EXIT_USAGE;
        }
    }
    for (name, x, y) in triples {
        let position = format!("{x},{y}");
        let code = succeeded(runner, "wlr-randr", &["--output", name, "--pos", &position]);
        if code != EXIT_OK {
            return code;
        }
    }
    EXIT_OK
}

/// Push the shell frame radius into the compositor.
pub fn corner_radius(runner: &dyn Runner, out: &mut dyn Write, value: &str) -> i32 {
    let _ = out;
    let Some(radius) = model::parse_corner_radius(value) else {
        eprintln!("noir-compat: invalid corner radius: {value}");
        return EXIT_USAGE;
    };
    succeeded(
        runner,
        "umbriel",
        &[
            "config",
            "set",
            "appearance.corner_radius",
            &radius.to_string(),
        ],
    )
}

/// Push the global blur switch into the compositor.
pub fn blur_enabled(runner: &dyn Runner, out: &mut dyn Write, value: &str) -> i32 {
    let _ = out;
    if value != "true" && value != "false" {
        eprintln!("noir-compat: invalid blur value: {value}");
        return EXIT_USAGE;
    }
    succeeded(
        runner,
        "umbriel",
        &["config", "set", "appearance.blur.enabled", value],
    )
}

/// Print the normalized `umbriel subscribe windows` snapshot.
pub fn windows(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    match runner.first_line("umbriel", &["subscribe", "windows"], FIRST_LINE_TIMEOUT) {
        Some(line) => match model::normalize_windows_snapshot(&line) {
            Some(snapshot) => {
                let _ = writeln!(out, "{snapshot}");
                EXIT_OK
            }
            None => failed("umbriel subscribe windows gave no snapshot"),
        },
        None => failed("umbriel subscribe windows gave no snapshot"),
    }
}

/// Toggle one scratchpad after validating its name.
pub fn scratchpad_toggle(runner: &dyn Runner, out: &mut dyn Write, name: &str) -> i32 {
    let _ = out;
    if !model::is_valid_scratchpad_name(name) {
        eprintln!("noir-compat: invalid scratchpad name: {name}");
        return EXIT_USAGE;
    }
    succeeded(runner, "umbriel", &["msg", "scratchpad-toggle", name])
}

/// Focus one window after validating its id.
pub fn window_focus(runner: &dyn Runner, out: &mut dyn Write, id: &str) -> i32 {
    let _ = out;
    if !model::is_valid_window_id(id) {
        eprintln!("noir-compat: invalid window id: {id}");
        return EXIT_USAGE;
    }
    succeeded(runner, "umbriel", &["msg", "window-focus", id])
}

/// Relay every `umbriel subscribe <topic>` line until the stream ends. The
/// windows topic prints one normalized snapshot at once and one after each
/// change, never two equal snapshots in a row.
pub fn subscribe(runner: &dyn Runner, out: &mut dyn Write, topic: SubscribeTopic) -> i32 {
    let name = crate::cli::topic_name(topic);
    if topic == SubscribeTopic::Windows {
        let mut last: Option<String> = None;
        runner.stream("umbriel", &["subscribe", name], &mut |line: &str| {
            emit_snapshot_changed(out, &mut last, model::normalize_windows_snapshot(line));
        });
    } else {
        runner.stream("umbriel", &["subscribe", name], &mut |line: &str| {
            let _ = writeln!(out, "{line}");
        });
    }
    failed("umbriel subscribe ended")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::CmdOutput;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    const WS_FIXTURE: &str = include_str!("../tests/fixtures/umbriel/workspaces.json");
    const OUT_FIXTURE: &str = include_str!("../tests/fixtures/umbriel/outputs.json");

    struct FakeRunner {
        calls: RefCell<Vec<(String, Vec<String>)>>,
        first_lines: RefCell<VecDeque<Option<String>>>,
        outputs: RefCell<VecDeque<Option<CmdOutput>>>,
        statuses: RefCell<VecDeque<Option<i32>>>,
        streams: RefCell<VecDeque<(Vec<String>, Option<i32>)>>,
    }

    impl FakeRunner {
        fn new() -> Self {
            FakeRunner {
                calls: RefCell::new(Vec::new()),
                first_lines: RefCell::new(VecDeque::new()),
                outputs: RefCell::new(VecDeque::new()),
                statuses: RefCell::new(VecDeque::new()),
                streams: RefCell::new(VecDeque::new()),
            }
        }

        fn recorded(&self) -> Vec<(String, Vec<String>)> {
            self.calls.borrow().clone()
        }
    }

    impl crate::backend::Runner for FakeRunner {
        fn status(&self, prog: &str, args: &[&str], _timeout: std::time::Duration) -> Option<i32> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.statuses.borrow_mut().pop_front().unwrap_or(Some(0))
        }

        fn output(
            &self,
            prog: &str,
            args: &[&str],
            _timeout: std::time::Duration,
        ) -> Option<CmdOutput> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.outputs.borrow_mut().pop_front().unwrap_or(None)
        }

        fn first_line(
            &self,
            prog: &str,
            args: &[&str],
            _timeout: std::time::Duration,
        ) -> Option<String> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.first_lines.borrow_mut().pop_front().unwrap_or(None)
        }

        fn stream(&self, prog: &str, args: &[&str], emit: &mut dyn FnMut(&str)) -> Option<i32> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            let next = self
                .streams
                .borrow_mut()
                .pop_front()
                .unwrap_or((Vec::new(), None));
            for line in &next.0 {
                emit(line);
            }
            next.1
        }
    }

    #[test]
    fn umbriel_workspaces_prints_the_subscribe_snapshot() {
        let runner = FakeRunner::new();
        runner
            .first_lines
            .borrow_mut()
            .push_back(Some(WS_FIXTURE.trim_end().to_string()));
        let mut out = Vec::new();
        let code = workspaces(&runner, &mut out);
        assert_eq!(code, 0);
        assert_eq!(String::from_utf8(out).unwrap(), WS_FIXTURE);
    }

    #[test]
    fn umbriel_workspaces_without_a_snapshot_is_unreachable() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let code = workspaces(&runner, &mut out);
        assert_eq!(code, 4);
        assert!(out.is_empty());
    }

    #[test]
    fn umbriel_outputs_prints_the_subscribe_snapshot() {
        let runner = FakeRunner::new();
        runner
            .first_lines
            .borrow_mut()
            .push_back(Some(OUT_FIXTURE.trim_end().to_string()));
        let mut out = Vec::new();
        let code = outputs(&runner, &mut out);
        assert_eq!(code, 0);
        assert_eq!(String::from_utf8(out).unwrap(), OUT_FIXTURE);
    }

    #[test]
    fn umbriel_focused_window_reports_geometry_and_output() {
        let runner = FakeRunner::new();
        runner.outputs.borrow_mut().push_back(Some(CmdOutput {
            code: 0,
            stdout: "*win-1\tExample Window\t[tile 800x600+10+20]\n".to_string(),
        }));
        runner.outputs.borrow_mut().push_back(Some(CmdOutput {
            code: 0,
            stdout: "* DP-1: 1 [scrolling] (focused)\n  DP-1: 2 [scrolling]\n".to_string(),
        }));
        let mut out = Vec::new();
        let code = focused_window(&runner, &mut out);
        assert_eq!(code, 0);
        let value: serde_json::Value =
            serde_json::from_slice(&out).expect("focused-window prints JSON");
        assert_eq!(value["id"], "win-1");
        assert_eq!(value["title"], "Example Window");
        assert_eq!(value["output"], "DP-1");
        assert_eq!(value["x"], 10);
        assert_eq!(value["y"], 20);
        assert_eq!(value["width"], 800);
        assert_eq!(value["height"], 600);
    }

    #[test]
    fn umbriel_focused_window_without_focus_is_unreachable() {
        let runner = FakeRunner::new();
        runner.outputs.borrow_mut().push_back(Some(CmdOutput {
            code: 0,
            stdout: "\n".to_string(),
        }));
        let mut out = Vec::new();
        let code = focused_window(&runner, &mut out);
        assert_eq!(code, 4);
        assert!(out.is_empty());
    }

    #[test]
    fn umbriel_workspace_switch_calls_msg_with_index_and_output() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let code = workspace_switch(&runner, &mut out, "3", "DP-1");
        assert_eq!(code, 0);
        assert_eq!(
            runner.recorded(),
            vec![(
                "umbriel".to_string(),
                vec![
                    "msg".to_string(),
                    "workspace-switch".to_string(),
                    "--index".to_string(),
                    "3".to_string(),
                    "--output".to_string(),
                    "DP-1".to_string(),
                ],
            )],
        );
    }

    #[test]
    fn umbriel_workspace_switch_rejects_bad_values() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(workspace_switch(&runner, &mut out, "0", "DP-1"), 2);
        assert_eq!(workspace_switch(&runner, &mut out, "3", "DP 1"), 2);
        assert_eq!(workspace_switch(&runner, &mut out, "65", "DP-1"), 2);
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn umbriel_session_quit_skips_confirmation() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let code = session_quit(&runner, &mut out);
        assert_eq!(code, 0);
        assert_eq!(
            runner.recorded(),
            vec![(
                "umbriel".to_string(),
                vec![
                    "msg".to_string(),
                    "session-quit".to_string(),
                    "skip-confirmation".to_string(),
                ],
            )],
        );
    }

    #[test]
    fn umbriel_output_position_moves_each_triple() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let code = output_position(
            &runner,
            &mut out,
            &[
                ("DP-1".to_string(), 100, 0),
                ("HDMI-A-1".to_string(), 1920, 0),
            ],
        );
        assert_eq!(code, 0);
        assert_eq!(
            runner.recorded(),
            vec![
                (
                    "wlr-randr".to_string(),
                    vec![
                        "--output".to_string(),
                        "DP-1".to_string(),
                        "--pos".to_string(),
                        "100,0".to_string(),
                    ],
                ),
                (
                    "wlr-randr".to_string(),
                    vec![
                        "--output".to_string(),
                        "HDMI-A-1".to_string(),
                        "--pos".to_string(),
                        "1920,0".to_string(),
                    ],
                ),
            ],
        );
    }

    #[test]
    fn umbriel_output_position_rejects_bad_triples() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(
            output_position(&runner, &mut out, &[("DP-1".to_string(), 100001, 0)]),
            2
        );
        assert_eq!(
            output_position(&runner, &mut out, &[("DP 1".to_string(), 100, 0)]),
            2
        );
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn umbriel_corner_radius_sets_appearance() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let code = corner_radius(&runner, &mut out, "12");
        assert_eq!(code, 0);
        assert_eq!(
            runner.recorded(),
            vec![(
                "umbriel".to_string(),
                vec![
                    "config".to_string(),
                    "set".to_string(),
                    "appearance.corner_radius".to_string(),
                    "12".to_string(),
                ],
            )],
        );
        assert_eq!(corner_radius(&runner, &mut out, "-1"), 2);
    }

    #[test]
    fn umbriel_blur_switch_sets_appearance_flag() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let code = blur_enabled(&runner, &mut out, "true");
        assert_eq!(code, 0);
        assert_eq!(
            runner.recorded(),
            vec![(
                "umbriel".to_string(),
                vec![
                    "config".to_string(),
                    "set".to_string(),
                    "appearance.blur.enabled".to_string(),
                    "true".to_string(),
                ],
            )],
        );
        assert_eq!(blur_enabled(&runner, &mut out, "yes"), 2);
    }

    #[test]
    fn umbriel_subscribe_relays_lines_then_reports_gone() {
        let runner = FakeRunner::new();
        runner.streams.borrow_mut().push_back((
            vec![
                WS_FIXTURE.trim_end().to_string(),
                WS_FIXTURE.trim_end().to_string(),
            ],
            Some(1),
        ));
        let mut out = Vec::new();
        let code = subscribe(&runner, &mut out, SubscribeTopic::Workspaces);
        assert_eq!(code, 4);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn umbriel_cli_rejects_bad_values_before_running_anything() {
        let bad_switch = crate::cli::parse(&[
            "noir-compat".to_string(),
            "workspace-switch".to_string(),
            "--index".to_string(),
            "0".to_string(),
            "--output".to_string(),
            "DP-1".to_string(),
        ]);
        assert!(bad_switch.is_err());
        let bad_output = crate::cli::parse(&[
            "noir-compat".to_string(),
            "workspace-switch".to_string(),
            "--index".to_string(),
            "3".to_string(),
            "--output".to_string(),
            "DP 1".to_string(),
        ]);
        assert!(bad_output.is_err());
        let odd_triple = crate::cli::parse(&[
            "noir-compat".to_string(),
            "output-position".to_string(),
            "DP-1".to_string(),
            "100".to_string(),
        ]);
        assert!(odd_triple.is_err());
        let bad_blur = crate::cli::parse(&[
            "noir-compat".to_string(),
            "blur-enabled".to_string(),
            "yes".to_string(),
        ]);
        assert!(bad_blur.is_err());
    }

    const WIN_FIXTURE: &str = include_str!("../tests/fixtures/umbriel/windows.json");

    #[test]
    fn umbriel_windows_prints_the_normalized_snapshot() {
        let runner = FakeRunner::new();
        runner
            .first_lines
            .borrow_mut()
            .push_back(Some(WIN_FIXTURE.to_string()));
        let mut out = Vec::new();
        let code = windows(&runner, &mut out);
        assert_eq!(code, 0);
        let value: serde_json::Value = serde_json::from_slice(&out).expect("windows prints JSON");
        assert_eq!(value["event"], "windows");
        assert_eq!(value["data"].as_array().unwrap().len(), 3);
        assert_eq!(value["data"][2]["id"], "42");
    }

    #[test]
    fn umbriel_windows_without_a_snapshot_is_unreachable() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let code = windows(&runner, &mut out);
        assert_eq!(code, 4);
        assert!(out.is_empty());
    }

    #[test]
    fn umbriel_subscribe_windows_skips_equal_snapshots() {
        let runner = FakeRunner::new();
        let other = WIN_FIXTURE.replace("Example Music", "Other Music");
        runner.streams.borrow_mut().push_back((
            vec![
                WIN_FIXTURE.to_string(),
                WIN_FIXTURE.to_string(),
                other.clone(),
                "not json".to_string(),
                other,
            ],
            Some(1),
        ));
        let mut out = Vec::new();
        let code = subscribe(&runner, &mut out, SubscribeTopic::Windows);
        assert_eq!(code, 4);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 2);
        for line in text.lines() {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(value["event"], "windows");
        }
    }

    #[test]
    fn umbriel_scratchpad_toggle_calls_msg() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let code = scratchpad_toggle(&runner, &mut out, "spotify");
        assert_eq!(code, 0);
        assert_eq!(
            runner.recorded(),
            vec![(
                "umbriel".to_string(),
                vec![
                    "msg".to_string(),
                    "scratchpad-toggle".to_string(),
                    "spotify".to_string(),
                ],
            )],
        );
    }

    #[test]
    fn umbriel_scratchpad_toggle_rejects_bad_names() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(scratchpad_toggle(&runner, &mut out, ""), 2);
        assert_eq!(scratchpad_toggle(&runner, &mut out, "has space"), 2);
        assert_eq!(scratchpad_toggle(&runner, &mut out, "has:colon"), 2);
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn umbriel_window_focus_calls_msg() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let code = window_focus(&runner, &mut out, "7e89b75f");
        assert_eq!(code, 0);
        assert_eq!(
            runner.recorded(),
            vec![(
                "umbriel".to_string(),
                vec![
                    "msg".to_string(),
                    "window-focus".to_string(),
                    "7e89b75f".to_string(),
                ],
            )],
        );
    }

    #[test]
    fn umbriel_window_focus_rejects_bad_ids() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(window_focus(&runner, &mut out, ""), 2);
        assert_eq!(window_focus(&runner, &mut out, "has space"), 2);
        assert!(runner.recorded().is_empty());
    }
}
