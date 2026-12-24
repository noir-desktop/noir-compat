//! `noir-compat`: one CLI for every compositor the shell supports.
//!
//! Subcommands print to stdout and use stable exit codes: `0` ok,
//! `2` usage, `3` unsupported, `4` compositor unreachable.

use cli::Command;
use detect::{detect, DetectError};
use noir_compat::backend::{
    self, Backend, RealRunner, EXIT_OK, EXIT_UNREACHABLE, EXIT_UNSUPPORTED, EXIT_USAGE,
};
use noir_compat::{cli, detect, hyprland, keybinds, niri, serve, umbriel};

fn cmd_detect() -> i32 {
    match detect() {
        Err(DetectError::InvalidOverride(value)) => {
            eprintln!("noir-compat: unknown compositor in NOIR_COMPOSITOR: {value}");
            EXIT_USAGE
        }
        Ok(backend) => {
            println!("{}", backend.name());
            if backend == Backend::Unknown {
                EXIT_UNREACHABLE
            } else {
                EXIT_OK
            }
        }
    }
}

fn cmd_capabilities() -> i32 {
    match detect() {
        Err(DetectError::InvalidOverride(value)) => {
            eprintln!("noir-compat: unknown compositor in NOIR_COMPOSITOR: {value}");
            EXIT_USAGE
        }
        Ok(backend) => match serde_json::to_string(&backend::capabilities_for(backend)) {
            Ok(line) => {
                println!("{line}");
                EXIT_OK
            }
            Err(error) => {
                eprintln!("noir-compat: cannot encode capabilities: {error}");
                EXIT_UNREACHABLE
            }
        },
    }
}

fn keybinds_home() -> Option<std::path::PathBuf> {
    match keybinds::config_home() {
        Some(home) => Some(home),
        None => {
            eprintln!("noir-compat: XDG_CONFIG_HOME is not set");
            None
        }
    }
}

fn cmd_keybinds_apply(
    runner: &RealRunner,
    handle: &mut dyn std::io::Write,
    backend: Backend,
) -> i32 {
    let Some(home) = keybinds_home() else {
        return EXIT_UNREACHABLE;
    };
    let Some(input) = keybinds::read_stdin() else {
        eprintln!("noir-compat: invalid keybinds document");
        return EXIT_USAGE;
    };
    keybinds::apply(runner, backend, &home, &input, handle)
}

fn cmd_keybinds_remove(
    _runner: &RealRunner,
    handle: &mut dyn std::io::Write,
    backend: Backend,
    chord: &str,
) -> i32 {
    let Some(home) = keybinds_home() else {
        return EXIT_UNREACHABLE;
    };
    keybinds::remove(backend, &home, chord, handle)
}

fn cmd_keybinds_status(handle: &mut dyn std::io::Write, backend: Backend, enable: bool) -> i32 {
    let Some(home) = keybinds_home() else {
        return EXIT_UNREACHABLE;
    };
    if enable {
        keybinds::enable_include(backend, &home, handle)
    } else {
        keybinds::include_status(backend, &home, handle)
    }
}

fn unsupported_on(backend: Backend) -> i32 {
    eprintln!(
        "noir-compat: this command is not supported on {}",
        backend.name()
    );
    EXIT_UNSUPPORTED
}

fn cmd_umbriel(
    runner: &RealRunner,
    handle: &mut dyn std::io::Write,
    backend: Backend,
    command: Command,
) -> i32 {
    match command {
        Command::Workspaces => umbriel::workspaces(runner, handle),
        Command::Outputs => umbriel::outputs(runner, handle),
        Command::FocusedWindow => umbriel::focused_window(runner, handle),
        Command::WorkspaceSwitch { index, output } => {
            umbriel::workspace_switch(runner, handle, &index.to_string(), &output)
        }
        Command::SessionQuit => umbriel::session_quit(runner, handle),
        Command::OutputPosition { triples } => umbriel::output_position(runner, handle, &triples),
        Command::CornerRadius { value } => {
            umbriel::corner_radius(runner, handle, &value.to_string())
        }
        Command::BlurEnabled { value } => {
            umbriel::blur_enabled(runner, handle, if value { "true" } else { "false" })
        }
        Command::Subscribe { topic } => umbriel::subscribe(runner, handle, topic),
        Command::Windows => umbriel::windows(runner, handle),
        Command::ScratchpadToggle { name } => umbriel::scratchpad_toggle(runner, handle, &name),
        Command::WindowFocus { id } => umbriel::window_focus(runner, handle, &id),
        Command::KeybindsApply => cmd_keybinds_apply(runner, handle, backend),
        Command::KeybindsList => keybinds::list(runner, backend, handle),
        Command::KeybindsRemove { chord } => cmd_keybinds_remove(runner, handle, backend, &chord),
        Command::KeybindsIncludeStatus => cmd_keybinds_status(handle, backend, false),
        Command::KeybindsEnableInclude => cmd_keybinds_status(handle, backend, true),
        Command::ShortcutsInhibitToggle => {
            keybinds::shortcuts_inhibit_toggle(runner, backend, handle)
        }
        Command::Serve | Command::Detect | Command::Capabilities => EXIT_USAGE,
    }
}

fn cmd_niri(
    runner: &RealRunner,
    handle: &mut dyn std::io::Write,
    backend: Backend,
    command: Command,
) -> i32 {
    match command {
        Command::Workspaces => niri::workspaces(runner, handle),
        Command::Outputs => niri::outputs(runner, handle),
        Command::FocusedWindow => niri::focused_window(runner, handle),
        Command::WorkspaceSwitch { index, output } => {
            niri::workspace_switch(runner, handle, &index.to_string(), &output)
        }
        Command::SessionQuit => niri::session_quit(runner, handle),
        Command::OutputPosition { triples } => niri::output_position(runner, handle, &triples),
        Command::CornerRadius { value } => niri::corner_radius(runner, handle, &value.to_string()),
        Command::BlurEnabled { value } => {
            niri::blur_enabled(runner, handle, if value { "true" } else { "false" })
        }
        Command::Subscribe { topic } => niri::subscribe(runner, handle, topic),
        Command::Windows | Command::ScratchpadToggle { .. } | Command::WindowFocus { .. } => {
            unsupported_on(Backend::Niri)
        }
        Command::KeybindsApply => cmd_keybinds_apply(runner, handle, backend),
        Command::KeybindsList => keybinds::list(runner, backend, handle),
        Command::KeybindsRemove { chord } => cmd_keybinds_remove(runner, handle, backend, &chord),
        Command::KeybindsIncludeStatus => cmd_keybinds_status(handle, backend, false),
        Command::KeybindsEnableInclude => cmd_keybinds_status(handle, backend, true),
        Command::ShortcutsInhibitToggle => {
            keybinds::shortcuts_inhibit_toggle(runner, backend, handle)
        }
        Command::Serve | Command::Detect | Command::Capabilities => EXIT_USAGE,
    }
}

fn cmd_hyprland(
    runner: &RealRunner,
    handle: &mut dyn std::io::Write,
    backend: Backend,
    command: Command,
) -> i32 {
    match command {
        Command::Workspaces => hyprland::workspaces(runner, handle),
        Command::Outputs => hyprland::outputs(runner, handle),
        Command::FocusedWindow => hyprland::focused_window(runner, handle),
        Command::WorkspaceSwitch { index, output } => {
            hyprland::workspace_switch(runner, handle, &index.to_string(), &output)
        }
        Command::SessionQuit => hyprland::session_quit(runner, handle),
        Command::OutputPosition { triples } => hyprland::output_position(runner, handle, &triples),
        Command::CornerRadius { value } => {
            hyprland::corner_radius(runner, handle, &value.to_string())
        }
        Command::BlurEnabled { value } => {
            hyprland::blur_enabled(runner, handle, if value { "true" } else { "false" })
        }
        Command::Subscribe { topic } => hyprland::subscribe(runner, handle, topic),
        Command::Windows | Command::ScratchpadToggle { .. } | Command::WindowFocus { .. } => {
            unsupported_on(Backend::Hyprland)
        }
        Command::KeybindsApply => cmd_keybinds_apply(runner, handle, backend),
        Command::KeybindsList => keybinds::list(runner, backend, handle),
        Command::KeybindsRemove { chord } => cmd_keybinds_remove(runner, handle, backend, &chord),
        Command::KeybindsIncludeStatus => cmd_keybinds_status(handle, backend, false),
        Command::KeybindsEnableInclude => cmd_keybinds_status(handle, backend, true),
        Command::ShortcutsInhibitToggle => {
            keybinds::shortcuts_inhibit_toggle(runner, backend, handle)
        }
        Command::Serve | Command::Detect | Command::Capabilities => EXIT_USAGE,
    }
}

fn cmd_compositor(command: Command) -> i32 {
    let backend = match detect() {
        Err(DetectError::InvalidOverride(value)) => {
            eprintln!("noir-compat: unknown compositor in NOIR_COMPOSITOR: {value}");
            return EXIT_USAGE;
        }
        Ok(backend) => backend,
    };
    if backend == Backend::Unknown {
        eprintln!("noir-compat: no compositor found");
        return EXIT_UNREACHABLE;
    }
    let runner = RealRunner;
    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    match backend {
        Backend::Umbriel => cmd_umbriel(&runner, &mut handle, backend, command),
        Backend::Niri => cmd_niri(&runner, &mut handle, backend, command),
        Backend::Hyprland => cmd_hyprland(&runner, &mut handle, backend, command),
        Backend::Unknown => EXIT_UNREACHABLE,
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let command = match cli::parse(&argv) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("{message}");
            eprintln!(
                "usage: noir-compat <detect|capabilities|serve|workspaces|outputs|focused-window|workspace-switch|session-quit|output-position|corner-radius|blur-enabled|windows|scratchpad-toggle|window-focus|subscribe> [args]"
            );
            std::process::exit(EXIT_USAGE);
        }
    };
    let code = match command {
        Command::Detect => cmd_detect(),
        Command::Capabilities => cmd_capabilities(),
        Command::Serve => serve::serve(),
        rest => cmd_compositor(rest),
    };
    std::process::exit(code);
}
