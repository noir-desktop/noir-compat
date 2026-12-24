//! Niri adapter: normalized snapshots over `niri msg`.
//!
//! One-shot snapshots query `niri msg --json <topic>` and reshape the
//! reply into the Umbriel snapshot shape the QML parsers already read,
//! so the shell keeps working unchanged. Every value that reaches a
//! compositor command is validated before anything runs.

use std::io::Write;
use std::time::Duration;

use crate::backend::{
    emit_snapshot_changed, Runner, EXIT_OK, EXIT_UNREACHABLE, EXIT_UNSUPPORTED, EXIT_USAGE,
};
use crate::cli::SubscribeTopic;
use crate::model;

/// Seconds for one-shot compositor commands.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
/// Seconds between `outputs` polls while subscribed.
pub const OUTPUT_POLL_INTERVAL: Duration = Duration::from_secs(2);

fn failed(message: &str) -> i32 {
    eprintln!("noir-compat: {message}");
    EXIT_UNREACHABLE
}

fn succeeded(runner: &dyn Runner, prog: &str, args: &[&str]) -> i32 {
    match runner.status(prog, args, QUERY_TIMEOUT) {
        Some(0) => EXIT_OK,
        _ => failed("compositor command failed"),
    }
}

fn query(runner: &dyn Runner, args: &[&str]) -> Option<String> {
    match runner.output("niri", args, QUERY_TIMEOUT) {
        Some(result) if result.code == 0 => Some(result.stdout),
        _ => None,
    }
}

fn int_field(item: &serde_json::Value, key: &str) -> Option<i64> {
    item.get(key)?.as_i64()
}

fn string_field(item: &serde_json::Value, key: &str) -> String {
    item.get(key)
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string()
}

fn bool_field(item: &serde_json::Value, key: &str) -> bool {
    item.get(key)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

fn id_field(item: &serde_json::Value) -> Option<serde_json::Value> {
    match item.get("id") {
        Some(value @ serde_json::Value::Number(_)) => Some(value.clone()),
        Some(value @ serde_json::Value::String(text)) if !text.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn id_text(id: &serde_json::Value) -> String {
    match id {
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::String(text) => text.clone(),
        _ => String::new(),
    }
}

/// Reshape `niri msg --json workspaces` plus `windows` into the
/// `{"event":"workspaces","data":[...]}` snapshot the shell parses.
/// `index` is `idx`, `id` is the integer id as a string, `named` is true
/// when `name` is not null, and `occupied`/`window_count` come from the
/// windows that point at the workspace id. Returns `None` when either
/// query is not a JSON array.
pub fn normalize_workspaces(workspaces_json: &str, windows_json: &str) -> Option<String> {
    let workspaces: Vec<serde_json::Value> = serde_json::from_str(workspaces_json.trim()).ok()?;
    let windows: Vec<serde_json::Value> = serde_json::from_str(windows_json.trim()).ok()?;
    let mut data = Vec::new();
    for workspace in &workspaces {
        let Some(id) = id_field(workspace) else {
            continue;
        };
        let Some(index) = int_field(workspace, "idx") else {
            continue;
        };
        let name = workspace
            .get("name")
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| index.to_string());
        let named = workspace
            .get("name")
            .is_some_and(|value| value.as_str().is_some());
        let mut window_count = 0;
        for window in &windows {
            if window.get("workspace_id") == Some(&id) {
                window_count += 1;
            }
        }
        let mut entry = serde_json::Map::new();
        entry.insert("id".to_string(), serde_json::Value::from(id_text(&id)));
        entry.insert(
            "focused".to_string(),
            serde_json::Value::from(bool_field(workspace, "is_focused")),
        );
        entry.insert("index".to_string(), serde_json::Value::from(index));
        entry.insert("name".to_string(), serde_json::Value::from(name));
        entry.insert("named".to_string(), serde_json::Value::from(named));
        entry.insert(
            "output".to_string(),
            serde_json::Value::from(string_field(workspace, "output")),
        );
        entry.insert(
            "active".to_string(),
            serde_json::Value::from(bool_field(workspace, "is_active")),
        );
        entry.insert(
            "urgent".to_string(),
            serde_json::Value::from(bool_field(workspace, "is_urgent")),
        );
        entry.insert(
            "occupied".to_string(),
            serde_json::Value::from(window_count > 0),
        );
        entry.insert(
            "window_count".to_string(),
            serde_json::Value::from(window_count),
        );
        data.push(serde_json::Value::Object(entry));
    }
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("event".to_string(), serde_json::Value::from("workspaces"));
    snapshot.insert("data".to_string(), serde_json::Value::from(data));
    Some(serde_json::Value::Object(snapshot).to_string())
}

/// Reshape `niri msg --json outputs` into the
/// `{"event":"outputs","data":[...]}` snapshot the shell parses.
/// `focused` comes from the `focused-output` object name, `config_name`
/// is the connector name, `powered` is always true, `enabled` is false
/// when `logical` is null, and `usable_area` equals the logical size.
/// Returns `None` when the outputs query is not a JSON array.
pub fn normalize_outputs(outputs_json: &str, focused_name: &str) -> Option<String> {
    let outputs: Vec<serde_json::Value> = serde_json::from_str(outputs_json.trim()).ok()?;
    let mut data = Vec::new();
    for output in &outputs {
        let name = string_field(output, "name");
        if name.is_empty() {
            continue;
        }
        let logical = output.get("logical");
        let enabled = logical.is_some_and(|value| !value.is_null());
        let width = logical
            .and_then(|item| item.get("width"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let height = logical
            .and_then(|item| item.get("height"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let x = logical
            .and_then(|item| item.get("x"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let y = logical
            .and_then(|item| item.get("y"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let scale = output.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0);
        let scale = serde_json::Number::from_f64(scale)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::from(1));
        let mut entry = serde_json::Map::new();
        entry.insert("name".to_string(), serde_json::Value::from(name.clone()));
        entry.insert(
            "config_name".to_string(),
            serde_json::Value::from(name.clone()),
        );
        entry.insert(
            "model".to_string(),
            serde_json::Value::from(string_field(output, "model")),
        );
        entry.insert(
            "serial".to_string(),
            serde_json::Value::from(string_field(output, "serial")),
        );
        entry.insert("scale".to_string(), scale);
        entry.insert(
            "transform".to_string(),
            serde_json::Value::from(string_field(output, "transform")),
        );
        entry.insert("powered".to_string(), serde_json::Value::from(true));
        entry.insert("enabled".to_string(), serde_json::Value::from(enabled));
        entry.insert(
            "focused".to_string(),
            serde_json::Value::from(name == focused_name),
        );
        let mut size = serde_json::Map::new();
        size.insert("width".to_string(), serde_json::Value::from(width));
        size.insert("height".to_string(), serde_json::Value::from(height));
        entry.insert("logical_size".to_string(), serde_json::Value::Object(size));
        let mut position = serde_json::Map::new();
        position.insert("x".to_string(), serde_json::Value::from(x));
        position.insert("y".to_string(), serde_json::Value::from(y));
        entry.insert("position".to_string(), serde_json::Value::Object(position));
        let mut usable = serde_json::Map::new();
        usable.insert("x".to_string(), serde_json::Value::from(x));
        usable.insert("y".to_string(), serde_json::Value::from(y));
        usable.insert("width".to_string(), serde_json::Value::from(width));
        usable.insert("height".to_string(), serde_json::Value::from(height));
        entry.insert("usable_area".to_string(), serde_json::Value::Object(usable));
        data.push(serde_json::Value::Object(entry));
    }
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("event".to_string(), serde_json::Value::from("outputs"));
    snapshot.insert("data".to_string(), serde_json::Value::from(data));
    Some(serde_json::Value::Object(snapshot).to_string())
}

/// Take one normalized workspaces snapshot, or `None` when Niri answers
/// neither query with usable JSON.
pub fn snapshot_workspaces(runner: &dyn Runner) -> Option<String> {
    let workspaces = query(runner, &["msg", "--json", "workspaces"])?;
    let windows = query(runner, &["msg", "--json", "windows"])?;
    normalize_workspaces(&workspaces, &windows)
}

/// Take one normalized outputs snapshot. A failed `focused-output`
/// query leaves every entry unfocused instead of failing the snapshot.
pub fn snapshot_outputs(runner: &dyn Runner) -> Option<String> {
    let outputs = query(runner, &["msg", "--json", "outputs"])?;
    let focused = query(runner, &["msg", "--json", "focused-output"])
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text.trim()).ok())
        .and_then(|value| {
            value
                .get("name")
                .and_then(|name| name.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    normalize_outputs(&outputs, &focused)
}

/// Print the normalized workspaces snapshot. Exits 4 when Niri answers
/// neither query with usable JSON.
pub fn workspaces(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    match snapshot_workspaces(runner) {
        Some(snapshot) => {
            let _ = writeln!(out, "{snapshot}");
            EXIT_OK
        }
        None => failed("niri workspaces gave no snapshot"),
    }
}

/// Print the normalized outputs snapshot. Exits 4 when Niri answers
/// with unusable JSON.
pub fn outputs(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    match snapshot_outputs(runner) {
        Some(snapshot) => {
            let _ = writeln!(out, "{snapshot}");
            EXIT_OK
        }
        None => failed("niri outputs gave no snapshot"),
    }
}

/// The window id as a decimal string. Niri reports integer ids;
/// items without one are skipped.
fn window_id(item: &serde_json::Value) -> Option<String> {
    match item.get("id") {
        Some(serde_json::Value::Number(number)) => Some(number.to_string()),
        Some(serde_json::Value::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// Reshape `niri msg --json windows` into the
/// `{"event":"windows","data":[...]}` snapshot the shell parses.
/// `output` comes from the window's workspace; a null `workspace_id`
/// leaves it empty. Niri has no scratchpads, so `scratchpad` stays
/// empty and `visible` is always true. Items without an id are
/// skipped. Returns `None` when either query is not a JSON array.
pub fn normalize_windows(windows_json: &str, workspaces_json: &str) -> Option<String> {
    let windows: Vec<serde_json::Value> = serde_json::from_str(windows_json.trim()).ok()?;
    let workspaces: Vec<serde_json::Value> = serde_json::from_str(workspaces_json.trim()).ok()?;
    let mut data = Vec::new();
    for window in &windows {
        let Some(id) = window_id(window) else {
            continue;
        };
        let output = window
            .get("workspace_id")
            .and_then(|value| value.as_i64())
            .and_then(|workspace_id| {
                workspaces.iter().find_map(|workspace| {
                    if workspace.get("id").and_then(|value| value.as_i64()) == Some(workspace_id) {
                        workspace
                            .get("output")
                            .and_then(|value| value.as_str())
                            .map(str::to_string)
                    } else {
                        None
                    }
                })
            })
            .unwrap_or_default();
        data.push(serde_json::json!({
            "id": id,
            "app_id": string_field(window, "app_id"),
            "title": string_field(window, "title"),
            "output": output,
            "focused": bool_field(window, "is_focused"),
            "scratchpad": "",
            "visible": true,
        }));
    }
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("event".to_string(), serde_json::Value::from("windows"));
    snapshot.insert("data".to_string(), serde_json::Value::from(data));
    Some(serde_json::Value::Object(snapshot).to_string())
}

/// Take one normalized windows snapshot, or `None` when Niri answers
/// either query with unusable JSON.
pub fn snapshot_windows(runner: &dyn Runner) -> Option<String> {
    let windows = query(runner, &["msg", "--json", "windows"])?;
    let workspaces = query(runner, &["msg", "--json", "workspaces"])?;
    normalize_windows(&windows, &workspaces)
}

/// Print the normalized windows snapshot. Exits 4 when Niri answers
/// either query with unusable JSON.
pub fn windows(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    match snapshot_windows(runner) {
        Some(snapshot) => {
            let _ = writeln!(out, "{snapshot}");
            EXIT_OK
        }
        None => failed("niri windows gave no snapshot"),
    }
}

/// Niri has no scratchpad concept, so toggling one is unsupported.
/// The shell hides itself on this backend instead of calling.
pub fn scratchpad_toggle(runner: &dyn Runner, out: &mut dyn Write, name: &str) -> i32 {
    let _ = runner;
    let _ = out;
    let _ = name;
    eprintln!("noir-compat: scratchpad-toggle is not supported on niri");
    EXIT_UNSUPPORTED
}

/// Focus one window after validating the id.
pub fn window_focus(runner: &dyn Runner, out: &mut dyn Write, id: &str) -> i32 {
    let _ = out;
    if !model::is_valid_window_id(id) {
        eprintln!("noir-compat: invalid window id: {id}");
        return EXIT_USAGE;
    }
    succeeded(
        runner,
        "niri",
        &["msg", "action", "focus-window", "--id", id],
    )
}

/// True when one event-stream line carries a window change the shell
/// shows: a changed set, an activation, or a window opening, closing
/// or changing focus. Unknown lines never trigger a new snapshot.
pub fn window_event_requests_snapshot(line: &str) -> bool {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(line.trim())
    else {
        return false;
    };
    [
        "WorkspacesChanged",
        "WindowOpenedOrChanged",
        "WindowClosed",
        "WindowFocusChanged",
    ]
    .iter()
    .any(|key| map.contains_key(*key))
}

/// Print one windows snapshot at once, then one after each window
/// change, never two equal snapshots in a row.
pub fn subscribe_windows(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let mut last: Option<String> = None;
    emit_snapshot_changed(out, &mut last, snapshot_windows(runner));
    runner.stream(
        "niri",
        &["msg", "--json", "event-stream"],
        &mut |line: &str| {
            if !window_event_requests_snapshot(line) {
                return;
            }
            emit_snapshot_changed(out, &mut last, snapshot_windows(runner));
        },
    );
    failed("niri event stream ended")
}

/// Print the normalized focused window. The geometry is the output
/// position plus `tile_pos_in_workspace_view` and `window_size`, omitted
/// for a floating window or a null layout. Exits 4 when no window is
/// focused.
pub fn focused_window(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let raw = match query(runner, &["msg", "--json", "focused-window"]) {
        Some(text) => text,
        None => return failed("niri focused-window failed"),
    };
    let window: serde_json::Value = match serde_json::from_str::<serde_json::Value>(raw.trim()) {
        Ok(value) if !value.is_null() => value,
        _ => return failed("no window is focused"),
    };
    let id = id_field(&window).map(|id| id_text(&id)).unwrap_or_default();
    if id.is_empty() {
        return failed("no window is focused");
    }
    let title = string_field(&window, "title");
    let focused: serde_json::Value = query(runner, &["msg", "--json", "focused-output"])
        .and_then(|text| serde_json::from_str(text.trim()).ok())
        .unwrap_or(serde_json::Value::Null);
    let output = focused
        .get("name")
        .and_then(|name| name.as_str())
        .unwrap_or("")
        .to_string();
    let origin_x = focused
        .get("logical")
        .and_then(|item| item.get("x"))
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    let origin_y = focused
        .get("logical")
        .and_then(|item| item.get("y"))
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    let geometry = if bool_field(&window, "is_floating") {
        None
    } else {
        let tile = window
            .get("layout")
            .and_then(|layout| layout.get("tile_pos_in_workspace_view"));
        let size = window
            .get("layout")
            .and_then(|layout| layout.get("window_size"));
        match (tile, size) {
            (Some(serde_json::Value::Array(pos)), Some(serde_json::Value::Array(extent)))
                if pos.len() == 2 && extent.len() == 2 =>
            {
                match (
                    pos[0].as_i64(),
                    pos[1].as_i64(),
                    extent[0].as_i64(),
                    extent[1].as_i64(),
                ) {
                    (Some(px), Some(py), Some(width), Some(height)) => Some(model::Rect {
                        x: origin_x + px,
                        y: origin_y + py,
                        width,
                        height,
                    }),
                    _ => None,
                }
            }
            _ => None,
        }
    };
    let _ = writeln!(
        out,
        "{}",
        model::encode_focused_window(&id, &title, &output, geometry)
    );
    EXIT_OK
}

/// Switch workspace after validating the index and output name: focus
/// the monitor first, then the workspace on it.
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
    if succeeded(runner, "niri", &["msg", "action", "focus-monitor", output]) != EXIT_OK {
        return failed("niri focus-monitor failed");
    }
    succeeded(
        runner,
        "niri",
        &["msg", "action", "focus-workspace", &index.to_string()],
    )
}

/// Log out through the compositor.
pub fn session_quit(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let _ = out;
    succeeded(
        runner,
        "niri",
        &["msg", "action", "quit", "--skip-confirmation"],
    )
}

/// Apply one or more `NAME X Y` triples with `niri msg output`, in order.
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
        let code = succeeded(
            runner,
            "niri",
            &[
                "msg",
                "output",
                name,
                "position",
                "set",
                &x.to_string(),
                &y.to_string(),
            ],
        );
        if code != EXIT_OK {
            return code;
        }
    }
    EXIT_OK
}

/// Niri has no global corner radius: report unsupported.
pub fn corner_radius(runner: &dyn Runner, out: &mut dyn Write, value: &str) -> i32 {
    let _ = (runner, out, value);
    eprintln!("noir-compat: corner-radius is not supported on niri");
    EXIT_UNSUPPORTED
}

/// Niri has no global blur switch: report unsupported.
pub fn blur_enabled(runner: &dyn Runner, out: &mut dyn Write, value: &str) -> i32 {
    let _ = (runner, out, value);
    eprintln!("noir-compat: blur-enabled is not supported on niri");
    EXIT_UNSUPPORTED
}

/// True when one event-stream line carries a workspace change the shell
/// shows: a changed set, an activation, or a window opening or closing.
/// Unknown lines never trigger a new snapshot.
pub fn event_requests_snapshot(line: &str) -> bool {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(line.trim())
    else {
        return false;
    };
    [
        "WorkspacesChanged",
        "WorkspaceActivated",
        "WindowOpenedOrChanged",
        "WindowClosed",
    ]
    .iter()
    .any(|key| map.contains_key(*key))
}

/// Print one snapshot at once, then one after each workspace change,
/// never two equal snapshots in a row.
pub fn subscribe_workspaces(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let mut last: Option<String> = None;
    emit_snapshot_changed(out, &mut last, snapshot_workspaces(runner));
    runner.stream(
        "niri",
        &["msg", "--json", "event-stream"],
        &mut |line: &str| {
            if !event_requests_snapshot(line) {
                return;
            }
            emit_snapshot_changed(out, &mut last, snapshot_workspaces(runner));
        },
    );
    failed("niri event stream ended")
}

fn poll_outputs_once(runner: &dyn Runner, out: &mut dyn Write, last: &mut Option<String>) {
    emit_snapshot_changed(out, last, snapshot_outputs(runner));
}

/// Print one snapshot at once, then poll Niri every interval and print
/// only on change. `rounds` bounds the loop for tests; `None` polls
/// until the process is stopped.
pub fn subscribe_outputs_rounds(
    runner: &dyn Runner,
    out: &mut dyn Write,
    interval: Duration,
    rounds: Option<usize>,
) -> i32 {
    let mut last: Option<String> = None;
    poll_outputs_once(runner, out, &mut last);
    let mut done = 0;
    loop {
        if rounds.is_some_and(|limit| done >= limit) {
            return EXIT_OK;
        }
        std::thread::sleep(interval);
        done += 1;
        poll_outputs_once(runner, out, &mut last);
    }
}

/// Poll `outputs` every [`OUTPUT_POLL_INTERVAL`] and print only on
/// change, after the first snapshot.
pub fn subscribe_outputs(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    subscribe_outputs_rounds(runner, out, OUTPUT_POLL_INTERVAL, None)
}

/// Relay the Niri event stream or poll outputs, per topic. The windows
/// topic stays Umbriel-only, so Niri reports it unsupported.
pub fn subscribe(runner: &dyn Runner, out: &mut dyn Write, topic: SubscribeTopic) -> i32 {
    match topic {
        SubscribeTopic::Workspaces => subscribe_workspaces(runner, out),
        SubscribeTopic::Outputs => subscribe_outputs(runner, out),
        SubscribeTopic::Windows => subscribe_windows(runner, out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::CmdOutput;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    const WS_FIXTURE: &str = include_str!("../tests/fixtures/niri/workspaces.json");
    const WIN_FIXTURE: &str = include_str!("../tests/fixtures/niri/windows.json");
    const OUT_FIXTURE: &str = include_str!("../tests/fixtures/niri/outputs.json");
    const FOCUSED_OUT_FIXTURE: &str = include_str!("../tests/fixtures/niri/focused-output.json");
    const FOCUSED_WIN_FIXTURE: &str = include_str!("../tests/fixtures/niri/focused-window.json");
    const EVENTS_FIXTURE: &str = include_str!("../tests/fixtures/niri/event-stream.txt");

    struct FakeRunner {
        calls: RefCell<Vec<(String, Vec<String>)>>,
        outputs: RefCell<VecDeque<Option<CmdOutput>>>,
        statuses: RefCell<VecDeque<Option<i32>>>,
        streams: RefCell<VecDeque<(Vec<String>, Option<i32>)>>,
    }

    impl FakeRunner {
        fn new() -> Self {
            FakeRunner {
                calls: RefCell::new(Vec::new()),
                outputs: RefCell::new(VecDeque::new()),
                statuses: RefCell::new(VecDeque::new()),
                streams: RefCell::new(VecDeque::new()),
            }
        }

        fn push_output(&self, code: i32, stdout: &str) {
            self.outputs.borrow_mut().push_back(Some(CmdOutput {
                code,
                stdout: stdout.to_string(),
            }));
        }

        fn recorded(&self) -> Vec<(String, Vec<String>)> {
            self.calls.borrow().clone()
        }

        fn query_count(&self, prog: &str, arg: &str) -> usize {
            self.recorded()
                .iter()
                .filter(|(binary, args)| binary == prog && args.iter().any(|item| item == arg))
                .count()
        }
    }

    impl crate::backend::Runner for FakeRunner {
        fn status(&self, prog: &str, args: &[&str], _timeout: Duration) -> Option<i32> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.statuses.borrow_mut().pop_front().unwrap_or(Some(0))
        }

        fn output(&self, prog: &str, args: &[&str], _timeout: Duration) -> Option<CmdOutput> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.outputs.borrow_mut().pop_front().unwrap_or(None)
        }

        fn first_line(&self, _prog: &str, _args: &[&str], _timeout: Duration) -> Option<String> {
            None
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

    fn snapshot_value(out: &[u8]) -> serde_json::Value {
        serde_json::from_slice(out).expect("adapter prints one JSON snapshot")
    }

    #[test]
    fn niri_workspaces_normalizes_snapshot() {
        let runner = FakeRunner::new();
        runner.push_output(0, WS_FIXTURE);
        runner.push_output(0, WIN_FIXTURE);
        let mut out = Vec::new();
        assert_eq!(workspaces(&runner, &mut out), 0);
        let value = snapshot_value(&out);
        assert_eq!(value["event"], "workspaces");
        let data = value["data"].as_array().unwrap();
        assert_eq!(data.len(), 3);
        assert_eq!(data[0]["id"], "1");
        assert_eq!(data[0]["index"], 1);
        assert_eq!(data[0]["name"], "1");
        assert_eq!(data[0]["named"], false);
        assert_eq!(data[0]["output"], "DP-1");
        assert_eq!(data[0]["active"], true);
        assert_eq!(data[0]["focused"], true);
        assert_eq!(data[0]["urgent"], false);
        assert_eq!(data[0]["occupied"], true);
        assert_eq!(data[0]["window_count"], 2);
        assert_eq!(data[1]["name"], "web");
        assert_eq!(data[1]["named"], true);
        assert_eq!(data[1]["urgent"], true);
        assert_eq!(data[1]["window_count"], 1);
        assert_eq!(data[2]["output"], "HDMI-A-1");
        assert_eq!(data[2]["occupied"], false);
        assert_eq!(data[2]["window_count"], 0);
    }

    #[test]
    fn niri_workspaces_without_snapshots_is_unreachable() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(workspaces(&runner, &mut out), 4);
        assert!(out.is_empty());
        let broken = FakeRunner::new();
        broken.push_output(0, "not json");
        broken.push_output(0, WIN_FIXTURE);
        let mut gone = Vec::new();
        assert_eq!(workspaces(&broken, &mut gone), 4);
        assert!(gone.is_empty());
    }

    #[test]
    fn niri_outputs_normalizes_snapshot() {
        let runner = FakeRunner::new();
        runner.push_output(0, OUT_FIXTURE);
        runner.push_output(0, FOCUSED_OUT_FIXTURE);
        let mut out = Vec::new();
        assert_eq!(outputs(&runner, &mut out), 0);
        let value = snapshot_value(&out);
        assert_eq!(value["event"], "outputs");
        let data = value["data"].as_array().unwrap();
        assert_eq!(data.len(), 2);
        assert_eq!(data[0]["name"], "DP-1");
        assert_eq!(data[0]["config_name"], "DP-1");
        assert_eq!(data[0]["model"], "Example Display");
        assert_eq!(data[0]["serial"], "SN-1");
        assert_eq!(data[0]["scale"], 1.0);
        assert_eq!(data[0]["transform"], "normal");
        assert_eq!(data[0]["powered"], true);
        assert_eq!(data[0]["enabled"], true);
        assert_eq!(data[0]["focused"], true);
        assert_eq!(data[0]["logical_size"]["width"], 1920);
        assert_eq!(data[0]["logical_size"]["height"], 1080);
        assert_eq!(data[0]["position"]["x"], 0);
        assert_eq!(data[0]["usable_area"]["width"], 1920);
        assert_eq!(data[0]["usable_area"]["height"], 1080);
        assert_eq!(data[1]["name"], "HDMI-A-1");
        assert_eq!(data[1]["enabled"], false);
        assert_eq!(data[1]["focused"], false);
    }

    #[test]
    fn niri_outputs_without_snapshot_is_unreachable() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(outputs(&runner, &mut out), 4);
        assert!(out.is_empty());
    }

    #[test]
    fn niri_outputs_missing_focus_leaves_all_unfocused() {
        let runner = FakeRunner::new();
        runner.push_output(0, OUT_FIXTURE);
        let mut out = Vec::new();
        assert_eq!(outputs(&runner, &mut out), 0);
        let value = snapshot_value(&out);
        assert_eq!(value["data"][0]["focused"], false);
        assert_eq!(value["data"][1]["focused"], false);
    }

    #[test]
    fn niri_workspace_switch_focuses_monitor_then_workspace() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(workspace_switch(&runner, &mut out, "2", "DP-1"), 0);
        assert_eq!(
            runner.recorded(),
            vec![
                (
                    "niri".to_string(),
                    vec![
                        "msg".to_string(),
                        "action".to_string(),
                        "focus-monitor".to_string(),
                        "DP-1".to_string(),
                    ],
                ),
                (
                    "niri".to_string(),
                    vec![
                        "msg".to_string(),
                        "action".to_string(),
                        "focus-workspace".to_string(),
                        "2".to_string(),
                    ],
                ),
            ],
        );
    }

    #[test]
    fn niri_workspace_switch_rejects_bad_values() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(workspace_switch(&runner, &mut out, "0", "DP-1"), 2);
        assert_eq!(workspace_switch(&runner, &mut out, "2", "DP 1"), 2);
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn niri_focused_window_reports_geometry_and_output() {
        let runner = FakeRunner::new();
        runner.push_output(0, FOCUSED_WIN_FIXTURE);
        runner.push_output(0, FOCUSED_OUT_FIXTURE);
        let mut out = Vec::new();
        assert_eq!(focused_window(&runner, &mut out), 0);
        let value = snapshot_value(&out);
        assert_eq!(value["id"], "11");
        assert_eq!(value["title"], "Example Note");
        assert_eq!(value["output"], "DP-1");
        assert_eq!(value["x"], 100);
        assert_eq!(value["y"], 50);
        assert_eq!(value["width"], 800);
        assert_eq!(value["height"], 600);
    }

    #[test]
    fn niri_focused_window_without_focus_is_unreachable() {
        let runner = FakeRunner::new();
        runner.push_output(0, "null\n");
        let mut out = Vec::new();
        assert_eq!(focused_window(&runner, &mut out), 4);
        assert!(out.is_empty());
    }

    #[test]
    fn niri_focused_window_floating_has_no_geometry() {
        let runner = FakeRunner::new();
        let floating = FOCUSED_WIN_FIXTURE.replace("\"is_floating\":false", "\"is_floating\":true");
        runner.push_output(0, &floating);
        runner.push_output(0, FOCUSED_OUT_FIXTURE);
        let mut out = Vec::new();
        assert_eq!(focused_window(&runner, &mut out), 0);
        let value = snapshot_value(&out);
        assert_eq!(value["id"], "11");
        assert!(value.get("x").is_none());
        assert!(value.get("width").is_none());
    }

    #[test]
    fn niri_session_quit_skips_confirmation() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(session_quit(&runner, &mut out), 0);
        assert_eq!(
            runner.recorded(),
            vec![(
                "niri".to_string(),
                vec![
                    "msg".to_string(),
                    "action".to_string(),
                    "quit".to_string(),
                    "--skip-confirmation".to_string(),
                ],
            )],
        );
    }

    #[test]
    fn niri_output_position_sets_each_triple() {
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
                    "niri".to_string(),
                    vec![
                        "msg".to_string(),
                        "output".to_string(),
                        "DP-1".to_string(),
                        "position".to_string(),
                        "set".to_string(),
                        "100".to_string(),
                        "0".to_string(),
                    ],
                ),
                (
                    "niri".to_string(),
                    vec![
                        "msg".to_string(),
                        "output".to_string(),
                        "HDMI-A-1".to_string(),
                        "position".to_string(),
                        "set".to_string(),
                        "1920".to_string(),
                        "0".to_string(),
                    ],
                ),
            ],
        );
    }

    #[test]
    fn niri_output_position_rejects_bad_triples() {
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
    fn niri_corner_radius_and_blur_are_unsupported() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(corner_radius(&runner, &mut out, "12"), 3);
        assert_eq!(blur_enabled(&runner, &mut out, "true"), 3);
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn niri_event_lines_request_snapshot_only_for_workspace_changes() {
        for line in EVENTS_FIXTURE.lines() {
            let relevant = line.contains("WorkspacesChanged")
                || line.contains("WorkspaceActivated")
                || line.contains("WindowOpenedOrChanged")
                || line.contains("WindowClosed");
            assert_eq!(event_requests_snapshot(line), relevant, "{line}");
        }
        assert!(!event_requests_snapshot("not json"));
        assert!(!event_requests_snapshot(""));
    }

    #[test]
    fn niri_subscribe_workspaces_prints_first_then_changes() {
        let changed = WS_FIXTURE.replace("\"is_urgent\":true", "\"is_urgent\":false");
        let runner = FakeRunner::new();
        for snapshot in [
            WS_FIXTURE,
            WIN_FIXTURE,
            &changed,
            WIN_FIXTURE,
            &changed,
            WIN_FIXTURE,
        ] {
            runner.push_output(0, snapshot);
        }
        runner.streams.borrow_mut().push_back((
            vec![
                "{\"WorkspacesChanged\":{\"workspaces\":[]}}".to_string(),
                "{\"WorkspacesChanged\":{\"workspaces\":[]}}".to_string(),
                "{\"OverviewOpenedOrClosed\":null}".to_string(),
                "not json".to_string(),
                "{\"WindowClosed\":{\"id\":13}}".to_string(),
            ],
            Some(1),
        ));
        let mut out = Vec::new();
        let code = subscribe(&runner, &mut out, SubscribeTopic::Workspaces);
        assert_eq!(code, 4);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert_eq!(runner.query_count("niri", "workspaces"), 4);
    }

    #[test]
    fn niri_subscribe_outputs_polls_and_dedups() {
        let changed = OUT_FIXTURE.replace("\"DP-1\"", "\"eDP-1\"");
        let runner = FakeRunner::new();
        for snapshot in [
            OUT_FIXTURE,
            FOCUSED_OUT_FIXTURE,
            OUT_FIXTURE,
            FOCUSED_OUT_FIXTURE,
            changed.as_str(),
            FOCUSED_OUT_FIXTURE,
            changed.as_str(),
            FOCUSED_OUT_FIXTURE,
        ] {
            runner.push_output(0, snapshot);
        }
        let mut out = Vec::new();
        let code = subscribe_outputs_rounds(&runner, &mut out, Duration::from_millis(0), Some(3));
        assert_eq!(code, 0);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn niri_windows_maps_output_from_workspaces() {
        let line = normalize_windows(WIN_FIXTURE, WS_FIXTURE).expect("fixtures normalize");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["event"], "windows");
        let data = value["data"].as_array().unwrap();
        assert_eq!(data.len(), 3);
        assert_eq!(data[0]["id"], "11");
        assert_eq!(data[0]["app_id"], "org.example.editor");
        assert_eq!(data[0]["title"], "Example Note");
        assert_eq!(data[0]["output"], "DP-1");
        assert_eq!(data[0]["focused"], true);
        assert_eq!(data[0]["scratchpad"], "");
        assert_eq!(data[0]["visible"], true);
        assert_eq!(data[1]["focused"], false);
        assert_eq!(data[2]["output"], "DP-1");
        assert_eq!(data[2]["title"], "Example Page");
    }

    #[test]
    fn niri_windows_skips_items_without_id_and_null_workspaces() {
        let raw = r#"[{"title":"No Id"},{"id":7,"title":"No Space","workspace_id":null}]"#;
        let line = normalize_windows(raw, WS_FIXTURE).expect("partial data normalizes");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        let data = value["data"].as_array().unwrap();
        assert_eq!(data.len(), 1);
        assert_eq!(data[0]["id"], "7");
        assert_eq!(data[0]["output"], "");
    }

    #[test]
    fn niri_windows_rejects_unusable_json() {
        assert!(normalize_windows("not json", WS_FIXTURE).is_none());
        assert!(normalize_windows(WIN_FIXTURE, "not json").is_none());
        assert!(normalize_windows("", WS_FIXTURE).is_none());
    }

    #[test]
    fn niri_window_focus_runs_action() {
        let runner = FakeRunner::new();
        runner.statuses.borrow_mut().push_back(Some(0));
        let mut out = Vec::new();
        assert_eq!(window_focus(&runner, &mut out, "11"), 0);
        assert_eq!(
            runner.recorded(),
            vec![(
                "niri".to_string(),
                vec![
                    "msg".to_string(),
                    "action".to_string(),
                    "focus-window".to_string(),
                    "--id".to_string(),
                    "11".to_string(),
                ],
            )],
        );
        assert_eq!(window_focus(&runner, &mut out, "has space"), 2);
        assert_eq!(runner.recorded().len(), 1);
    }

    #[test]
    fn niri_scratchpad_toggle_is_unsupported() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(scratchpad_toggle(&runner, &mut out, "spotify"), 3);
        assert!(out.is_empty());
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn niri_window_events_include_focus_changes() {
        for line in [
            "{\"WindowOpenedOrChanged\":{\"window\":{\"id\":13}}}",
            "{\"WindowClosed\":{\"id\":13}}",
            "{\"WindowFocusChanged\":{\"id\":13}}",
            "{\"WorkspacesChanged\":{\"workspaces\":[]}}",
        ] {
            assert!(window_event_requests_snapshot(line), "{line}");
        }
        assert!(!window_event_requests_snapshot(
            "{\"OverviewOpenedOrClosed\":null}"
        ));
        assert!(!window_event_requests_snapshot("not json"));
        assert!(!window_event_requests_snapshot(""));
    }

    #[test]
    fn niri_subscribe_windows_prints_first_then_changes() {
        let runner = FakeRunner::new();
        runner.push_output(0, WIN_FIXTURE);
        runner.push_output(0, WS_FIXTURE);
        runner.push_output(0, WIN_FIXTURE);
        runner.push_output(0, WS_FIXTURE);
        runner.streams.borrow_mut().push_back((
            vec!["{\"WindowFocusChanged\":{\"id\":12}}".to_string()],
            None,
        ));
        let mut out = Vec::new();
        assert_eq!(subscribe_windows(&runner, &mut out), 4);
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 1);
    }
}
