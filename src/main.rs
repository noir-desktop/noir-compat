//! `noir-compat`: one CLI for every compositor the shell supports.
//!
//! Subcommands print to stdout and use stable exit codes: `0` ok,
//! `2` usage, `3` unsupported, `4` compositor unreachable.

mod backend;
mod detect;

use backend::{capabilities_for, EXIT_OK, EXIT_UNREACHABLE, EXIT_USAGE};
use detect::{detect, DetectError};

fn usage() -> i32 {
    eprintln!("usage: noir-compat <detect|capabilities>");
    EXIT_USAGE
}

fn cmd_detect(extra: Option<String>) -> i32 {
    if extra.is_some() {
        return usage();
    }
    match detect() {
        Err(DetectError::InvalidOverride(value)) => {
            eprintln!("noir-compat: unknown compositor in NOIR_COMPOSITOR: {value}");
            EXIT_USAGE
        }
        Ok(backend) => {
            println!("{}", backend.name());
            if backend == backend::Backend::Unknown {
                EXIT_UNREACHABLE
            } else {
                EXIT_OK
            }
        }
    }
}

fn cmd_capabilities(extra: Option<String>) -> i32 {
    if extra.is_some() {
        return usage();
    }
    match detect() {
        Err(DetectError::InvalidOverride(value)) => {
            eprintln!("noir-compat: unknown compositor in NOIR_COMPOSITOR: {value}");
            EXIT_USAGE
        }
        Ok(backend) => match serde_json::to_string(&capabilities_for(backend)) {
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

fn main() {
    let mut args = std::env::args().skip(1);
    let code = match args.next().as_deref() {
        Some("detect") => cmd_detect(args.next()),
        Some("capabilities") => cmd_capabilities(args.next()),
        _ => usage(),
    };
    std::process::exit(code);
}
