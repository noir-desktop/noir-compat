//! Hand-written argument parsing for `noir-compat`.
//!
//! Shape and value errors both report usage: nothing reaches a compositor
//! command before every argument validates.

use crate::{keybinds, model};

/// One validated CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Detect,
    Capabilities,
    Serve,
    Workspaces,
    Outputs,
    FocusedWindow,
    WorkspaceSwitch { index: i64, output: String },
    SessionQuit,
    OutputPosition { triples: Vec<(String, i64, i64)> },
    CornerRadius { value: u32 },
    BlurEnabled { value: bool },
    Windows,
    ScratchpadToggle { name: String },
    WindowFocus { id: String },
    KeybindsApply,
    KeybindsList,
    KeybindsRemove { chord: String },
    KeybindsIncludeStatus,
    KeybindsEnableInclude,
    ShortcutsInhibitToggle,
    Subscribe { topic: SubscribeTopic },
}

/// The topics `subscribe` relays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscribeTopic {
    Workspaces,
    Outputs,
    Windows,
}

impl SubscribeTopic {
    fn name(&self) -> &'static str {
        match self {
            SubscribeTopic::Workspaces => "workspaces",
            SubscribeTopic::Outputs => "outputs",
            SubscribeTopic::Windows => "windows",
        }
    }
}

/// Parse `argv` (with the program name first) into one [`Command`].
/// `Err` carries the usage message for exit code 2.
pub fn parse(argv: &[String]) -> Result<Command, String> {
    let args: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
    let [name, rest @ ..] = args.as_slice() else {
        return Err(usage());
    };
    match *name {
        "detect" if rest.is_empty() => Ok(Command::Detect),
        "capabilities" if rest.is_empty() => Ok(Command::Capabilities),
        "serve" if rest.is_empty() => Ok(Command::Serve),
        "workspaces" if rest.is_empty() => Ok(Command::Workspaces),
        "outputs" if rest.is_empty() => Ok(Command::Outputs),
        "focused-window" if rest.is_empty() => Ok(Command::FocusedWindow),
        "session-quit" if rest.is_empty() => Ok(Command::SessionQuit),
        "workspace-switch" => parse_switch(rest),
        "output-position" => parse_position(rest),
        "corner-radius" => parse_radius(rest),
        "blur-enabled" => parse_blur(rest),
        "windows" if rest.is_empty() => Ok(Command::Windows),
        "scratchpad-toggle" => parse_scratchpad_toggle(rest),
        "window-focus" => parse_window_focus(rest),
        "keybinds" => parse_keybinds(rest),
        "shortcuts-inhibit-toggle" if rest.is_empty() => Ok(Command::ShortcutsInhibitToggle),
        "subscribe" => parse_subscribe(rest),
        _ => Err(usage()),
    }
}

fn usage() -> String {
    "usage: noir-compat <detect|capabilities|serve|workspaces|outputs|focused-window|workspace-switch|session-quit|output-position|corner-radius|blur-enabled|windows|scratchpad-toggle|window-focus|keybinds|shortcuts-inhibit-toggle|subscribe> [args]".to_string()
}

fn parse_switch(rest: &[&str]) -> Result<Command, String> {
    if let ["--index", index, "--output", output] = rest {
        let Some(index) = model::parse_workspace_index(index) else {
            return Err(format!("noir-compat: invalid workspace index: {index}"));
        };
        if !model::is_valid_output_name(output) {
            return Err(format!("noir-compat: invalid output name: {output}"));
        }
        return Ok(Command::WorkspaceSwitch {
            index,
            output: output.to_string(),
        });
    }
    Err(usage())
}

fn parse_position(rest: &[&str]) -> Result<Command, String> {
    if rest.is_empty() || !rest.len().is_multiple_of(3) {
        return Err(usage());
    }
    let mut triples = Vec::new();
    for chunk in rest.chunks_exact(3) {
        let [name, x, y] = chunk else {
            return Err(usage());
        };
        if !model::is_valid_output_name(name) {
            return Err(format!("noir-compat: invalid output name: {name}"));
        }
        let (Some(x), Some(y)) = (model::parse_position(x), model::parse_position(y)) else {
            return Err(format!("noir-compat: invalid position: {x} {y}"));
        };
        triples.push((name.to_string(), x, y));
    }
    Ok(Command::OutputPosition { triples })
}

fn parse_radius(rest: &[&str]) -> Result<Command, String> {
    if let [value] = rest {
        if let Some(radius) = model::parse_corner_radius(value) {
            return Ok(Command::CornerRadius { value: radius });
        }
        return Err(format!("noir-compat: invalid corner radius: {value}"));
    }
    Err(usage())
}

fn parse_blur(rest: &[&str]) -> Result<Command, String> {
    if let [value] = rest {
        match *value {
            "true" => return Ok(Command::BlurEnabled { value: true }),
            "false" => return Ok(Command::BlurEnabled { value: false }),
            _ => return Err(format!("noir-compat: invalid blur value: {value}")),
        }
    }
    Err(usage())
}

fn parse_scratchpad_toggle(rest: &[&str]) -> Result<Command, String> {
    if let [name] = rest {
        if model::is_valid_scratchpad_name(name) {
            return Ok(Command::ScratchpadToggle {
                name: name.to_string(),
            });
        }
        return Err(format!("noir-compat: invalid scratchpad name: {name}"));
    }
    Err(usage())
}

fn parse_window_focus(rest: &[&str]) -> Result<Command, String> {
    if let [id] = rest {
        if model::is_valid_window_id(id) {
            return Ok(Command::WindowFocus { id: id.to_string() });
        }
        return Err(format!("noir-compat: invalid window id: {id}"));
    }
    Err(usage())
}

fn parse_keybinds(rest: &[&str]) -> Result<Command, String> {
    let [sub, extra @ ..] = rest else {
        return Err(usage());
    };
    match (*sub, extra) {
        ("apply", []) => Ok(Command::KeybindsApply),
        ("list", []) => Ok(Command::KeybindsList),
        ("remove", [chord]) => match keybinds::parse_chord(chord) {
            Some(valid) => Ok(Command::KeybindsRemove { chord: valid }),
            None => Err(format!("noir-compat: invalid chord: {chord}")),
        },
        ("include-status", []) => Ok(Command::KeybindsIncludeStatus),
        ("enable-include", []) => Ok(Command::KeybindsEnableInclude),
        _ => Err(usage()),
    }
}

fn parse_subscribe(rest: &[&str]) -> Result<Command, String> {
    if let [topic] = rest {
        match *topic {
            "workspaces" => {
                return Ok(Command::Subscribe {
                    topic: SubscribeTopic::Workspaces,
                });
            }
            "outputs" => {
                return Ok(Command::Subscribe {
                    topic: SubscribeTopic::Outputs,
                });
            }
            "windows" => {
                return Ok(Command::Subscribe {
                    topic: SubscribeTopic::Windows,
                });
            }
            _ => return Err(format!("noir-compat: invalid topic: {topic}")),
        }
    }
    Err(usage())
}

/// The topic name the adapter subscribes to.
pub fn topic_name(topic: SubscribeTopic) -> &'static str {
    topic.name()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn cli_parses_bare_subcommands() {
        assert_eq!(parse(&argv(&["noir-compat", "serve"])), Ok(Command::Serve));
        assert_eq!(
            parse(&argv(&["noir-compat", "detect"])),
            Ok(Command::Detect)
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "workspaces"])),
            Ok(Command::Workspaces)
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "outputs"])),
            Ok(Command::Outputs)
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "focused-window"])),
            Ok(Command::FocusedWindow)
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "session-quit"])),
            Ok(Command::SessionQuit)
        );
    }

    #[test]
    fn cli_parses_workspace_switch() {
        assert_eq!(
            parse(&argv(&[
                "noir-compat",
                "workspace-switch",
                "--index",
                "3",
                "--output",
                "DP-1",
            ])),
            Ok(Command::WorkspaceSwitch {
                index: 3,
                output: "DP-1".to_string(),
            })
        );
    }

    #[test]
    fn cli_rejects_workspace_switch_range_and_names() {
        assert!(parse(&argv(&[
            "noir-compat",
            "workspace-switch",
            "--index",
            "0",
            "--output",
            "DP-1",
        ]))
        .is_err());
        assert!(parse(&argv(&[
            "noir-compat",
            "workspace-switch",
            "--index",
            "3",
            "--output",
            "DP 1",
        ]))
        .is_err());
        assert!(parse(&argv(&["noir-compat", "workspace-switch", "--index", "3"])).is_err());
    }

    #[test]
    fn cli_parses_output_position_triples() {
        assert_eq!(
            parse(&argv(&[
                "noir-compat",
                "output-position",
                "DP-1",
                "100",
                "0"
            ])),
            Ok(Command::OutputPosition {
                triples: vec![("DP-1".to_string(), 100, 0)],
            })
        );
        assert!(parse(&argv(&["noir-compat", "output-position", "DP-1", "100"])).is_err());
        assert!(parse(&argv(&[
            "noir-compat",
            "output-position",
            "DP-1",
            "100001",
            "0",
        ]))
        .is_err());
    }

    #[test]
    fn cli_parses_radius_blur_and_subscribe() {
        assert_eq!(
            parse(&argv(&["noir-compat", "corner-radius", "12"])),
            Ok(Command::CornerRadius { value: 12 })
        );
        assert!(parse(&argv(&["noir-compat", "corner-radius", "-1"])).is_err());
        assert_eq!(
            parse(&argv(&["noir-compat", "blur-enabled", "true"])),
            Ok(Command::BlurEnabled { value: true })
        );
        assert!(parse(&argv(&["noir-compat", "blur-enabled", "yes"])).is_err());
        assert_eq!(
            parse(&argv(&["noir-compat", "subscribe", "workspaces"])),
            Ok(Command::Subscribe {
                topic: SubscribeTopic::Workspaces,
            })
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "subscribe", "windows"])),
            Ok(Command::Subscribe {
                topic: SubscribeTopic::Windows,
            })
        );
        assert!(parse(&argv(&["noir-compat", "subscribe", "overview"])).is_err());
    }

    #[test]
    fn cli_parses_windows_and_scratchpad_commands() {
        assert_eq!(
            parse(&argv(&["noir-compat", "windows"])),
            Ok(Command::Windows)
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "scratchpad-toggle", "spotify"])),
            Ok(Command::ScratchpadToggle {
                name: "spotify".to_string(),
            })
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "window-focus", "7e89b75f"])),
            Ok(Command::WindowFocus {
                id: "7e89b75f".to_string(),
            })
        );
        assert!(parse(&argv(&["noir-compat", "scratchpad-toggle", "has space"])).is_err());
        assert!(parse(&argv(&["noir-compat", "scratchpad-toggle"])).is_err());
        assert!(parse(&argv(&["noir-compat", "window-focus", "has space"])).is_err());
        assert!(parse(&argv(&["noir-compat", "window-focus"])).is_err());
    }

    #[test]
    fn cli_parses_keybinds_and_inhibit_commands() {
        assert_eq!(
            parse(&argv(&["noir-compat", "keybinds", "apply"])),
            Ok(Command::KeybindsApply)
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "keybinds", "list"])),
            Ok(Command::KeybindsList)
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "keybinds", "remove", "Super+Space"])),
            Ok(Command::KeybindsRemove {
                chord: "Super+Space".to_string(),
            })
        );
        assert!(parse(&argv(&["noir-compat", "keybinds", "remove", ""])).is_err());
        assert!(parse(&argv(&["noir-compat", "keybinds", "remove"])).is_err());
        assert_eq!(
            parse(&argv(&["noir-compat", "keybinds", "include-status"])),
            Ok(Command::KeybindsIncludeStatus)
        );
        assert_eq!(
            parse(&argv(&["noir-compat", "keybinds", "enable-include"])),
            Ok(Command::KeybindsEnableInclude)
        );
        assert!(parse(&argv(&["noir-compat", "keybinds", "frobnicate"])).is_err());
        assert_eq!(
            parse(&argv(&["noir-compat", "shortcuts-inhibit-toggle"])),
            Ok(Command::ShortcutsInhibitToggle)
        );
    }

    #[test]
    fn cli_rejects_unknown_commands_and_extras() {
        assert!(parse(&argv(&["noir-compat"])).is_err());
        assert!(parse(&argv(&["noir-compat", "frobnicate"])).is_err());
        assert!(parse(&argv(&["noir-compat", "detect", "extra"])).is_err());
    }
}
