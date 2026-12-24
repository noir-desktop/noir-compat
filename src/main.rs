//! `noir-compat`: one CLI for every compositor the shell supports.
//!
//! Subcommands print to stdout and use stable exit codes: `0` ok,
//! `2` usage, `3` unsupported, `4` compositor unreachable.

mod backend;
mod cli;
mod detect;
mod model;
mod umbriel;

use backend::{Backend, RealRunner, EXIT_OK, EXIT_UNREACHABLE, EXIT_UNSUPPORTED, EXIT_USAGE};
use cli::Command;
use detect::{detect, DetectError};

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
    if backend != Backend::Umbriel {
        eprintln!(
            "noir-compat: this command is not supported on {}",
            backend.name()
        );
        return EXIT_UNSUPPORTED;
    }
    let runner = RealRunner;
    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    match command {
        Command::Workspaces => umbriel::workspaces(&runner, &mut handle),
        Command::Outputs => umbriel::outputs(&runner, &mut handle),
        Command::FocusedWindow => umbriel::focused_window(&runner, &mut handle),
        Command::WorkspaceSwitch { index, output } => {
            umbriel::workspace_switch(&runner, &mut handle, &index.to_string(), &output)
        }
        Command::SessionQuit => umbriel::session_quit(&runner, &mut handle),
        Command::OutputPosition { triples } => {
            umbriel::output_position(&runner, &mut handle, &triples)
        }
        Command::CornerRadius { value } => {
            umbriel::corner_radius(&runner, &mut handle, &value.to_string())
        }
        Command::BlurEnabled { value } => {
            umbriel::blur_enabled(&runner, &mut handle, if value { "true" } else { "false" })
        }
        Command::Subscribe { topic } => umbriel::subscribe(&runner, &mut handle, topic),
        Command::Windows => umbriel::windows(&runner, &mut handle),
        Command::ScratchpadToggle { name } => {
            umbriel::scratchpad_toggle(&runner, &mut handle, &name)
        }
        Command::WindowFocus { id } => umbriel::window_focus(&runner, &mut handle, &id),
        Command::Detect | Command::Capabilities => EXIT_USAGE,
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let command = match cli::parse(&argv) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("{message}");
            eprintln!(
                "usage: noir-compat <detect|capabilities|workspaces|outputs|focused-window|workspace-switch|session-quit|output-position|corner-radius|blur-enabled|windows|scratchpad-toggle|window-focus|subscribe> [args]"
            );
            std::process::exit(EXIT_USAGE);
        }
    };
    let code = match command {
        Command::Detect => cmd_detect(),
        Command::Capabilities => cmd_capabilities(),
        rest => cmd_compositor(rest),
    };
    std::process::exit(code);
}
