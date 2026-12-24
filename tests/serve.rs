//! End-to-end daemon test: one `serve_with` on a temporary folder
//! with a fake Niri runner, driven over the real Unix socket.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use noir_compat::backend::{Backend, CmdOutput, Runner};
use noir_compat::serve;

const WS_FIXTURE: &str = include_str!("fixtures/niri/workspaces.json");
const WIN_FIXTURE: &str = include_str!("fixtures/niri/windows.json");
const OUT_FIXTURE: &str = include_str!("fixtures/niri/outputs.json");
const FOCUSED_OUT_FIXTURE: &str = include_str!("fixtures/niri/focused-output.json");

/// Infinite fake: every query answers from the fixtures, so watchers
/// never run dry no matter how often they poll.
struct FakeRunner;

impl Runner for FakeRunner {
    fn status(&self, _prog: &str, _args: &[&str], _timeout: Duration) -> Option<i32> {
        Some(0)
    }

    fn output(&self, prog: &str, args: &[&str], _timeout: Duration) -> Option<CmdOutput> {
        let text = match (prog, args) {
            ("niri", ["msg", "--json", "workspaces"]) => WS_FIXTURE,
            ("niri", ["msg", "--json", "windows"]) => WIN_FIXTURE,
            ("niri", ["msg", "--json", "outputs"]) => OUT_FIXTURE,
            ("niri", ["msg", "--json", "focused-output"]) => FOCUSED_OUT_FIXTURE,
            _ => return None,
        };
        Some(CmdOutput {
            code: 0,
            stdout: text.to_string(),
        })
    }

    fn first_line(&self, _prog: &str, _args: &[&str], _timeout: Duration) -> Option<String> {
        None
    }

    fn stream(&self, _prog: &str, _args: &[&str], _emit: &mut dyn FnMut(&str)) -> Option<i32> {
        None
    }
}

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn temp_dir() -> std::path::PathBuf {
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("noir-compat-serve-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Client {
    fn connect(sock: &std::path::Path) -> Self {
        let stream = UnixStream::connect(sock).expect("daemon socket accepts");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let writer = stream.try_clone().unwrap();
        Client {
            reader: BufReader::new(stream),
            writer,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.writer, "{line}").unwrap();
    }

    fn recv(&mut self) -> serde_json::Value {
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(line.trim()).expect("daemon replies JSON")
    }
}

fn start_daemon(dir: &std::path::Path) -> std::thread::JoinHandle<i32> {
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        let runner: Arc<dyn Runner + Send + Sync> = Arc::new(FakeRunner);
        serve::serve_with(runner, Backend::Niri, &dir, Duration::from_secs(2))
    })
}

fn wait_for_socket(dir: &std::path::Path) -> std::path::PathBuf {
    let sock = dir.join("noir-compat.sock");
    for _ in 0..100 {
        if UnixStream::connect(&sock).is_ok() {
            return sock;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("daemon did not bind its socket");
}

#[test]
fn serve_handshake_subscribe_and_requests() {
    let dir = temp_dir();
    let server = start_daemon(&dir);
    let sock = wait_for_socket(&dir);

    let mut client = Client::connect(&sock);
    client.send(r#"{"op":"hello","proto":"noir-compat/1"}"#);
    let hello = client.recv();
    assert_eq!(hello["op"], "hello");
    assert_eq!(hello["proto"], "noir-compat/1");
    assert_eq!(hello["compositor"], "niri");
    assert_eq!(hello["capabilities"]["output_position"], true);

    client.send(r#"{"id":1,"op":"sub","topic":"workspaces"}"#);
    let ack = client.recv();
    assert_eq!(ack, serde_json::json!({"id": 1, "ok": true}));
    let snapshot = client.recv();
    assert_eq!(snapshot["event"], "workspaces");
    assert_eq!(snapshot["data"].as_array().unwrap().len(), 3);

    client.send(r#"{"id":2,"op":"sub","topic":"outputs"}"#);
    let ack = client.recv();
    assert_eq!(ack["id"], 2);
    let outputs = client.recv();
    assert_eq!(outputs["event"], "outputs");

    client.send(
        r#"{"id":3,"op":"req","cmd":"workspace-switch","args":{"index":"0","output":"DP-1"}}"#,
    );
    let bad_switch = client.recv();
    assert_eq!(bad_switch["id"], 3);
    assert_eq!(bad_switch["ok"], false);
    assert_eq!(bad_switch["code"], "E_USAGE");

    client.send(r#"{"id":4,"op":"req","cmd":"corner-radius","args":{"value":"12"}}"#);
    let unsupported = client.recv();
    assert_eq!(unsupported["ok"], false);
    assert_eq!(unsupported["code"], "E_UNSUPPORTED");

    client.send(r#"{"id":5,"op":"req","cmd":"session-quit","args":{}}"#);
    let quit = client.recv();
    assert_eq!(quit, serde_json::json!({"id": 5, "ok": true}));

    client.send(r#"{"id":6,"op":"sub","topic":"windows"}"#);
    let ack = client.recv();
    assert_eq!(ack, serde_json::json!({"id": 6, "ok": true}));
    let windows = client.recv();
    assert_eq!(windows["topic"], "windows");
    assert_eq!(windows["event"], "windows");
    assert_eq!(windows["data"].as_array().unwrap().len(), 3);

    client.send(r#"{"id":7,"op":"req","cmd":"window-focus","args":{"id":"11"}}"#);
    let focus = client.recv();
    assert_eq!(focus, serde_json::json!({"id": 7, "ok": true}));

    client.send(r#"{"id":8,"op":"req","cmd":"scratchpad-toggle","args":{"name":"spotify"}}"#);
    let scratchpad = client.recv();
    assert_eq!(scratchpad["ok"], false);
    assert_eq!(scratchpad["code"], "E_UNSUPPORTED");

    drop(client);
    assert_eq!(server.join().unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn serve_rejects_wrong_protocol_and_closes() {
    let dir = temp_dir();
    let server = start_daemon(&dir);
    let sock = wait_for_socket(&dir);

    let mut client = Client::connect(&sock);
    client.send(r#"{"op":"hello","proto":"noir-compat/0"}"#);
    let reply = client.recv();
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["code"], "E_PROTO");
    let mut line = String::new();
    assert_eq!(client.reader.read_line(&mut line).unwrap(), 0);

    drop(client);
    assert_eq!(server.join().unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn serve_second_instance_exits_zero_and_replaces_stale_files() {
    let dir = temp_dir();
    let server = start_daemon(&dir);
    let sock = wait_for_socket(&dir);

    let runner: Arc<dyn Runner + Send + Sync> = Arc::new(FakeRunner);
    assert_eq!(
        serve::serve_with(runner, Backend::Niri, &dir, Duration::from_secs(2)),
        0
    );
    assert!(sock.exists());

    // Drop the daemon by closing its only client and waiting out idle.
    {
        let _client = Client::connect(&sock);
    }
    server.join().unwrap();

    // A stale file is not a live socket: the next serve replaces it.
    let _ = std::fs::remove_file(&sock);
    std::fs::write(&sock, "stale").unwrap();
    let runner: Arc<dyn Runner + Send + Sync> = Arc::new(FakeRunner);
    let dir_clone = dir.clone();
    let stale = std::thread::spawn(move || {
        serve::serve_with(runner, Backend::Niri, &dir_clone, Duration::from_secs(1))
    });
    let live = wait_for_socket(&dir);
    let mut client = Client::connect(&live);
    client.send(r#"{"op":"hello","proto":"noir-compat/1"}"#);
    assert_eq!(client.recv()["compositor"], "niri");
    drop(client);
    assert_eq!(stale.join().unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn serve_binary_binds_a_socket_file_under_the_runtime_dir() {
    use std::os::unix::fs::FileTypeExt;
    use std::process::{Command, Stdio};

    let dir = temp_dir();
    let mut child = Command::new(env!("CARGO_BIN_EXE_noir-compat"))
        .arg("serve")
        .env("XDG_RUNTIME_DIR", &dir)
        .env("NOIR_COMPOSITOR", "niri")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("serve binary starts");
    let sock = dir.join("noir-compat").join("noir-compat.sock");
    let sock = (0..100)
        .find_map(|_| {
            if UnixStream::connect(&sock).is_ok() {
                return Some(sock.clone());
            }
            if let Ok(Some(status)) = child.try_wait() {
                let mut err = String::new();
                if let Some(stderr) = child.stderr.as_mut() {
                    use std::io::Read;
                    let _ = stderr.read_to_string(&mut err);
                }
                panic!("serve exited early: {status} stderr: {err}");
            }
            std::thread::sleep(Duration::from_millis(50));
            None
        })
        .expect("daemon did not bind its socket");
    assert!(
        std::fs::symlink_metadata(&sock)
            .unwrap()
            .file_type()
            .is_socket(),
        "serve binds a socket, not a folder"
    );

    let mut client = Client::connect(&sock);
    client.send(r#"{"op":"hello","proto":"noir-compat/1"}"#);
    let hello = client.recv();
    assert_eq!(hello["compositor"], "niri");
    client.send(r#"{"id":1,"op":"sub","topic":"workspaces"}"#);
    assert_eq!(client.recv()["ok"], true);

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn serve_locks_down_its_folder() {
    let dir = temp_dir();
    let server = start_daemon(&dir);
    wait_for_socket(&dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
    // No clients: the daemon exits on its idle timeout.
    assert_eq!(server.join().unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}
