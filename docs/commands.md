# Commands

Every command prints one normalized JSON object or line. Exit codes are stable: `0` ok, `2` usage, `3` unsupported, `4` compositor unreachable. On backend `unknown`, every compositor command exits 4.

## Detection

- `noir-compat detect` prints `umbriel`, `niri`, `hyprland` or `unknown`. Detection order: `NOIR_COMPOSITOR` wins when set, then `NIRI_SOCKET`, then `HYPRLAND_INSTANCE_SIGNATURE`, otherwise `umbriel workspaces` must exit 0 within one second. Exit code is 0, except `unknown`, which exits 4.
- `noir-compat capabilities` prints one JSON object:

  ```json
  {"compositor":"…","corner_radius":true,"output_position":true,"workspace_events":true,"blur_switch":true,"keybinds":true,"keybinds_list":true,"shortcuts_inhibit":true,"scratchpads":true}
  ```

  Umbriel reports every flag true. Niri and Hyprland report true for `output_position`, `workspace_events` and writing the generated keybind file, plus live bind listing on Hyprland only. `scratchpads` is true on Umbriel and Hyprland and false on Niri, which has no scratchpad concept. Backend `unknown` reports every flag false. Exit code is always 0.

## Snapshots and actions

| Command | What it does |
|---|---|
| `workspaces`, `outputs`, `windows` | Print the current snapshot. |
| `subscribe workspaces\|outputs\|windows` | Relay snapshots as the compositor changes. |
| `focused-window` | Print the focused window as a normalized object. |
| `workspace-switch` | Switch to a workspace. |
| `session-quit` | End the session. |
| `output-position` | Move an output. |
| `corner-radius`, `blur-enabled` | Set the window corner radius or the blur switch. |
| `window-focus` | Focus a window by id. |
| `scratchpad-toggle` | Show or hide a scratchpad. Exits 3 on Niri. |
| `keybinds` | Manage the generated keybind file. |
| `shortcuts-inhibit-toggle` | Flip shortcut inhibition. |

## Daemon

`noir-compat serve` owns one Unix socket at `$XDG_RUNTIME_DIR/noir-compat/noir-compat.sock` and answers the shell's `hello`, `sub` and `req` protocol: pushed `workspaces`, `outputs` and `windows` snapshots plus one request per command above. A second `serve` on the same socket exits. The daemon stops after 60 idle seconds and the shell restarts it on demand. Requests the compositor cannot answer fail with `E_USAGE`, `E_UNSUPPORTED` or `E_UNREACHABLE` instead of hanging.

## Hyprland

Hyprland 0.55 and later read a Lua config and take Lua dispatchers in `hyprctl dispatch`. The adapter detects that with `hyprctl eval` and uses the Lua forms, and keeps the legacy `dispatch` and `keyword` forms for older builds. The generated keybind file is `noir-shell-keybinds.lua` (loaded with `require`) when `~/.config/hypr/hyprland.lua` exists, and `noir-shell-keybinds.conf` otherwise.
