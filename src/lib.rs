//! `noir-compat`: one CLI for every compositor the shell supports.
//!
//! The binary in `main.rs` parses arguments and dispatches to one
//! adapter; the library exposes the same pieces to integration tests.

pub mod backend;
pub mod cli;
pub mod detect;
pub mod hyprland;
pub mod keybinds;
pub mod model;
pub mod niri;
pub mod proto;
pub mod serve;
pub mod umbriel;
