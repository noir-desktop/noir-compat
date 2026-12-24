# noir-compat

One CLI between `noir-shell` and the compositor. It speaks the IPC of
Umbriel, Niri and Hyprland and prints one normalized JSON, so no QML file
calls a compositor CLI directly and the shell runs on all three.

## Commands

- `noir-compat detect` prints `umbriel`, `niri`, `hyprland` or `unknown`.
  Detection order: `NOIR_COMPOSITOR` wins when set, then `NIRI_SOCKET`,
  then `HYPRLAND_INSTANCE_SIGNATURE`, otherwise `umbriel workspaces` must
  exit 0 within one second. Exit code is 0, except `unknown` which exits 4.
- `noir-compat capabilities` prints one JSON object
  `{"compositor":"…","corner_radius":bool,"output_position":bool,"workspace_events":bool,"blur_switch":bool,"keybinds":bool,"keybinds_list":bool,"shortcuts_inhibit":bool,"scratchpads":bool}`.
  Umbriel reports every flag true; Niri and Hyprland report true for
  `output_position`, `workspace_events` and writing the generated keybind
  file, plus live bind listing on Hyprland only; `scratchpads` is true on
  Umbriel and Hyprland, false on Niri, which has no scratchpad concept.
  Backend `unknown` reports every flag false. Exit code is always 0.

Exit codes are stable: `0` ok, `2` usage, `3` unsupported, `4` compositor
unreachable. On backend `unknown`, every compositor command exits 4.

## Daemon

`noir-compat serve` owns one Unix socket at
`$XDG_RUNTIME_DIR/noir-compat/noir-compat.sock` and answers the shell's
`hello` / `sub` / `req` protocol: pushed `workspaces`, `outputs` and
`windows` snapshots plus one request per command above. A second `serve` on the
same socket exits; the daemon stops after 60 idle seconds and the shell
restarts it on demand. Requests the compositor cannot answer fail with
`E_USAGE`, `E_UNSUPPORTED` or `E_UNREACHABLE` instead of hanging.

## Notes

- The CLI only runs compositor commands and listens on one local Unix
  socket. It sends nothing over the network.
- Hyprland 0.55 and later read a Lua config and take Lua dispatchers in
  `hyprctl dispatch`. The adapter detects that with `hyprctl eval` and uses
  the Lua forms, and keeps the legacy `dispatch` and `keyword` forms for
  older builds. The generated keybind file is `noir-shell-keybinds.lua`
  (loaded with `require`) when `~/.config/hypr/hyprland.lua` exists, and
  `noir-shell-keybinds.conf` otherwise.
- Install: build with `cargo build --release` and put `noir-compat` on `PATH`.
- `workspaces`, `outputs`, `windows` and `subscribe workspaces|outputs|windows`
  relay the compositor snapshots; `focused-window` prints the normalized object;
  `workspace-switch`, `session-quit`, `output-position`, `corner-radius`
  and `blur-enabled` run the matching compositor commands; `windows`,
  `scratchpad-toggle` and `window-focus` cover the window list
  (`scratchpad-toggle` exits 3 on Niri, which has no scratchpads);
  `keybinds` manages the generated keybind file and `shortcuts-inhibit-toggle`
  flips shortcut inhibition.
