# noir-compat

One CLI that speaks the IPC of Umbriel, Niri and Hyprland and prints one normalized JSON.

## Why

A shell that talks to its compositor directly ends up with `umbriel`, `niri msg` and `hyprctl` calls scattered through its code, each with its own output format and its own failure modes. Porting to a second compositor then means touching every call site, and a compositor update breaks the shell in places nobody remembers. noir-compat is the single place that knows each compositor. [noir-shell](https://github.com/noir-desktop/noir-shell) calls one CLI with one JSON format, so it runs on all three, and a compositor change is fixed once, here.

It is built for noir-shell. The JSON follows the Umbriel format, so a script can use it too.

> Early development: the Umbriel adapter is the daily target, Niri and Hyprland are newer.

## Install

Requires a recent stable Rust toolchain (edition 2021).

```bash
cargo install --git https://github.com/noir-desktop/noir-compat
```

Or from a checkout:

```bash
cargo build --release
install -Dm755 target/release/noir-compat ~/.local/bin/noir-compat
```

The binary must be on the `PATH` of the program that calls it. noir-shell starts the daemon itself and logs `noir-compat not found` when the binary is missing.

## Usage

Ask which compositor it found and what that compositor can do:

```bash
noir-compat detect
noir-compat capabilities
```

```text
umbriel
{"compositor":"umbriel","corner_radius":true,"output_position":true,"workspace_events":true,"blur_switch":true,"keybinds":true,"keybinds_list":true,"shortcuts_inhibit":true,"scratchpads":true}
```

Read the current state, or follow it as it changes:

```bash
noir-compat workspaces
noir-compat subscribe windows
```

Exit codes are stable: `0` ok, `2` usage, `3` unsupported by this compositor, `4` compositor unreachable. Every command, the daemon protocol and the Hyprland Lua handling are in [docs/commands.md](docs/commands.md).

## Security

noir-compat makes no network calls. It runs the compositor's own CLI (`umbriel`, `niri` or `hyprctl`) and, for `keybinds`, writes a generated keybind file under the compositor's config directory. `noir-compat serve` listens on one Unix socket at `$XDG_RUNTIME_DIR/noir-compat/noir-compat.sock`, in a directory with mode `0700` and a socket with mode `0600`, so only your user can reach it. The daemon exits after 60 idle seconds.

## Contributing

Issues and pull requests are welcome. Run `cargo test`, `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` before you open a pull request.

## License

MIT, Fernando Moreira. See [LICENSE](LICENSE).
