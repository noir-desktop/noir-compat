//! Local daemon for `noir-compat serve`.
//!
//! One instance per user owns the Unix socket
//! `$XDG_RUNTIME_DIR/noir-compat/noir-compat.sock` (folder `0700`,
//! socket `0600`) and publishes the normalized snapshots plus the
//! request commands over the [`crate::proto`] protocol, so the shell
//! keeps one connection instead of one process per subscription. A
//! second `serve` facing a live socket exits 0, a stale socket file is
//! replaced, and the daemon exits 60 seconds after its last client
//! leaves. Every subscriber only ever sees the newest snapshot: a slow
//! client gets the latest value, never a backlog.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::backend::{
    Backend, RealRunner, Runner, EXIT_OK, EXIT_UNREACHABLE, EXIT_UNSUPPORTED, EXIT_USAGE,
};
use crate::detect::detect;
use crate::proto;

/// Seconds without a client before the daemon exits.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a client connection waits for the next line before it
/// flushes pending snapshots.
pub const CLIENT_TICK: Duration = Duration::from_millis(100);
/// Seconds between `outputs` polls on backends without a push stream.
const OUTPUT_POLL: Duration = Duration::from_secs(2);
/// Seconds before a dead push stream is watched again.
const STREAM_RETRY: Duration = Duration::from_secs(5);

/// The newest snapshot per topic. Watchers overwrite both fields, so a
/// slow client always reads the latest value and never a backlog. Every
/// stored line is tagged with its topic and event names, which is what the
/// shell routes and parses by; lines without a data array keep the previous
/// snapshot instead of pushing garbage.
#[derive(Debug, Default)]
struct Latest {
    workspaces: Option<String>,
    outputs: Option<String>,
    windows: Option<String>,
}

fn store(
    latest: &Mutex<Latest>,
    workspaces: Option<String>,
    outputs: Option<String>,
    windows: Option<String>,
) {
    let Ok(mut guard) = latest.lock() else {
        return;
    };
    if let Some(line) = workspaces {
        if let Some(tagged) = crate::model::tag_snapshot(&line, "workspaces") {
            guard.workspaces = Some(tagged);
        }
    }
    if let Some(line) = outputs {
        if let Some(tagged) = crate::model::tag_snapshot(&line, "outputs") {
            guard.outputs = Some(tagged);
        }
    }
    if let Some(line) = windows {
        if let Some(tagged) = crate::model::tag_snapshot(&line, "windows") {
            guard.windows = Some(tagged);
        }
    }
}

fn failed(message: &str) -> i32 {
    eprintln!("noir-compat: {message}");
    EXIT_UNREACHABLE
}

/// Prepare the socket folder (`0700`) and path. A live socket means
/// another instance owns it: report ready and exit 0. A stale file is
/// replaced. Returns the bound listener.
fn bind(dir: &Path) -> Option<std::os::unix::net::UnixListener> {
    if let Err(error) = std::fs::create_dir_all(dir) {
        eprintln!("noir-compat: cannot create {}: {error}", dir.display());
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let path = dir.join("noir-compat.sock");
    if std::os::unix::net::UnixStream::connect(&path).is_ok() {
        return None;
    }
    let _ = std::fs::remove_file(&path);
    match std::os::unix::net::UnixListener::bind(&path) {
        Ok(listener) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            Some(listener)
        }
        Err(error) => {
            eprintln!("noir-compat: cannot bind {}: {error}", path.display());
            None
        }
    }
}

/// The socket path from explicit inputs, so tests never touch the
/// process environment. `None` means no socket can exist here.
pub fn socket_path(runtime_dir: Option<&str>) -> Option<PathBuf> {
    match runtime_dir {
        Some(dir) if !dir.is_empty() => Some(
            PathBuf::from(dir)
                .join("noir-compat")
                .join("noir-compat.sock"),
        ),
        _ => None,
    }
}

/// Snapshot one topic for the backend, or `None` when it has none yet.
fn snapshot_topic(
    runner: &(dyn Runner + Send + Sync),
    backend: Backend,
    topic: proto::Topic,
) -> Option<String> {
    match (backend, topic) {
        (Backend::Umbriel, proto::Topic::Workspaces) => {
            crate::umbriel::snapshot_runner(runner, &["subscribe", "workspaces"])
        }
        (Backend::Umbriel, proto::Topic::Outputs) => {
            crate::umbriel::snapshot_runner(runner, &["subscribe", "outputs"])
        }
        (Backend::Niri, proto::Topic::Workspaces) => crate::niri::snapshot_workspaces(runner),
        (Backend::Niri, proto::Topic::Outputs) => crate::niri::snapshot_outputs(runner),
        (Backend::Niri, proto::Topic::Windows) => crate::niri::snapshot_windows(runner),
        (Backend::Umbriel, proto::Topic::Windows) => {
            crate::umbriel::snapshot_runner(runner, &["subscribe", "windows"])
                .and_then(|line| crate::model::normalize_windows_snapshot(&line))
        }
        (Backend::Hyprland, proto::Topic::Workspaces) => {
            crate::hyprland::snapshot_workspaces(runner)
        }
        (Backend::Hyprland, proto::Topic::Outputs) => crate::hyprland::snapshot_outputs(runner),
        (Backend::Hyprland, proto::Topic::Windows) => crate::hyprland::snapshot_windows(runner),
        (Backend::Unknown, _) => None,
    }
}

/// Watch one push stream and store every snapshot it prints. Umbriel
/// relays the subscribe lines; Niri re-queries after each workspace
/// event; Hyprland relays its event socket. A dead stream waits and
/// watches again.
fn watch_push_stream(
    runner: Arc<dyn Runner + Send + Sync>,
    backend: Backend,
    latest: Arc<Mutex<Latest>>,
) {
    loop {
        match backend {
            Backend::Umbriel => {
                runner.stream(
                    "umbriel",
                    &["subscribe", "workspaces"],
                    &mut |line: &str| {
                        if !line.trim().is_empty() {
                            store(&latest, Some(line.trim_end().to_string()), None, None);
                        }
                    },
                );
            }
            Backend::Niri => {
                store(
                    &latest,
                    crate::niri::snapshot_workspaces(&*runner),
                    None,
                    None,
                );
                runner.stream(
                    "niri",
                    &["msg", "--json", "event-stream"],
                    &mut |line: &str| {
                        if crate::niri::event_requests_snapshot(line) {
                            store(
                                &latest,
                                crate::niri::snapshot_workspaces(&*runner),
                                None,
                                None,
                            );
                        }
                    },
                );
            }
            Backend::Hyprland => {
                store(
                    &latest,
                    crate::hyprland::snapshot_workspaces(&*runner),
                    None,
                    None,
                );
                let path = crate::hyprland::socket_path(
                    std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
                    std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok().as_deref(),
                );
                if let Some(path) = path {
                    if let Ok(stream) = std::os::unix::net::UnixStream::connect(&path) {
                        crate::hyprland::relay_event_lines(
                            BufReader::new(stream),
                            &*runner,
                            &mut |snapshot| {
                                if let Some(line) = snapshot {
                                    store(&latest, Some(line), None, None);
                                }
                            },
                        );
                    }
                }
            }
            Backend::Unknown => return,
        }
        std::thread::sleep(STREAM_RETRY);
    }
}

/// Poll `outputs` every interval and store new snapshots. Backends
/// without a push stream for outputs share this loop.
fn watch_outputs_poll(
    runner: Arc<dyn Runner + Send + Sync>,
    backend: Backend,
    latest: Arc<Mutex<Latest>>,
) {
    loop {
        store(
            &latest,
            None,
            snapshot_topic(&*runner, backend, proto::Topic::Outputs),
            None,
        );
        std::thread::sleep(OUTPUT_POLL);
    }
}

/// Watch one windows push stream and store every snapshot it prints.
/// Umbriel normalizes each subscribe line; Niri re-queries after each
/// window event; Hyprland relays its event socket. A dead stream waits
/// and watches again.
fn watch_windows_push_stream(
    runner: Arc<dyn Runner + Send + Sync>,
    backend: Backend,
    latest: Arc<Mutex<Latest>>,
) {
    loop {
        match backend {
            Backend::Umbriel => {
                runner.stream("umbriel", &["subscribe", "windows"], &mut |line: &str| {
                    if line.trim().is_empty() {
                        return;
                    }
                    store(
                        &latest,
                        None,
                        None,
                        crate::model::normalize_windows_snapshot(line),
                    );
                });
            }
            Backend::Niri => {
                store(&latest, None, None, crate::niri::snapshot_windows(&*runner));
                runner.stream(
                    "niri",
                    &["msg", "--json", "event-stream"],
                    &mut |line: &str| {
                        if crate::niri::window_event_requests_snapshot(line) {
                            store(&latest, None, None, crate::niri::snapshot_windows(&*runner));
                        }
                    },
                );
            }
            Backend::Hyprland => {
                store(
                    &latest,
                    None,
                    None,
                    crate::hyprland::snapshot_windows(&*runner),
                );
                let path = crate::hyprland::socket_path(
                    std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
                    std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok().as_deref(),
                );
                if let Some(path) = path {
                    if let Ok(stream) = std::os::unix::net::UnixStream::connect(&path) {
                        crate::hyprland::relay_window_event_lines(
                            BufReader::new(stream),
                            &*runner,
                            &mut |snapshot| {
                                if let Some(line) = snapshot {
                                    store(&latest, None, None, Some(line));
                                }
                            },
                        );
                    }
                }
            }
            Backend::Unknown => return,
        }
        std::thread::sleep(STREAM_RETRY);
    }
}

/// Start the topic watchers for the backend.
fn spawn_watchers(
    runner: &Arc<dyn Runner + Send + Sync>,
    backend: Backend,
    latest: &Arc<Mutex<Latest>>,
) {
    let push = Arc::clone(runner);
    let push_latest = Arc::clone(latest);
    std::thread::spawn(move || watch_push_stream(push, backend, push_latest));
    let poll = Arc::clone(runner);
    let poll_latest = Arc::clone(latest);
    std::thread::spawn(move || watch_outputs_poll(poll, backend, poll_latest));
    let windows_push = Arc::clone(runner);
    let windows_latest = Arc::clone(latest);
    std::thread::spawn(move || watch_windows_push_stream(windows_push, backend, windows_latest));
}

/// Run one `req` command against the backend. Returns the adapter exit
/// code with whatever it printed, so the reply maps codes to
/// `E_USAGE`, `E_UNSUPPORTED` and `E_UNREACHABLE`.
fn run_request(
    runner: &(dyn Runner + Send + Sync),
    backend: Backend,
    cmd: &str,
    args: &serde_json::Value,
) -> (i32, Vec<u8>) {
    let mut out = Vec::new();
    let string_arg = |key: &str| {
        args.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let code = match (backend, cmd) {
        (Backend::Unknown, _) => {
            eprintln!("noir-compat: no compositor found");
            EXIT_UNREACHABLE
        }
        (_, "session-quit") => match backend {
            Backend::Umbriel => crate::umbriel::session_quit(runner, &mut out),
            Backend::Niri => crate::niri::session_quit(runner, &mut out),
            Backend::Hyprland => crate::hyprland::session_quit(runner, &mut out),
            Backend::Unknown => EXIT_UNREACHABLE,
        },
        (_, "focused-window") => match backend {
            Backend::Umbriel => crate::umbriel::focused_window(runner, &mut out),
            Backend::Niri => crate::niri::focused_window(runner, &mut out),
            Backend::Hyprland => crate::hyprland::focused_window(runner, &mut out),
            Backend::Unknown => EXIT_UNREACHABLE,
        },
        (_, "workspace-switch") => {
            let index = string_arg("index");
            let output = string_arg("output");
            match backend {
                Backend::Umbriel => {
                    crate::umbriel::workspace_switch(runner, &mut out, &index, &output)
                }
                Backend::Niri => crate::niri::workspace_switch(runner, &mut out, &index, &output),
                Backend::Hyprland => {
                    crate::hyprland::workspace_switch(runner, &mut out, &index, &output)
                }
                Backend::Unknown => EXIT_UNREACHABLE,
            }
        }
        (_, "output-position") => {
            let mut triples = Vec::new();
            let mut valid = matches!(
                args.get("triples").and_then(|v| v.as_array()),
                Some(items) if !items.is_empty()
            );
            if let Some(items) = args.get("triples").and_then(|v| v.as_array()) {
                for item in items {
                    match item.as_array() {
                        Some(parts) if parts.len() == 3 => {
                            let (Some(name), Some(x), Some(y)) =
                                (parts[0].as_str(), parts[1].as_i64(), parts[2].as_i64())
                            else {
                                valid = false;
                                break;
                            };
                            triples.push((name.to_string(), x, y));
                        }
                        _ => {
                            valid = false;
                            break;
                        }
                    }
                }
            }
            if !valid {
                eprintln!("noir-compat: invalid output-position args");
                EXIT_USAGE
            } else {
                match backend {
                    Backend::Umbriel => crate::umbriel::output_position(runner, &mut out, &triples),
                    Backend::Niri => crate::niri::output_position(runner, &mut out, &triples),
                    Backend::Hyprland => {
                        crate::hyprland::output_position(runner, &mut out, &triples)
                    }
                    Backend::Unknown => EXIT_UNREACHABLE,
                }
            }
        }
        (_, "corner-radius") => {
            let value = string_arg("value");
            match backend {
                Backend::Umbriel => crate::umbriel::corner_radius(runner, &mut out, &value),
                Backend::Niri => crate::niri::corner_radius(runner, &mut out, &value),
                Backend::Hyprland => crate::hyprland::corner_radius(runner, &mut out, &value),
                Backend::Unknown => EXIT_UNREACHABLE,
            }
        }
        (_, "blur-enabled") => {
            let value = match args.get("value").and_then(|v| v.as_bool()) {
                Some(true) => "true",
                Some(false) => "false",
                None => "",
            };
            match backend {
                Backend::Umbriel => crate::umbriel::blur_enabled(runner, &mut out, value),
                Backend::Niri => crate::niri::blur_enabled(runner, &mut out, value),
                Backend::Hyprland => crate::hyprland::blur_enabled(runner, &mut out, value),
                Backend::Unknown => EXIT_UNREACHABLE,
            }
        }
        (_, "windows") => match backend {
            Backend::Umbriel => crate::umbriel::windows(runner, &mut out),
            Backend::Niri => crate::niri::windows(runner, &mut out),
            Backend::Hyprland => crate::hyprland::windows(runner, &mut out),
            Backend::Unknown => EXIT_UNREACHABLE,
        },
        (_, "scratchpad-toggle") => {
            let name = string_arg("name");
            match backend {
                Backend::Umbriel => crate::umbriel::scratchpad_toggle(runner, &mut out, &name),
                Backend::Niri => crate::niri::scratchpad_toggle(runner, &mut out, &name),
                Backend::Hyprland => crate::hyprland::scratchpad_toggle(runner, &mut out, &name),
                Backend::Unknown => EXIT_UNREACHABLE,
            }
        }
        (_, "window-focus") => {
            let id = string_arg("id");
            match backend {
                Backend::Umbriel => crate::umbriel::window_focus(runner, &mut out, &id),
                Backend::Niri => crate::niri::window_focus(runner, &mut out, &id),
                Backend::Hyprland => crate::hyprland::window_focus(runner, &mut out, &id),
                Backend::Unknown => EXIT_UNREACHABLE,
            }
        }
        (_, "keybinds-apply") => match crate::keybinds::config_home() {
            Some(home) => {
                crate::keybinds::apply(runner, backend, &home, &args.to_string(), &mut out)
            }
            None => {
                eprintln!("noir-compat: XDG_CONFIG_HOME is not set");
                crate::backend::EXIT_UNREACHABLE
            }
        },
        (_, "keybinds-list") => crate::keybinds::list(runner, backend, &mut out),
        (_, "keybinds-remove") => match crate::keybinds::config_home() {
            Some(home) => crate::keybinds::remove(backend, &home, &string_arg("chord"), &mut out),
            None => {
                eprintln!("noir-compat: XDG_CONFIG_HOME is not set");
                crate::backend::EXIT_UNREACHABLE
            }
        },
        (_, "keybinds-include-status") => match crate::keybinds::config_home() {
            Some(home) => crate::keybinds::include_status(backend, &home, &mut out),
            None => {
                eprintln!("noir-compat: XDG_CONFIG_HOME is not set");
                crate::backend::EXIT_UNREACHABLE
            }
        },
        (_, "keybinds-enable-include") => match crate::keybinds::config_home() {
            Some(home) => crate::keybinds::enable_include(backend, &home, &mut out),
            None => {
                eprintln!("noir-compat: XDG_CONFIG_HOME is not set");
                crate::backend::EXIT_UNREACHABLE
            }
        },
        (_, "shortcuts-inhibit-toggle") => {
            crate::keybinds::shortcuts_inhibit_toggle(runner, backend, &mut out)
        }
        (_, _) => {
            eprintln!("noir-compat: unsupported command: {cmd}");
            EXIT_UNSUPPORTED
        }
    };
    (code, out)
}

/// Write one protocol line to a client.
fn answer(writer: &mut std::os::unix::net::UnixStream, text: &str) {
    let _ = writeln!(writer, "{text}");
}

/// Push the newest stored snapshots the client has not seen yet.
/// Only subscribed topics send, and only when the stored line moved.
#[allow(clippy::too_many_arguments)]
fn flush_pending(
    writer: &mut std::os::unix::net::UnixStream,
    latest: &Mutex<Latest>,
    subscribed_workspaces: bool,
    subscribed_outputs: bool,
    subscribed_windows: bool,
    sent_workspaces: &mut Option<String>,
    sent_outputs: &mut Option<String>,
    sent_windows: &mut Option<String>,
) {
    let Ok(guard) = latest.lock() else {
        return;
    };
    if subscribed_workspaces && guard.workspaces != *sent_workspaces {
        if let Some(snapshot) = guard.workspaces.clone() {
            if writeln!(writer, "{snapshot}").is_ok() {
                *sent_workspaces = Some(snapshot);
            }
        }
    }
    if subscribed_outputs && guard.outputs != *sent_outputs {
        if let Some(snapshot) = guard.outputs.clone() {
            if writeln!(writer, "{snapshot}").is_ok() {
                *sent_outputs = Some(snapshot);
            }
        }
    }
    if subscribed_windows && guard.windows != *sent_windows {
        if let Some(snapshot) = guard.windows.clone() {
            if writeln!(writer, "{snapshot}").is_ok() {
                *sent_windows = Some(snapshot);
            }
        }
    }
}

/// One connected client: hello first, then subscriptions and requests.
/// Snapshots flush whenever the newest stored line differs from the
/// last one sent on a subscribed topic.
fn handle_client(
    stream: std::os::unix::net::UnixStream,
    runner: Arc<dyn Runner + Send + Sync>,
    backend: Backend,
    latest: Arc<Mutex<Latest>>,
    capabilities: serde_json::Value,
) {
    let reader_stream = match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    };
    let mut writer = stream;
    let mut reader = BufReader::new(reader_stream);
    let _ = reader.get_mut().set_read_timeout(Some(CLIENT_TICK));
    let _ = writer.set_write_timeout(Some(Duration::from_secs(5)));

    let mut line = String::new();
    let mut subscribed_workspaces = false;
    let mut subscribed_outputs = false;
    let mut subscribed_windows = false;
    let mut sent_workspaces: Option<String> = None;
    let mut sent_outputs: Option<String> = None;
    let mut sent_windows: Option<String> = None;

    // The first line must be a hello with the right protocol.
    line.clear();
    match reader.read_line(&mut line) {
        Ok(0) => return,
        Ok(_) => {}
        Err(_) => return,
    }
    if line.len() > proto::MAX_LINE {
        answer(
            &mut writer,
            &proto::line_error(None, proto::E_PROTO, "line too long"),
        );
        return;
    }
    match proto::parse_request(&line) {
        Ok(proto::Request::Hello { proto }) if proto == proto::PROTO => {
            answer(
                &mut writer,
                &proto::hello_reply(backend.name(), &capabilities),
            );
        }
        _ => {
            answer(
                &mut writer,
                &proto::line_error(None, proto::E_PROTO, "wrong protocol"),
            );
            return;
        }
    }

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(error)
                if error.kind() == std::io::ErrorKind::TimedOut
                    || error.kind() == std::io::ErrorKind::WouldBlock =>
            {
                flush_pending(
                    &mut writer,
                    &latest,
                    subscribed_workspaces,
                    subscribed_outputs,
                    subscribed_windows,
                    &mut sent_workspaces,
                    &mut sent_outputs,
                    &mut sent_windows,
                );
                continue;
            }
            Err(_) => return,
        }
        if line.trim().is_empty() {
            flush_pending(
                &mut writer,
                &latest,
                subscribed_workspaces,
                subscribed_outputs,
                subscribed_windows,
                &mut sent_workspaces,
                &mut sent_outputs,
                &mut sent_windows,
            );
            continue;
        }
        if line.len() > proto::MAX_LINE {
            answer(
                &mut writer,
                &proto::line_error(None, proto::E_PROTO, "line too long"),
            );
            return;
        }
        match proto::parse_request(&line) {
            Ok(proto::Request::Hello { proto }) if proto == proto::PROTO => {
                answer(
                    &mut writer,
                    &proto::hello_reply(backend.name(), &capabilities),
                );
            }
            Ok(proto::Request::Hello { .. }) => {
                answer(
                    &mut writer,
                    &proto::line_error(None, proto::E_PROTO, "wrong protocol"),
                );
                return;
            }
            Ok(proto::Request::Sub { id, topic }) => {
                match topic {
                    proto::Topic::Workspaces => subscribed_workspaces = true,
                    proto::Topic::Outputs => subscribed_outputs = true,
                    proto::Topic::Windows => subscribed_windows = true,
                }
                answer(&mut writer, &proto::sub_ack(&id));
                flush_pending(
                    &mut writer,
                    &latest,
                    subscribed_workspaces,
                    subscribed_outputs,
                    subscribed_windows,
                    &mut sent_workspaces,
                    &mut sent_outputs,
                    &mut sent_windows,
                );
            }
            Ok(proto::Request::Req { id, cmd, args }) => {
                let (code, bytes) = run_request(&*runner, backend, &cmd, &args);
                if code == EXIT_OK {
                    let data: Option<serde_json::Value> =
                        serde_json::from_slice::<serde_json::Value>(&bytes)
                            .ok()
                            .filter(|value| !value.is_null());
                    answer(
                        &mut writer,
                        &proto::req_reply(&id, true, "", "", data.as_ref()),
                    );
                } else {
                    answer(
                        &mut writer,
                        &proto::req_reply(&id, false, proto::exit_to_code(code), &cmd, None),
                    );
                }
                flush_pending(
                    &mut writer,
                    &latest,
                    subscribed_workspaces,
                    subscribed_outputs,
                    subscribed_windows,
                    &mut sent_workspaces,
                    &mut sent_outputs,
                    &mut sent_windows,
                );
            }
            Err(error) => {
                answer(
                    &mut writer,
                    &proto::line_error(error.id.as_ref(), error.code, &error.message),
                );
                if error.code == proto::E_PROTO {
                    return;
                }
            }
        }
        flush_pending(
            &mut writer,
            &latest,
            subscribed_workspaces,
            subscribed_outputs,
            subscribed_windows,
            &mut sent_workspaces,
            &mut sent_outputs,
            &mut sent_windows,
        );
    }
}

/// Serve one backend on a prepared socket folder until the idle
/// timeout passes with no client. Pure of process state, so tests
/// drive it with a fake runner and a temporary folder.
pub fn serve_with(
    runner: Arc<dyn Runner + Send + Sync>,
    backend: Backend,
    sock_dir: &Path,
    idle_timeout: Duration,
) -> i32 {
    let Some(listener) = bind(sock_dir) else {
        return EXIT_OK;
    };
    let capabilities =
        serde_json::to_value(crate::backend::capabilities_for(backend)).unwrap_or_default();
    let latest = Arc::new(Mutex::new(Latest::default()));
    spawn_watchers(&runner, backend, &latest);
    let clients = Arc::new(AtomicUsize::new(0));
    let _ = listener.set_nonblocking(true);
    let mut idle_since = Instant::now();
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                clients.fetch_add(1, Ordering::SeqCst);
                idle_since = Instant::now();
                let runner = Arc::clone(&runner);
                let latest = Arc::clone(&latest);
                let clients = Arc::clone(&clients);
                let capabilities = capabilities.clone();
                std::thread::spawn(move || {
                    handle_client(stream, runner, backend, latest, capabilities);
                    clients.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if clients.load(Ordering::SeqCst) == 0 {
                    if idle_since.elapsed() >= idle_timeout {
                        return EXIT_OK;
                    }
                } else {
                    idle_since = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                eprintln!("noir-compat: accept failed: {error}");
                return failed("accept failed");
            }
        }
    }
}

/// The `serve` entry point: one instance per user on the runtime
/// socket, watching the detected compositor.
pub fn serve() -> i32 {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let Some(sock) = socket_path(
        Some(&runtime)
            .filter(|dir| !dir.is_empty())
            .map(String::as_str),
    ) else {
        return failed("XDG_RUNTIME_DIR is not set");
    };
    let Some(dir) = sock.parent() else {
        return failed("XDG_RUNTIME_DIR is not set");
    };
    let backend = match detect() {
        Ok(backend) if backend != Backend::Unknown => backend,
        Ok(_) => return failed("no compositor found"),
        Err(error) => {
            eprintln!("noir-compat: {error:?}");
            return crate::backend::EXIT_USAGE;
        }
    };
    serve_with(Arc::new(RealRunner), backend, dir, IDLE_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::CmdOutput;
    use std::collections::VecDeque;

    /// Thread-safe fake: watchers and client threads share one runner.
    struct FakeRunner {
        outputs: Mutex<VecDeque<Option<CmdOutput>>>,
        statuses: Mutex<VecDeque<Option<i32>>>,
        first_lines: Mutex<VecDeque<Option<String>>>,
        calls: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl FakeRunner {
        fn new() -> Self {
            FakeRunner {
                outputs: Mutex::new(VecDeque::new()),
                statuses: Mutex::new(VecDeque::new()),
                first_lines: Mutex::new(VecDeque::new()),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn push_output(&self, code: i32, stdout: &str) {
            self.outputs.lock().unwrap().push_back(Some(CmdOutput {
                code,
                stdout: stdout.to_string(),
            }));
        }

        fn recorded(&self) -> Vec<(String, Vec<String>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Runner for FakeRunner {
        fn status(&self, prog: &str, args: &[&str], _timeout: Duration) -> Option<i32> {
            self.calls.lock().unwrap().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.statuses.lock().unwrap().pop_front().unwrap_or(Some(0))
        }

        fn output(&self, prog: &str, args: &[&str], _timeout: Duration) -> Option<CmdOutput> {
            self.calls.lock().unwrap().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.outputs.lock().unwrap().pop_front().unwrap_or(None)
        }

        fn first_line(&self, prog: &str, args: &[&str], _timeout: Duration) -> Option<String> {
            self.calls.lock().unwrap().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.first_lines.lock().unwrap().pop_front().unwrap_or(None)
        }

        fn stream(&self, prog: &str, args: &[&str], _emit: &mut dyn FnMut(&str)) -> Option<i32> {
            self.calls.lock().unwrap().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            None
        }
    }

    #[test]
    fn serve_socket_path_needs_runtime_dir() {
        assert_eq!(
            socket_path(Some("/run/user/1000")),
            Some(PathBuf::from("/run/user/1000/noir-compat/noir-compat.sock"))
        );
        assert_eq!(socket_path(None), None);
        assert_eq!(socket_path(Some("")), None);
    }

    #[test]
    fn serve_request_workspace_switch_validates_before_running() {
        let runner = FakeRunner::new();
        let args = serde_json::json!({"index": "0", "output": "DP-1"});
        let (code, _) = run_request(&runner, Backend::Niri, "workspace-switch", &args);
        assert_eq!(code, crate::backend::EXIT_USAGE);
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn serve_request_maps_exit_codes_to_protocol_errors() {
        let runner = FakeRunner::new();
        let (code, _) = run_request(
            &runner,
            Backend::Niri,
            "corner-radius",
            &serde_json::json!({"value": "12"}),
        );
        assert_eq!(code, crate::backend::EXIT_UNSUPPORTED);
        let (missing, _) =
            run_request(&runner, Backend::Niri, "frobnicate", &serde_json::json!({}));
        assert_eq!(missing, crate::backend::EXIT_UNSUPPORTED);
    }

    #[test]
    fn serve_request_session_quit_runs_and_prints_nothing() {
        let runner = FakeRunner::new();
        let (code, bytes) = run_request(
            &runner,
            Backend::Niri,
            "session-quit",
            &serde_json::json!({}),
        );
        assert_eq!(code, EXIT_OK);
        assert!(bytes.is_empty());
        assert_eq!(runner.recorded().len(), 1);
    }

    #[test]
    fn serve_store_tags_windows_snapshots() {
        let latest = Mutex::new(Latest::default());
        store(
            &latest,
            None,
            None,
            Some(r#"{"data":[{"id":"11"}]}"#.to_string()),
        );
        let guard = latest.lock().unwrap();
        let line = guard.windows.as_ref().expect("windows stored");
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["topic"], "windows");
        assert_eq!(value["event"], "windows");
        assert_eq!(value["data"][0]["id"], "11");
    }

    #[test]
    fn serve_request_window_focus_runs_niri_action() {
        let runner = FakeRunner::new();
        runner.statuses.lock().unwrap().push_back(Some(0));
        let (code, _) = run_request(
            &runner,
            Backend::Niri,
            "window-focus",
            &serde_json::json!({"id": "11"}),
        );
        assert_eq!(code, EXIT_OK);
        assert_eq!(runner.recorded().len(), 1);
    }

    #[test]
    fn serve_request_scratchpad_toggle_is_unsupported_on_niri() {
        let runner = FakeRunner::new();
        let (code, _) = run_request(
            &runner,
            Backend::Niri,
            "scratchpad-toggle",
            &serde_json::json!({"name": "spotify"}),
        );
        assert_eq!(code, EXIT_UNSUPPORTED);
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn serve_request_focused_window_captures_json_data() {
        let runner = FakeRunner::new();
        runner.push_output(0, "*win-1\tExample\t[tile 800x600+10+20]\n");
        runner.push_output(0, "* DP-1: 1 [scrolling] (focused)\n");
        let (code, bytes) = run_request(
            &runner,
            Backend::Umbriel,
            "focused-window",
            &serde_json::json!({}),
        );
        assert_eq!(code, EXIT_OK);
        let data: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(data["id"], "win-1");
    }
}
