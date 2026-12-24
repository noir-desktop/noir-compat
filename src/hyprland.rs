//! Hyprland adapter: normalized snapshots over `hyprctl`.
//!
//! One-shot snapshots query `hyprctl -j <topic>` and reshape the reply
//! into the Umbriel snapshot shape the QML parsers already read, so the
//! shell keeps working unchanged. Workspace events arrive on the socket2
//! Unix socket; fixtures mirror the documented `hyprctl` shapes because
//! no Hyprland runs in test. Every value that reaches a compositor
//! command is validated before anything runs.

use std::io::{BufRead, Write};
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

/// Hyprland 0.55 and later read a Lua config, and `hyprctl dispatch` then
/// takes a Lua dispatcher instead of the legacy `name arg` form. `eval`
/// exists only on those builds, so one `eval` that answers `ok` tells the
/// two apart.
fn is_lua_config(runner: &dyn Runner) -> bool {
    matches!(
        runner.output("hyprctl", &["eval", "return 1"], QUERY_TIMEOUT),
        Some(result) if result.code == 0 && result.stdout.trim() == "ok"
    )
}

/// Run `hyprctl <verb> <code>` on a Lua build. Hyprland answers `ok`, a
/// `warning:` line or an `error:` line with exit 0, so the answer counts.
fn lua_command(runner: &dyn Runner, verb: &str, code: &str) -> i32 {
    match runner.output("hyprctl", &[verb, code], QUERY_TIMEOUT) {
        Some(result) if result.code == 0 && !result.stdout.trim_start().starts_with("error") => {
            EXIT_OK
        }
        _ => failed("compositor command failed"),
    }
}

/// One dispatch: the Lua dispatcher on a Lua build, the legacy arguments
/// otherwise. Every value inside `lua` was validated by the caller against
/// the output, scratchpad and window id patterns, so none holds a quote.
fn dispatch(runner: &dyn Runner, lua_build: bool, lua: &str, legacy: &[&str]) -> i32 {
    if lua_build {
        return lua_command(runner, "dispatch", lua);
    }
    let mut args = vec!["dispatch"];
    args.extend_from_slice(legacy);
    succeeded(runner, "hyprctl", &args)
}

fn query(runner: &dyn Runner, args: &[&str]) -> Option<String> {
    match runner.output("hyprctl", args, QUERY_TIMEOUT) {
        Some(result) if result.code == 0 => Some(result.stdout),
        _ => None,
    }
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

fn int_field(item: &serde_json::Value, key: &str) -> Option<i64> {
    item.get(key)?.as_i64()
}

/// Hyprland transform code to the normalized string the shell parses.
fn transform_name(code: i64) -> &'static str {
    match code {
        0 => "normal",
        1 => "90",
        2 => "180",
        3 => "270",
        4 => "flipped",
        5 => "flipped-90",
        6 => "flipped-180",
        7 => "flipped-270",
        _ => "normal",
    }
}

/// Format a mode number without a trailing `.0`: Hyprland accepts both,
/// and the exact pixel or scale value stays readable in the spec.
fn fmt_num(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// Logical size of one monitor: pixels divided by scale, swapping width
/// and height on the quarter-turn transforms 1, 3, 5 and 7.
fn logical_size(monitor: &serde_json::Value) -> (i64, i64) {
    let width = monitor.get("width").and_then(|v| v.as_i64()).unwrap_or(0) as f64;
    let height = monitor.get("height").and_then(|v| v.as_i64()).unwrap_or(0) as f64;
    let scale = monitor
        .get("scale")
        .and_then(|v| v.as_f64())
        .filter(|scale| *scale > 0.0)
        .unwrap_or(1.0);
    let logical_width = (width / scale).round() as i64;
    let logical_height = (height / scale).round() as i64;
    match monitor
        .get("transform")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
    {
        1 | 3 | 5 | 7 => (logical_height, logical_width),
        _ => (logical_width, logical_height),
    }
}

/// Reshape `hyprctl -j workspaces` plus `monitors` into the
/// `{"event":"workspaces","data":[...]}` snapshot the shell parses.
/// Only workspaces with a positive id stay: `index` is the id, `named`
/// is true when the name differs from the id, `urgent` is always false,
/// and `active` follows the monitors' `activeWorkspace` ids. Returns
/// `None` when either query is not a JSON array.
pub fn normalize_workspaces(workspaces_json: &str, monitors_json: &str) -> Option<String> {
    let workspaces: Vec<serde_json::Value> = serde_json::from_str(workspaces_json.trim()).ok()?;
    let monitors: Vec<serde_json::Value> = serde_json::from_str(monitors_json.trim()).ok()?;
    let focused_workspace = monitors.iter().find_map(|monitor| {
        if !bool_field(monitor, "focused") {
            return None;
        }
        monitor
            .get("activeWorkspace")
            .and_then(|active| active.get("id"))
            .and_then(|id| id.as_i64())
    });
    let mut data = Vec::new();
    for workspace in &workspaces {
        let Some(id) = int_field(workspace, "id") else {
            continue;
        };
        if id <= 0 {
            continue;
        }
        let name = string_field(workspace, "name");
        let name = if name.is_empty() {
            id.to_string()
        } else {
            name
        };
        let windows = int_field(workspace, "windows").unwrap_or(0).max(0);
        let output = string_field(workspace, "monitor");
        let active = monitors.iter().any(|monitor| {
            monitor
                .get("activeWorkspace")
                .and_then(|active| active.get("id"))
                .and_then(|active| active.as_i64())
                == Some(id)
        });
        let mut entry = serde_json::Map::new();
        entry.insert("id".to_string(), serde_json::Value::from(id.to_string()));
        entry.insert(
            "focused".to_string(),
            serde_json::Value::from(focused_workspace == Some(id)),
        );
        entry.insert("index".to_string(), serde_json::Value::from(id));
        entry.insert("name".to_string(), serde_json::Value::from(name.clone()));
        entry.insert(
            "named".to_string(),
            serde_json::Value::from(name != id.to_string()),
        );
        entry.insert("output".to_string(), serde_json::Value::from(output));
        entry.insert("active".to_string(), serde_json::Value::from(active));
        entry.insert("urgent".to_string(), serde_json::Value::from(false));
        entry.insert("occupied".to_string(), serde_json::Value::from(windows > 0));
        entry.insert("window_count".to_string(), serde_json::Value::from(windows));
        data.push(serde_json::Value::Object(entry));
    }
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("event".to_string(), serde_json::Value::from("workspaces"));
    snapshot.insert("data".to_string(), serde_json::Value::from(data));
    Some(serde_json::Value::Object(snapshot).to_string())
}

/// Reshape `hyprctl -j monitors` into the
/// `{"event":"outputs","data":[...]}` snapshot the shell parses.
/// `usable_area` is the logical size minus `reserved`
/// (left, top, right, bottom), `powered` comes from `dpmsStatus`, and
/// `enabled` is false when the monitor is disabled. Returns `None`
/// when the query is not a JSON array.
pub fn normalize_outputs(monitors_json: &str) -> Option<String> {
    let monitors: Vec<serde_json::Value> = serde_json::from_str(monitors_json.trim()).ok()?;
    let mut data = Vec::new();
    for monitor in &monitors {
        let name = string_field(monitor, "name");
        if name.is_empty() {
            continue;
        }
        let (logical_width, logical_height) = logical_size(monitor);
        let x = monitor.get("x").and_then(|v| v.as_i64()).unwrap_or(0);
        let y = monitor.get("y").and_then(|v| v.as_i64()).unwrap_or(0);
        let reserved: Vec<i64> = monitor
            .get("reserved")
            .and_then(|value| value.as_array())
            .map(|items| items.iter().filter_map(|item| item.as_i64()).collect())
            .unwrap_or_default();
        let (pad_left, pad_top, pad_right, pad_bottom) = match reserved.as_slice() {
            [left, top, right, bottom, ..] => (*left, *top, *right, *bottom),
            _ => (0, 0, 0, 0),
        };
        let scale = monitor
            .get("scale")
            .and_then(|v| v.as_f64())
            .filter(|scale| *scale > 0.0)
            .unwrap_or(1.0);
        let scale = serde_json::Number::from_f64(scale)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::from(1));
        let transform = monitor
            .get("transform")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let powered = monitor
            .get("dpmsStatus")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let enabled = monitor
            .get("disabled")
            .and_then(|v| v.as_bool())
            .map(|disabled| !disabled)
            .unwrap_or(true);
        let mut entry = serde_json::Map::new();
        entry.insert("name".to_string(), serde_json::Value::from(name.clone()));
        entry.insert("config_name".to_string(), serde_json::Value::from(name));
        entry.insert(
            "model".to_string(),
            serde_json::Value::from(string_field(monitor, "model")),
        );
        entry.insert(
            "serial".to_string(),
            serde_json::Value::from(string_field(monitor, "serial")),
        );
        entry.insert("scale".to_string(), scale);
        entry.insert(
            "transform".to_string(),
            serde_json::Value::from(transform_name(transform)),
        );
        entry.insert("powered".to_string(), serde_json::Value::from(powered));
        entry.insert("enabled".to_string(), serde_json::Value::from(enabled));
        entry.insert(
            "focused".to_string(),
            serde_json::Value::from(bool_field(monitor, "focused")),
        );
        let mut size = serde_json::Map::new();
        size.insert("width".to_string(), serde_json::Value::from(logical_width));
        size.insert(
            "height".to_string(),
            serde_json::Value::from(logical_height),
        );
        entry.insert("logical_size".to_string(), serde_json::Value::Object(size));
        let mut position = serde_json::Map::new();
        position.insert("x".to_string(), serde_json::Value::from(x));
        position.insert("y".to_string(), serde_json::Value::from(y));
        entry.insert("position".to_string(), serde_json::Value::Object(position));
        let mut usable = serde_json::Map::new();
        usable.insert("x".to_string(), serde_json::Value::from(x + pad_left));
        usable.insert("y".to_string(), serde_json::Value::from(y + pad_top));
        usable.insert(
            "width".to_string(),
            serde_json::Value::from((logical_width - pad_left - pad_right).max(0)),
        );
        usable.insert(
            "height".to_string(),
            serde_json::Value::from((logical_height - pad_top - pad_bottom).max(0)),
        );
        entry.insert("usable_area".to_string(), serde_json::Value::Object(usable));
        data.push(serde_json::Value::Object(entry));
    }
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("event".to_string(), serde_json::Value::from("outputs"));
    snapshot.insert("data".to_string(), serde_json::Value::from(data));
    Some(serde_json::Value::Object(snapshot).to_string())
}

/// Take one normalized workspaces snapshot, or `None` when Hyprland
/// answers neither query with usable JSON.
pub fn snapshot_workspaces(runner: &dyn Runner) -> Option<String> {
    let workspaces = query(runner, &["-j", "workspaces"])?;
    let monitors = query(runner, &["-j", "monitors"])?;
    normalize_workspaces(&workspaces, &monitors)
}

/// Take one normalized outputs snapshot, or `None` when Hyprland
/// answers with unusable JSON.
pub fn snapshot_outputs(runner: &dyn Runner) -> Option<String> {
    let monitors = query(runner, &["-j", "monitors"])?;
    normalize_outputs(&monitors)
}

/// Print the normalized workspaces snapshot. Exits 4 when Hyprland
/// answers neither query with usable JSON.
pub fn workspaces(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    match snapshot_workspaces(runner) {
        Some(snapshot) => {
            let _ = writeln!(out, "{snapshot}");
            EXIT_OK
        }
        None => failed("hyprctl workspaces gave no snapshot"),
    }
}

/// Print the normalized outputs snapshot. Exits 4 when Hyprland
/// answers with unusable JSON.
pub fn outputs(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    match snapshot_outputs(runner) {
        Some(snapshot) => {
            let _ = writeln!(out, "{snapshot}");
            EXIT_OK
        }
        None => failed("hyprctl monitors gave no snapshot"),
    }
}

/// Reshape `hyprctl -j clients` into the
/// `{"event":"windows","data":[...]}` snapshot the shell parses.
/// A client whose `workspace.name` starts with `special:` carries the rest
/// as `scratchpad`; it is `visible` when a monitor shows that special
/// workspace, while a `special:` name with an empty rest is a normal
/// window with `visible` false. Windows on normal workspaces have an
/// empty `scratchpad` and `visible` true; `focused` follows the active
/// window address. Clients without an address are skipped. Returns `None`
/// when the clients query is not a JSON array; a failed monitors query
/// leaves every output empty and a missing active window leaves every
/// window unfocused instead of failing the snapshot.
pub fn normalize_windows(
    clients_json: &str,
    monitors_json: &str,
    active_address: &str,
) -> Option<String> {
    let clients: Vec<serde_json::Value> = serde_json::from_str(clients_json.trim()).ok()?;
    let monitors: Vec<serde_json::Value> =
        serde_json::from_str(monitors_json.trim()).unwrap_or_default();
    let mut data = Vec::new();
    for client in &clients {
        let id = string_field(client, "address");
        if id.is_empty() || !model::is_valid_window_id(&id) {
            continue;
        }
        let workspace_name = client
            .get("workspace")
            .and_then(|workspace| workspace.get("name"))
            .and_then(|name| name.as_str())
            .unwrap_or("");
        let (scratchpad, visible) = match workspace_name.strip_prefix("special:") {
            None => (String::new(), true),
            Some("") => (String::new(), false),
            Some(rest) => (
                rest.to_string(),
                monitors.iter().any(|monitor| {
                    monitor
                        .get("specialWorkspace")
                        .and_then(|special| special.get("name"))
                        .and_then(|name| name.as_str())
                        .is_some_and(|name| name == workspace_name)
                }),
            ),
        };
        let monitor_id = int_field(client, "monitor").unwrap_or(-1);
        let output = monitors
            .iter()
            .find_map(|monitor| {
                if int_field(monitor, "id") == Some(monitor_id) {
                    Some(string_field(monitor, "name"))
                } else {
                    None
                }
            })
            .unwrap_or_default();
        data.push(serde_json::json!({
            "id": id,
            "app_id": string_field(client, "class"),
            "title": string_field(client, "title"),
            "output": output,
            "focused": id == active_address,
            "scratchpad": scratchpad,
            "visible": visible,
        }));
    }
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("event".to_string(), serde_json::Value::from("windows"));
    snapshot.insert("data".to_string(), serde_json::Value::from(data));
    Some(serde_json::Value::Object(snapshot).to_string())
}

/// Take one normalized windows snapshot. The active window query may
/// fail when nothing is focused; then every window reads unfocused.
pub fn snapshot_windows(runner: &dyn Runner) -> Option<String> {
    let clients = query(runner, &["-j", "clients"])?;
    let monitors = query(runner, &["-j", "monitors"]).unwrap_or_else(|| "[]".to_string());
    let active = query(runner, &["-j", "activewindow"])
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text.trim()).ok())
        .and_then(|window| {
            window
                .get("address")
                .and_then(|id| id.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    normalize_windows(&clients, &monitors, &active)
}

/// Print the normalized windows snapshot. Exits 4 when Hyprland
/// answers the clients query with unusable JSON.
pub fn windows(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    match snapshot_windows(runner) {
        Some(snapshot) => {
            let _ = writeln!(out, "{snapshot}");
            EXIT_OK
        }
        None => failed("hyprctl clients gave no snapshot"),
    }
}

/// Toggle the named scratchpad after validating the name: Hyprland
/// shows a scratchpad on its special workspace.
pub fn scratchpad_toggle(runner: &dyn Runner, out: &mut dyn Write, name: &str) -> i32 {
    let _ = out;
    if !model::is_valid_scratchpad_name(name) {
        eprintln!("noir-compat: invalid scratchpad name: {name}");
        return EXIT_USAGE;
    }
    let lua_build = is_lua_config(runner);
    dispatch(
        runner,
        lua_build,
        &format!("hl.dsp.workspace.toggle_special('{name}')"),
        &["togglespecialworkspace", name],
    )
}

/// Focus one window after validating the id.
pub fn window_focus(runner: &dyn Runner, out: &mut dyn Write, id: &str) -> i32 {
    let _ = out;
    if !model::is_valid_window_id(id) {
        eprintln!("noir-compat: invalid window id: {id}");
        return EXIT_USAGE;
    }
    let lua_build = is_lua_config(runner);
    dispatch(
        runner,
        lua_build,
        &format!("hl.dsp.focus({{window='address:{id}'}})"),
        &["focuswindow", &format!("address:{id}")],
    )
}

/// Print the normalized focused window. The geometry comes from `at`
/// and `size`, and the output is the monitor name looked up from the
/// window's monitor id. Exits 4 when no window is focused.
pub fn focused_window(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let raw = match query(runner, &["-j", "activewindow"]) {
        Some(text) => text,
        None => return failed("hyprctl activewindow failed"),
    };
    let window: serde_json::Value = match serde_json::from_str::<serde_json::Value>(raw.trim()) {
        Ok(value) if !value.is_null() => value,
        _ => return failed("no window is focused"),
    };
    let id = string_field(&window, "address");
    if id.is_empty() {
        return failed("no window is focused");
    }
    let title = string_field(&window, "title");
    let monitor_id = int_field(&window, "monitor").unwrap_or(-1);
    let output = query(runner, &["-j", "monitors"])
        .and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(text.trim()).ok())
        .and_then(|monitors| {
            monitors.iter().find_map(|monitor| {
                if int_field(monitor, "id") == Some(monitor_id) {
                    Some(string_field(monitor, "name"))
                } else {
                    None
                }
            })
        })
        .unwrap_or_default();
    let geometry = match (
        window.get("at").and_then(|at| at.as_array()),
        window.get("size").and_then(|size| size.as_array()),
    ) {
        (Some(at), Some(size)) if at.len() == 2 && size.len() == 2 => {
            match (
                at[0].as_i64(),
                at[1].as_i64(),
                size[0].as_i64(),
                size[1].as_i64(),
            ) {
                (Some(x), Some(y), Some(width), Some(height)) => Some(model::Rect {
                    x,
                    y,
                    width,
                    height,
                }),
                _ => None,
            }
        }
        _ => None,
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
    let lua_build = is_lua_config(runner);
    if dispatch(
        runner,
        lua_build,
        &format!("hl.dsp.focus({{monitor='{output}'}})"),
        &["focusmonitor", output],
    ) != EXIT_OK
    {
        return failed("hyprctl focusmonitor failed");
    }
    dispatch(
        runner,
        lua_build,
        &format!("hl.dsp.focus({{workspace={index}}})"),
        &["workspace", &index.to_string()],
    )
}

/// Log out through the compositor.
pub fn session_quit(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let _ = out;
    let lua_build = is_lua_config(runner);
    dispatch(runner, lua_build, "hl.dsp.exit()", &["exit"])
}

/// Apply one or more `NAME X Y` triples with `hyprctl keyword monitor`
/// (a `hl.monitor` eval on Lua builds),
/// keeping each output's current mode and scale, in order.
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
    let monitors = match query(runner, &["-j", "monitors"]) {
        Some(text) => text,
        None => return failed("hyprctl monitors failed"),
    };
    let monitors: Vec<serde_json::Value> = match serde_json::from_str(monitors.trim()) {
        Ok(monitors) => monitors,
        Err(_) => return failed("hyprctl monitors gave no snapshot"),
    };
    let mut specs = Vec::new();
    for (name, x, y) in triples {
        let Some(monitor) = monitors
            .iter()
            .find(|monitor| string_field(monitor, "name") == *name)
        else {
            eprintln!("noir-compat: unknown output: {name}");
            return failed("hyprctl monitors has no such output");
        };
        let width = monitor.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
        let height = monitor.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
        let refresh = monitor
            .get("refreshRate")
            .and_then(|v| v.as_f64())
            .unwrap_or(60.0);
        let scale = monitor
            .get("scale")
            .and_then(|v| v.as_f64())
            .filter(|scale| *scale > 0.0)
            .unwrap_or(1.0);
        specs.push((
            format!(
                "{name},{width}x{height}@{},{x}x{y},{}",
                fmt_num(refresh),
                fmt_num(scale)
            ),
            format!(
                "hl.monitor({{output='{name}', mode='{width}x{height}@{}', position='{x}x{y}', scale={}}})",
                fmt_num(refresh),
                fmt_num(scale)
            ),
        ));
    }
    let lua_build = is_lua_config(runner);
    for (legacy, lua) in &specs {
        let code = if lua_build {
            lua_command(runner, "eval", lua)
        } else {
            succeeded(runner, "hyprctl", &["keyword", "monitor", legacy])
        };
        if code != EXIT_OK {
            return code;
        }
    }
    EXIT_OK
}

/// Hyprland has no global corner radius: report unsupported.
pub fn corner_radius(runner: &dyn Runner, out: &mut dyn Write, value: &str) -> i32 {
    let _ = (runner, out, value);
    eprintln!("noir-compat: corner-radius is not supported on hyprland");
    EXIT_UNSUPPORTED
}

/// Hyprland has no global blur switch: report unsupported.
pub fn blur_enabled(runner: &dyn Runner, out: &mut dyn Write, value: &str) -> i32 {
    let _ = (runner, out, value);
    eprintln!("noir-compat: blur-enabled is not supported on hyprland");
    EXIT_UNSUPPORTED
}

/// The socket2 path from explicit inputs, so tests never touch the
/// process environment. `None` means no event socket exists.
pub fn socket_path(
    runtime_dir: Option<&str>,
    signature: Option<&str>,
) -> Option<std::path::PathBuf> {
    match (runtime_dir, signature) {
        (Some(dir), Some(signature)) if !dir.is_empty() && !signature.is_empty() => Some(
            std::path::PathBuf::from(dir)
                .join("hypr")
                .join(signature)
                .join(".socket2.sock"),
        ),
        _ => None,
    }
}

/// True when one socket2 line carries a window change the shell shows:
/// an opened, closed, moved or retitled window, a focus move, or a
/// workspace switch that shows or hides a scratchpad. Unknown lines
/// never trigger a new snapshot.
pub fn window_event_requests_snapshot(line: &str) -> bool {
    let Some((name, _)) = line.trim().split_once(">>") else {
        return false;
    };
    [
        "openwindow",
        "closewindow",
        "movewindow",
        "movewindowv2",
        "windowtitle",
        "activewindow",
        "workspace",
        "workspacev2",
        "activespecial",
    ]
    .contains(&name)
}

/// Relay one socket2 stream: after each window event take a snapshot
/// and hand it to `sink`, which prints or stores only changed lines.
/// Split from [`subscribe_windows`] so tests replay fixture lines
/// without a socket.
pub fn relay_window_event_lines(
    reader: impl BufRead,
    runner: &dyn Runner,
    sink: &mut dyn FnMut(Option<String>),
) {
    for line in reader.lines() {
        let Ok(text) = line else {
            break;
        };
        if !window_event_requests_snapshot(&text) {
            continue;
        }
        sink(snapshot_windows(runner));
    }
}

/// Print one windows snapshot at once, then one after each window
/// event, never two equal snapshots in a row. A missing socket exits
/// 4 with one line on stderr.
pub fn subscribe_windows(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let mut last: Option<String> = None;
    emit_snapshot_changed(out, &mut last, snapshot_windows(runner));
    let path = socket_path(
        std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok().as_deref(),
    );
    let Some(path) = path else {
        return failed("hyprland socket has no path");
    };
    let Ok(stream) = std::os::unix::net::UnixStream::connect(&path) else {
        return failed("hyprland socket is unreachable");
    };
    relay_window_event_lines(std::io::BufReader::new(stream), runner, &mut |snapshot| {
        emit_snapshot_changed(out, &mut last, snapshot);
    });
    failed("hyprland socket stream ended")
}

/// True when one socket2 line carries a change the shell shows.
/// `workspacev2` is the current Hyprland name for the same event as
/// `workspace`. Unknown lines never trigger a new snapshot.
pub fn event_requests_snapshot(line: &str) -> bool {
    let Some((name, _)) = line.trim().split_once(">>") else {
        return false;
    };
    [
        "workspace",
        "workspacev2",
        "createworkspace",
        "destroyworkspace",
        "focusedmon",
        "openwindow",
        "closewindow",
        "movewindow",
        "monitoradded",
        "monitorremoved",
        "configreloaded",
    ]
    .contains(&name)
}

/// Relay one socket2 stream: after each relevant event take a snapshot
/// and hand it to `sink`, which prints or stores only changed lines.
/// Split from [`subscribe_workspaces`] so tests and the daemon replay
/// fixture lines without a socket.
pub fn relay_event_lines(
    reader: impl BufRead,
    runner: &dyn Runner,
    sink: &mut dyn FnMut(Option<String>),
) {
    for line in reader.lines() {
        let Ok(text) = line else {
            break;
        };
        if !event_requests_snapshot(&text) {
            continue;
        }
        sink(snapshot_workspaces(runner));
    }
}

/// Print one snapshot at once, then one after each compositor change,
/// never two equal snapshots in a row. A missing socket exits 4 with
/// one line on stderr.
pub fn subscribe_workspaces(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    let mut last: Option<String> = None;
    emit_snapshot_changed(out, &mut last, snapshot_workspaces(runner));
    let path = socket_path(
        std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok().as_deref(),
    );
    let Some(path) = path else {
        return failed("hyprland event socket not found");
    };
    let stream = match std::os::unix::net::UnixStream::connect(&path) {
        Ok(stream) => stream,
        Err(_) => return failed("hyprland event socket not found"),
    };
    relay_event_lines(std::io::BufReader::new(stream), runner, &mut |snapshot| {
        emit_snapshot_changed(out, &mut last, snapshot);
    });
    failed("hyprland event stream ended")
}

fn poll_outputs_once(runner: &dyn Runner, out: &mut dyn Write, last: &mut Option<String>) {
    emit_snapshot_changed(out, last, snapshot_outputs(runner));
}

/// Print one snapshot at once, then poll Hyprland every interval and
/// print only on change. `rounds` bounds the loop for tests; `None`
/// polls until the process is stopped.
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

/// Poll `monitors` every [`OUTPUT_POLL_INTERVAL`] and print only on
/// change, after the first snapshot.
pub fn subscribe_outputs(runner: &dyn Runner, out: &mut dyn Write) -> i32 {
    subscribe_outputs_rounds(runner, out, OUTPUT_POLL_INTERVAL, None)
}

/// Relay the Hyprland event socket or poll monitors, per topic. The
/// windows topic stays Umbriel-only, so Hyprland reports it
/// unsupported.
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

    const WS_FIXTURE: &str = include_str!("../tests/fixtures/hyprland/workspaces.json");
    const MON_FIXTURE: &str = include_str!("../tests/fixtures/hyprland/monitors.json");
    const WIN_FIXTURE: &str = include_str!("../tests/fixtures/hyprland/activewindow.json");
    const EVENTS_FIXTURE: &str = include_str!("../tests/fixtures/hyprland/event-stream.txt");
    const CLIENTS_FIXTURE: &str = include_str!("../tests/fixtures/hyprland/clients.json");
    const MON_SPECIAL_FIXTURE: &str =
        include_str!("../tests/fixtures/hyprland/monitors-special.json");

    struct FakeRunner {
        calls: RefCell<Vec<(String, Vec<String>)>>,
        outputs: RefCell<VecDeque<Option<CmdOutput>>>,
        statuses: RefCell<VecDeque<Option<i32>>>,
    }

    impl FakeRunner {
        fn new() -> Self {
            FakeRunner {
                calls: RefCell::new(Vec::new()),
                outputs: RefCell::new(VecDeque::new()),
                statuses: RefCell::new(VecDeque::new()),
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

        fn stream(&self, prog: &str, args: &[&str], _emit: &mut dyn FnMut(&str)) -> Option<i32> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            None
        }
    }

    fn snapshot_value(out: &[u8]) -> serde_json::Value {
        serde_json::from_slice(out).expect("adapter prints one JSON snapshot")
    }

    #[test]
    fn hyprland_workspaces_normalizes_snapshot() {
        let runner = FakeRunner::new();
        runner.push_output(0, WS_FIXTURE);
        runner.push_output(0, MON_FIXTURE);
        let mut out = Vec::new();
        assert_eq!(workspaces(&runner, &mut out), 0);
        let value = snapshot_value(&out);
        assert_eq!(value["event"], "workspaces");
        let data = value["data"].as_array().unwrap();
        assert_eq!(data.len(), 2);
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
        assert_eq!(data[1]["id"], "2");
        assert_eq!(data[1]["name"], "web");
        assert_eq!(data[1]["named"], true);
        assert_eq!(data[1]["active"], false);
        assert_eq!(data[1]["focused"], false);
        assert_eq!(data[1]["occupied"], false);
        assert_eq!(data[1]["window_count"], 0);
    }

    #[test]
    fn hyprland_workspaces_without_snapshots_is_unreachable() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(workspaces(&runner, &mut out), 4);
        assert!(out.is_empty());
        let broken = FakeRunner::new();
        broken.push_output(0, "not json");
        broken.push_output(0, MON_FIXTURE);
        let mut gone = Vec::new();
        assert_eq!(workspaces(&broken, &mut gone), 4);
        assert!(gone.is_empty());
    }

    #[test]
    fn hyprland_outputs_normalizes_snapshot() {
        let runner = FakeRunner::new();
        runner.push_output(0, MON_FIXTURE);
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
        assert_eq!(data[1]["logical_size"]["width"], 960);
        assert_eq!(data[1]["logical_size"]["height"], 540);
        assert_eq!(data[1]["enabled"], false);
        assert_eq!(data[1]["powered"], false);
        assert_eq!(data[1]["focused"], false);
    }

    #[test]
    fn hyprland_outputs_without_snapshot_is_unreachable() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(outputs(&runner, &mut out), 4);
        assert!(out.is_empty());
    }

    #[test]
    fn hyprland_outputs_applies_transforms_and_reserved() {
        let monitors = r#"[{"name":"DP-1","model":"","serial":"","width":1080,"height":1920,"scale":1.0,"transform":1,"focused":true,"dpmsStatus":true,"disabled":false,"x":0,"y":0,"reserved":[0,27,0,0]}]"#;
        let value: serde_json::Value =
            serde_json::from_str(&normalize_outputs(monitors).expect("snapshot normalizes"))
                .unwrap();
        let entry = &value["data"][0];
        assert_eq!(entry["transform"], "90");
        assert_eq!(entry["logical_size"]["width"], 1920);
        assert_eq!(entry["logical_size"]["height"], 1080);
        assert_eq!(entry["usable_area"]["x"], 0);
        assert_eq!(entry["usable_area"]["y"], 27);
        assert_eq!(entry["usable_area"]["width"], 1920);
        assert_eq!(entry["usable_area"]["height"], 1053);
        for (code, name) in [
            (2, "180"),
            (4, "flipped"),
            (6, "flipped-180"),
            (9, "normal"),
        ] {
            let single = format!(
                r#"[{{"name":"DP-1","width":1920,"height":1080,"scale":1.0,"transform":{code},"x":0,"y":0}}]"#
            );
            let parsed: serde_json::Value =
                serde_json::from_str(&normalize_outputs(&single).expect("snapshot normalizes"))
                    .unwrap();
            assert_eq!(parsed["data"][0]["transform"], name, "{code}");
        }
    }

    #[test]
    fn hyprland_workspace_switch_focuses_monitor_then_workspace() {
        let runner = FakeRunner::new();
        runner.push_output(0, "unknown request\n");
        let mut out = Vec::new();
        assert_eq!(workspace_switch(&runner, &mut out, "2", "DP-1"), 0);
        assert_eq!(
            runner.recorded(),
            vec![
                (
                    "hyprctl".to_string(),
                    vec!["eval".to_string(), "return 1".to_string()],
                ),
                (
                    "hyprctl".to_string(),
                    vec![
                        "dispatch".to_string(),
                        "focusmonitor".to_string(),
                        "DP-1".to_string(),
                    ],
                ),
                (
                    "hyprctl".to_string(),
                    vec![
                        "dispatch".to_string(),
                        "workspace".to_string(),
                        "2".to_string(),
                    ],
                ),
            ],
        );
    }

    #[test]
    fn hyprland_workspace_switch_rejects_bad_values() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(workspace_switch(&runner, &mut out, "0", "DP-1"), 2);
        assert_eq!(workspace_switch(&runner, &mut out, "2", "DP 1"), 2);
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn hyprland_focused_window_reports_geometry_and_output() {
        let runner = FakeRunner::new();
        runner.push_output(0, WIN_FIXTURE);
        runner.push_output(0, MON_FIXTURE);
        let mut out = Vec::new();
        assert_eq!(focused_window(&runner, &mut out), 0);
        let value = snapshot_value(&out);
        assert_eq!(value["id"], "0xabc123");
        assert_eq!(value["title"], "Example Note");
        assert_eq!(value["output"], "DP-1");
        assert_eq!(value["x"], 100);
        assert_eq!(value["y"], 50);
        assert_eq!(value["width"], 800);
        assert_eq!(value["height"], 600);
    }

    #[test]
    fn hyprland_focused_window_without_focus_is_unreachable() {
        let runner = FakeRunner::new();
        runner.push_output(0, "null\n");
        let mut out = Vec::new();
        assert_eq!(focused_window(&runner, &mut out), 4);
        assert!(out.is_empty());
    }

    #[test]
    fn hyprland_session_quit_exits() {
        let runner = FakeRunner::new();
        runner.push_output(0, "unknown request\n");
        let mut out = Vec::new();
        assert_eq!(session_quit(&runner, &mut out), 0);
        assert_eq!(
            runner.recorded(),
            vec![
                (
                    "hyprctl".to_string(),
                    vec!["eval".to_string(), "return 1".to_string()],
                ),
                (
                    "hyprctl".to_string(),
                    vec!["dispatch".to_string(), "exit".to_string()],
                ),
            ],
        );
    }

    #[test]
    fn hyprland_output_position_keeps_mode_and_scale() {
        let runner = FakeRunner::new();
        runner.push_output(0, MON_FIXTURE);
        runner.push_output(0, "unknown request\n");
        let mut out = Vec::new();
        let code = output_position(
            &runner,
            &mut out,
            &[
                ("DP-1".to_string(), 0, 0),
                ("HDMI-A-1".to_string(), 1920, 0),
            ],
        );
        assert_eq!(code, 0);
        assert_eq!(
            runner.recorded(),
            vec![
                (
                    "hyprctl".to_string(),
                    vec!["-j".to_string(), "monitors".to_string()]
                ),
                (
                    "hyprctl".to_string(),
                    vec!["eval".to_string(), "return 1".to_string()],
                ),
                (
                    "hyprctl".to_string(),
                    vec![
                        "keyword".to_string(),
                        "monitor".to_string(),
                        "DP-1,1920x1080@60,0x0,1".to_string(),
                    ],
                ),
                (
                    "hyprctl".to_string(),
                    vec![
                        "keyword".to_string(),
                        "monitor".to_string(),
                        "HDMI-A-1,1920x1080@60,1920x0,2".to_string(),
                    ],
                ),
            ],
        );
    }

    #[test]
    fn hyprland_output_position_rejects_bad_triples_and_unknown_outputs() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(
            output_position(&runner, &mut out, &[("DP-1".to_string(), 100001, 0)]),
            2
        );
        assert_eq!(
            output_position(&runner, &mut out, &[("DP 1".to_string(), 0, 0)]),
            2
        );
        runner.push_output(0, MON_FIXTURE);
        assert_eq!(
            output_position(&runner, &mut out, &[("MISSING-1".to_string(), 0, 0)]),
            4
        );
        assert_eq!(runner.recorded().len(), 1);
    }

    #[test]
    fn hyprland_corner_radius_and_blur_are_unsupported() {
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(corner_radius(&runner, &mut out, "12"), 3);
        assert_eq!(blur_enabled(&runner, &mut out, "true"), 3);
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn hyprland_socket_path_needs_both_parts() {
        assert_eq!(
            socket_path(Some("/run/user/1000"), Some("abc123")),
            Some(std::path::PathBuf::from(
                "/run/user/1000/hypr/abc123/.socket2.sock"
            ))
        );
        assert_eq!(socket_path(None, Some("abc123")), None);
        assert_eq!(socket_path(Some("/run/user/1000"), None), None);
        assert_eq!(socket_path(Some(""), Some("abc123")), None);
    }

    #[test]
    fn hyprland_event_lines_request_snapshot_for_known_events() {
        for line in EVENTS_FIXTURE.lines() {
            let known = !line.starts_with("somefutureevent") && !line.starts_with("not an event");
            assert_eq!(event_requests_snapshot(line), known, "{line}");
        }
        assert!(event_requests_snapshot("workspacev2>>1,1"));
        assert!(!event_requests_snapshot("not json"));
        assert!(!event_requests_snapshot(""));
    }

    #[test]
    fn hyprland_relay_prints_first_then_changes() {
        let changed = WS_FIXTURE.replace("\"windows\":2", "\"windows\":1");
        let runner = FakeRunner::new();
        for snapshot in [
            WS_FIXTURE,
            MON_FIXTURE,
            changed.as_str(),
            MON_FIXTURE,
            changed.as_str(),
            MON_FIXTURE,
        ] {
            runner.push_output(0, snapshot);
        }
        let mut printed: Vec<u8> = Vec::new();
        let mut last = None;
        emit_snapshot_changed(&mut printed, &mut last, snapshot_workspaces(&runner));
        let reader = std::io::Cursor::new(
            "workspace>>1\nnot an event line\nfocusedmon>>DP-1,0\nworkspace>>1\n",
        );
        relay_event_lines(reader, &runner, &mut |snapshot| {
            emit_snapshot_changed(&mut printed, &mut last, snapshot);
        });
        let text = String::from_utf8(printed).unwrap();
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn hyprland_windows_normalizes_clients_and_scratchpads() {
        let line = normalize_windows(CLIENTS_FIXTURE, MON_FIXTURE, "0xabc123")
            .expect("clients fixture normalizes");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["event"], "windows");
        let data = value["data"].as_array().unwrap();
        assert_eq!(data.len(), 4);
        assert_eq!(data[0]["id"], "0xabc123");
        assert_eq!(data[0]["app_id"], "org.example.editor");
        assert_eq!(data[0]["title"], "Example Note");
        assert_eq!(data[0]["output"], "DP-1");
        assert_eq!(data[0]["focused"], true);
        assert_eq!(data[0]["scratchpad"], "");
        assert_eq!(data[0]["visible"], true);
        assert_eq!(data[1]["focused"], false);
        assert_eq!(data[2]["scratchpad"], "spotify");
        assert_eq!(data[2]["visible"], false);
        assert_eq!(data[3]["scratchpad"], "");
        assert_eq!(data[3]["visible"], false);
    }

    #[test]
    fn hyprland_windows_shows_scratchpad_on_its_monitor() {
        let line = normalize_windows(CLIENTS_FIXTURE, MON_SPECIAL_FIXTURE, "")
            .expect("clients fixture normalizes");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        let data = value["data"].as_array().unwrap();
        assert_eq!(data[2]["scratchpad"], "spotify");
        assert_eq!(data[2]["visible"], true);
        assert_eq!(data[2]["focused"], false);
    }

    #[test]
    fn hyprland_windows_skips_clients_without_address() {
        let raw = r#"[{"title":"No Address"},{"address":"","title":"Empty"}]"#;
        let line = normalize_windows(raw, MON_FIXTURE, "").expect("empty data normalizes");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["data"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn hyprland_windows_rejects_unusable_json() {
        assert!(normalize_windows("not json", MON_FIXTURE, "").is_none());
        assert!(normalize_windows("[]", "not json", "").is_some());
        assert!(normalize_windows("", MON_FIXTURE, "").is_none());
    }

    #[test]
    fn hyprland_scratchpad_toggle_dispatches() {
        let runner = FakeRunner::new();
        runner.push_output(0, "unknown request\n");
        runner.statuses.borrow_mut().push_back(Some(0));
        let mut out = Vec::new();
        assert_eq!(scratchpad_toggle(&runner, &mut out, "spotify"), 0);
        assert_eq!(
            runner.recorded(),
            vec![
                (
                    "hyprctl".to_string(),
                    vec!["eval".to_string(), "return 1".to_string()],
                ),
                (
                    "hyprctl".to_string(),
                    vec![
                        "dispatch".to_string(),
                        "togglespecialworkspace".to_string(),
                        "spotify".to_string(),
                    ],
                ),
            ],
        );
        assert_eq!(scratchpad_toggle(&runner, &mut out, "has space"), 2);
        assert_eq!(runner.recorded().len(), 2);
    }

    #[test]
    fn hyprland_window_focus_dispatches_address() {
        let runner = FakeRunner::new();
        runner.push_output(0, "unknown request\n");
        runner.statuses.borrow_mut().push_back(Some(0));
        let mut out = Vec::new();
        assert_eq!(window_focus(&runner, &mut out, "0xabc123"), 0);
        assert_eq!(
            runner.recorded(),
            vec![
                (
                    "hyprctl".to_string(),
                    vec!["eval".to_string(), "return 1".to_string()],
                ),
                (
                    "hyprctl".to_string(),
                    vec![
                        "dispatch".to_string(),
                        "focuswindow".to_string(),
                        "address:0xabc123".to_string(),
                    ],
                ),
            ],
        );
        assert_eq!(window_focus(&runner, &mut out, "has space"), 2);
    }

    #[test]
    fn hyprland_window_events_request_snapshot_for_window_lines() {
        for line in [
            "openwindow>>0xabc123,1,org.example.editor,Example Note",
            "closewindow>>0xabc123",
            "movewindow>>0xabc123,1",
            "movewindowv2>>0xabc123,1,Example Note",
            "windowtitle>>0xabc123,Example Note",
            "activewindow>>org.example.editor,Example Note",
            "workspace>>1",
            "activespecial>>special:spotify,DP-1",
        ] {
            assert!(window_event_requests_snapshot(line), "{line}");
        }
        assert!(!window_event_requests_snapshot("focusedmon>>DP-1,0"));
        assert!(!window_event_requests_snapshot("not an event"));
        assert!(!window_event_requests_snapshot(""));
    }

    #[test]
    fn hyprland_relay_windows_prints_first_then_changes() {
        let runner = FakeRunner::new();
        for snapshot in [CLIENTS_FIXTURE, MON_FIXTURE, WIN_FIXTURE] {
            runner.push_output(0, snapshot);
        }
        let mut printed: Vec<u8> = Vec::new();
        let mut last = None;
        emit_snapshot_changed(&mut printed, &mut last, snapshot_windows(&runner));
        let reader = std::io::Cursor::new("openwindow>>0x1,2,c,Window Title\nnot an event\n");
        relay_window_event_lines(reader, &runner, &mut |snapshot| {
            emit_snapshot_changed(&mut printed, &mut last, snapshot);
        });
        let text = String::from_utf8(printed).unwrap();
        assert_eq!(text.lines().count(), 1);
    }

    #[test]
    fn hyprland_subscribe_outputs_polls_and_dedups() {
        let changed = MON_FIXTURE.replace("\"DP-1\"", "\"eDP-1\"");
        let runner = FakeRunner::new();
        for snapshot in [MON_FIXTURE, changed.as_str(), changed.as_str()] {
            runner.push_output(0, snapshot);
        }
        let mut out = Vec::new();
        let code = subscribe_outputs_rounds(&runner, &mut out, Duration::from_millis(0), Some(2));
        assert_eq!(code, 0);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn hyprland_subscribe_windows_prints_first_then_fails_without_socket() {
        let runner = FakeRunner::new();
        for snapshot in [CLIENTS_FIXTURE, MON_FIXTURE, WIN_FIXTURE] {
            runner.push_output(0, snapshot);
        }
        let mut out = Vec::new();
        assert_eq!(subscribe(&runner, &mut out, SubscribeTopic::Windows), 4);
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 1);
    }

    fn call(args: &[&str]) -> (String, Vec<String>) {
        (
            "hyprctl".to_string(),
            args.iter().map(|item| item.to_string()).collect(),
        )
    }

    #[test]
    fn hyprland_lua_workspace_switch_uses_lua_dispatchers() {
        let runner = FakeRunner::new();
        runner.push_output(0, "ok\n");
        runner.push_output(0, "ok\n");
        runner.push_output(0, "ok\n");
        let mut out = Vec::new();
        assert_eq!(workspace_switch(&runner, &mut out, "2", "DP-1"), 0);
        assert_eq!(
            runner.recorded(),
            vec![
                call(&["eval", "return 1"]),
                call(&["dispatch", "hl.dsp.focus({monitor='DP-1'})"]),
                call(&["dispatch", "hl.dsp.focus({workspace=2})"]),
            ],
        );
    }

    #[test]
    fn hyprland_lua_scratchpad_window_and_quit_dispatch() {
        let runner = FakeRunner::new();
        for _ in 0..6 {
            runner.push_output(0, "ok\n");
        }
        let mut out = Vec::new();
        assert_eq!(scratchpad_toggle(&runner, &mut out, "spotify"), 0);
        assert_eq!(window_focus(&runner, &mut out, "0xabc123"), 0);
        assert_eq!(session_quit(&runner, &mut out), 0);
        assert_eq!(
            runner.recorded(),
            vec![
                call(&["eval", "return 1"]),
                call(&["dispatch", "hl.dsp.workspace.toggle_special('spotify')"]),
                call(&["eval", "return 1"]),
                call(&["dispatch", "hl.dsp.focus({window='address:0xabc123'})"]),
                call(&["eval", "return 1"]),
                call(&["dispatch", "hl.dsp.exit()"]),
            ],
        );
    }

    #[test]
    fn hyprland_lua_dispatch_error_is_unreachable() {
        let runner = FakeRunner::new();
        runner.push_output(0, "ok\n");
        runner.push_output(0, "error: 3 [string \"x\"]:1: boom\n");
        let mut out = Vec::new();
        assert_eq!(session_quit(&runner, &mut out), 4);
    }

    #[test]
    fn hyprland_lua_output_position_evals_a_monitor_rule() {
        let runner = FakeRunner::new();
        runner.push_output(0, MON_FIXTURE);
        runner.push_output(0, "ok\n");
        runner.push_output(0, "ok\n");
        runner.push_output(0, "ok\n");
        let mut out = Vec::new();
        let code = output_position(
            &runner,
            &mut out,
            &[
                ("DP-1".to_string(), 0, 0),
                ("HDMI-A-1".to_string(), 1920, 0),
            ],
        );
        assert_eq!(code, 0);
        assert_eq!(
            runner.recorded(),
            vec![
                call(&["-j", "monitors"]),
                call(&["eval", "return 1"]),
                call(&[
                    "eval",
                    "hl.monitor({output='DP-1', mode='1920x1080@60', position='0x0', scale=1})",
                ]),
                call(&[
                    "eval",
                    "hl.monitor({output='HDMI-A-1', mode='1920x1080@60', position='1920x0', scale=2})",
                ]),
            ],
        );
    }
}
