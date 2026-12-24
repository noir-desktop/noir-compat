//! Shell keybind files for every compositor.
//!
//! `keybinds apply` reads `{"entries":[{"id","chord","command","repeat"}]}`
//! on stdin and writes one generated file per compositor, atomically and
//! touching only that file. The Umbriel TOML matches
//! `renderUmbrielKeybindsToml` byte for byte; Niri gets a `binds` block
//! and Hyprland `bind` lines with the converted chords and spawn
//! actions. Only the shell's own entries land in the file: empty
//! chords stay unbound and unknown ids use their own command.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::backend::{Backend, Runner, EXIT_OK, EXIT_UNREACHABLE, EXIT_UNSUPPORTED, EXIT_USAGE};

/// Umbriel's generated file, included by its `config.toml`.
pub const GENERATED_UMBRIEL: &str = "keybinds.toml";
/// Niri's generated file, pulled in with `include`.
pub const GENERATED_NIRI: &str = "noir-shell-keybinds.kdl";
/// Hyprland's generated file, pulled in with `source`.
pub const GENERATED_HYPR: &str = "noir-shell-keybinds.conf";
/// The same file for Hyprland 0.55 and later, which reads a Lua config
/// (`hyprland.lua`) and loads this one with `require`.
pub const GENERATED_HYPR_LUA: &str = "noir-shell-keybinds.lua";
/// Longest accepted command, per the plan.
pub const MAX_COMMAND_LEN: usize = 512;
/// Longest accepted chord, mirroring the settings control.
pub const MAX_CHORD_LEN: usize = 64;
/// Longest accepted stdin document.
pub const MAX_INPUT: usize = 1024 * 1024;

/// One shell keybind entry: the settings slot, the shell chord, the
/// launcher command and whether the compositor repeats it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub chord: String,
    pub command: String,
    pub repeat: bool,
}

/// The shell's fixed slot actions. The launcher slot spawns its own
/// command; anything else spawns the entry command as given.
fn slot_action(id: &str, command: &str) -> Option<String> {
    match id {
        "sidebar" => Some("spawn qs -c noir-shell ipc call sidebar toggle".to_string()),
        "wallpaper" => Some("spawn qs -c noir-shell ipc call wallpaper toggle".to_string()),
        _ if !command.is_empty() => Some(format!("spawn {command}")),
        _ => None,
    }
}

fn failed(message: &str) -> i32 {
    eprintln!("noir-compat: {message}");
    EXIT_UNREACHABLE
}

/// The config folder from explicit inputs, so tests never touch the
/// process environment: `$XDG_CONFIG_HOME`, else `$HOME/.config`.
pub fn config_home_from(xdg_config_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    match (xdg_config_home, home) {
        (Some(dir), _) if !dir.is_empty() => Some(PathBuf::from(dir)),
        (_, Some(home)) if !home.is_empty() => Some(PathBuf::from(home).join(".config")),
        _ => None,
    }
}

/// The config folder for this process.
pub fn config_home() -> Option<PathBuf> {
    config_home_from(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// Validate one chord the way the settings control does: a short
/// string without control characters. Returns the trimmed chord.
pub fn parse_chord(raw: &str) -> Option<String> {
    let chord = raw.trim();
    if chord.is_empty()
        || chord.len() > MAX_CHORD_LEN
        || chord.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
    {
        return None;
    }
    Some(chord.to_string())
}

fn string_field(item: &serde_json::Value, key: &str) -> Option<String> {
    item.get(key)
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

/// Parse the `apply` document. `None` means usage error: not an
/// object, no entries array, or an entry that is not an object with
/// string fields and a boolean repeat.
pub fn parse_entries(input: &str) -> Option<Vec<Entry>> {
    let value: serde_json::Value = serde_json::from_str(input.trim()).ok()?;
    let items = value.get("entries")?.as_array()?;
    let mut entries = Vec::new();
    for item in items {
        let object = item.as_object()?;
        for key in ["id", "chord", "command"] {
            if let Some(field) = object.get(key) {
                if !field.is_string() {
                    return None;
                }
            }
        }
        if let Some(repeat) = object.get("repeat") {
            if !repeat.is_boolean() {
                return None;
            }
        }
        entries.push(Entry {
            id: string_field(item, "id").unwrap_or_default(),
            chord: string_field(item, "chord").unwrap_or_default(),
            command: string_field(item, "command").unwrap_or_default(),
            repeat: item
                .get("repeat")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
        });
    }
    Some(entries)
}

/// Read stdin up to [`MAX_INPUT`] bytes. `None` means it cannot be
/// read or is longer than the limit.
pub fn read_stdin() -> Option<String> {
    let mut input = String::new();
    std::io::stdin()
        .take((MAX_INPUT + 1) as u64)
        .read_to_string(&mut input)
        .ok()?;
    if input.len() > MAX_INPUT {
        return None;
    }
    Some(input)
}

/// Split a chord into its `+` parts, trimmed, empties dropped.
fn chord_parts(chord: &str) -> Vec<String> {
    chord
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Map one chord part to its Umbriel or Niri form: `Super` and `Mod`
/// both mean the super key, and the single-symbol keys use their long
/// lowercase names. Anything else passes through untouched.
fn convert_part_umbriel(part: &str) -> String {
    if part.eq_ignore_ascii_case("super") || part.eq_ignore_ascii_case("mod") {
        return "Mod".to_string();
    }
    match part {
        "\\" => return "backslash".to_string(),
        "/" => return "slash".to_string(),
        "-" => return "minus".to_string(),
        "=" => return "equal".to_string(),
        _ => {}
    }
    if part.eq_ignore_ascii_case("backslash") {
        return "backslash".to_string();
    }
    if part.eq_ignore_ascii_case("slash") {
        return "slash".to_string();
    }
    if part.eq_ignore_ascii_case("minus") {
        return "minus".to_string();
    }
    if part.eq_ignore_ascii_case("equal") {
        return "equal".to_string();
    }
    part.to_string()
}

/// Map one chord part to its Hyprland form: uppercase modifiers with
/// `Mod` meaning the super key, key names verbatim.
fn convert_part_hyprland(part: &str) -> String {
    if part.eq_ignore_ascii_case("super") || part.eq_ignore_ascii_case("mod") {
        return "SUPER".to_string();
    }
    if part.eq_ignore_ascii_case("ctrl") || part.eq_ignore_ascii_case("control") {
        return "CTRL".to_string();
    }
    if part.eq_ignore_ascii_case("alt") {
        return "ALT".to_string();
    }
    if part.eq_ignore_ascii_case("shift") {
        return "SHIFT".to_string();
    }
    part.to_string()
}

/// Convert a shell chord for the backend. Mirrors `toUmbrielChord`
/// for Umbriel and Niri; Hyprland uppercases its modifiers. Empty
/// chords convert to empty, like the settings renderer.
pub fn convert_chord(chord: &str, backend: Backend) -> String {
    let parts = chord_parts(chord);
    if parts.is_empty() {
        return String::new();
    }
    parts
        .iter()
        .map(|part| match backend {
            Backend::Hyprland => convert_part_hyprland(part),
            _ => convert_part_umbriel(part),
        })
        .collect::<Vec<String>>()
        .join("+")
}

/// Escape one TOML basic string, mirroring `escapeTomlString`.
pub fn escape_toml(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Escape one KDL string: backslashes and double quotes.
fn escape_kdl(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Validate one entry for `apply`. Empty chords stay unbound and skip
/// quietly; anything else must pass the chord, command length and
/// control character rules.
fn validate_entry(entry: &Entry) -> Result<bool, String> {
    if entry.chord.trim().is_empty() {
        return Ok(false);
    }
    if parse_chord(&entry.chord).is_none() {
        return Err(format!("invalid chord: {}", entry.chord));
    }
    if entry.command.len() > MAX_COMMAND_LEN
        || entry
            .command
            .bytes()
            .any(|byte| byte < 0x20 || byte == 0x7f)
    {
        return Err(format!("invalid command for {}", entry.id));
    }
    Ok(true)
}

/// The bound action for one entry, or `None` when the slot binds
/// nothing (empty launcher command or an id without a command).
fn bound_action(entry: &Entry) -> Option<String> {
    let command = entry
        .command
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ");
    if entry.id == "launcher" && command.is_empty() {
        return None;
    }
    slot_action(&entry.id, &command)
}

/// Render the Umbriel TOML, byte for byte what the settings page
/// used to write.
fn render_umbriel(entries: &[Entry]) -> Result<String, String> {
    let mut lines = vec![
        "# Generated by noir-shell Settings.".to_string(),
        "[keybinds]".to_string(),
    ];
    for entry in entries {
        if !validate_entry(entry)? {
            continue;
        }
        let chord = convert_chord(&entry.chord, Backend::Umbriel);
        if chord.is_empty() {
            continue;
        }
        let Some(action) = bound_action(entry) else {
            continue;
        };
        lines.push(format!(
            "\"{}\" = {{ action = \"{}\", repeat = {} }}",
            escape_toml(&chord),
            escape_toml(&action),
            entry.repeat
        ));
    }
    Ok(lines.join("\n") + "\n")
}

/// Render the Niri `binds` block with one spawn per entry.
fn render_niri(entries: &[Entry]) -> Result<String, String> {
    let mut lines = vec![
        "# Generated by noir-shell Settings.".to_string(),
        "binds {".to_string(),
    ];
    for entry in entries {
        if !validate_entry(entry)? {
            continue;
        }
        let chord = convert_chord(&entry.chord, Backend::Niri);
        if chord.is_empty() {
            continue;
        }
        let Some(action) = bound_action(entry) else {
            continue;
        };
        let argv = action.strip_prefix("spawn ").unwrap_or(&action);
        let words: Vec<String> = argv
            .split_whitespace()
            .map(|word| format!("\"{}\"", escape_kdl(word)))
            .collect();
        let repeat = if entry.repeat { "true" } else { "false" };
        lines.push(format!(
            "    {chord} repeat={repeat} {{ spawn {}; }}",
            words.join(" ")
        ));
    }
    lines.push("}".to_string());
    Ok(lines.join("\n") + "\n")
}

/// Render the Hyprland `bind` lines with one spawn per entry.
fn render_hyprland(entries: &[Entry]) -> Result<String, String> {
    let mut lines = vec!["# Generated by noir-shell Settings.".to_string()];
    for entry in entries {
        if !validate_entry(entry)? {
            continue;
        }
        let converted = convert_chord(&entry.chord, Backend::Hyprland);
        let parts = chord_parts(&converted);
        if parts.is_empty() {
            continue;
        }
        let key = parts.last().cloned().unwrap_or_default();
        let mods = parts[..parts.len().saturating_sub(1)].join("+");
        let Some(action) = bound_action(entry) else {
            continue;
        };
        let command = action.strip_prefix("spawn ").unwrap_or(&action);
        lines.push(format!("bind = {mods}, {key}, exec, {command}"));
    }
    Ok(lines.join("\n") + "\n")
}

/// Escape a value for a double-quoted Lua string. Control characters were
/// rejected by `validate_entry`, so only the quote and the backslash remain.
fn lua_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Render the Hyprland Lua binds with one `exec_cmd` per entry.
fn render_hyprland_lua(entries: &[Entry]) -> Result<String, String> {
    let mut lines = vec!["-- Generated by noir-shell Settings.".to_string()];
    for entry in entries {
        if !validate_entry(entry)? {
            continue;
        }
        let converted = convert_chord(&entry.chord, Backend::Hyprland);
        let parts = chord_parts(&converted);
        if parts.is_empty() {
            continue;
        }
        let Some(action) = bound_action(entry) else {
            continue;
        };
        let command = action.strip_prefix("spawn ").unwrap_or(&action);
        lines.push(format!(
            "hl.bind(\"{}\", hl.dsp.exec_cmd(\"{}\"))",
            lua_string(&parts.join(" + ")),
            lua_string(command)
        ));
    }
    Ok(lines.join("\n") + "\n")
}

/// Write one file atomically: temp file in the same folder, then
/// rename, so readers never see a half-written keybind file.
pub fn write_generated(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temp, content)?;
    std::fs::rename(&temp, path)
}

/// True when Hyprland reads a Lua config: `hypr/hyprland.lua` exists.
/// A config home without it keeps the legacy `hyprland.conf` files.
fn hypr_lua(config_home: &Path) -> bool {
    config_home.join("hypr").join("hyprland.lua").is_file()
}

/// The generated file name for this config home.
fn generated_file(backend: Backend, config_home: &Path) -> Option<&'static str> {
    if backend == Backend::Hyprland && hypr_lua(config_home) {
        return Some(GENERATED_HYPR_LUA);
    }
    generated_name(backend)
}

/// The compositor config file name for this config home.
fn config_file(backend: Backend, config_home: &Path) -> Option<&'static str> {
    if backend == Backend::Hyprland && hypr_lua(config_home) {
        return Some("hyprland.lua");
    }
    config_name(backend)
}

/// The generated file name per backend.
pub fn generated_name(backend: Backend) -> Option<&'static str> {
    match backend {
        Backend::Umbriel => Some(GENERATED_UMBRIEL),
        Backend::Niri => Some(GENERATED_NIRI),
        Backend::Hyprland => Some(GENERATED_HYPR),
        Backend::Unknown => None,
    }
}

/// The compositor config file holding the include line per backend.
fn config_name(backend: Backend) -> Option<&'static str> {
    match backend {
        Backend::Umbriel => Some("config.toml"),
        Backend::Niri => Some("config.kdl"),
        Backend::Hyprland => Some("hyprland.conf"),
        Backend::Unknown => None,
    }
}

/// The config folder per backend under the config home.
fn config_dir(backend: Backend) -> Option<&'static str> {
    match backend {
        Backend::Umbriel => Some("umbriel"),
        Backend::Niri => Some("niri"),
        Backend::Hyprland => Some("hypr"),
        Backend::Unknown => None,
    }
}

/// Apply the entries document to the backend's generated file.
/// Usage errors exit 2 and write nothing.
pub fn apply(
    runner: &dyn Runner,
    backend: Backend,
    config_home: &Path,
    input: &str,
    out: &mut dyn Write,
) -> i32 {
    let _ = (runner, out);
    let Some(name) = generated_file(backend, config_home) else {
        eprintln!("noir-compat: keybinds apply is not supported here");
        return EXIT_UNSUPPORTED;
    };
    let Some(entries) = parse_entries(input) else {
        eprintln!("noir-compat: invalid keybinds document");
        return EXIT_USAGE;
    };
    let rendered = match backend {
        Backend::Umbriel => render_umbriel(&entries),
        Backend::Niri => render_niri(&entries),
        Backend::Hyprland if hypr_lua(config_home) => render_hyprland_lua(&entries),
        Backend::Hyprland => render_hyprland(&entries),
        Backend::Unknown => return EXIT_UNREACHABLE,
    };
    let content = match rendered {
        Ok(content) => content,
        Err(message) => {
            eprintln!("noir-compat: {message}");
            return EXIT_USAGE;
        }
    };
    let dir = config_home.join(config_dir(backend).unwrap_or(""));
    if let Err(error) = write_generated(&dir.join(name), &content) {
        eprintln!("noir-compat: cannot write {name}: {error}");
        return EXIT_UNREACHABLE;
    }
    EXIT_OK
}

/// Read one file to string. Missing files read as empty.
fn read_file(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// True when the Umbriel config names the file in any quotes,
/// mirroring `hasUmbrielInclude`.
pub fn has_umbriel_include(config: &str, filename: &str) -> bool {
    config.contains(&format!("\"{filename}\"")) || config.contains(&format!("'{filename}'"))
}

/// Add the file to the Umbriel `[include.optional]` files once,
/// mirroring `addUmbrielInclude`.
pub fn add_umbriel_include(config: &str, filename: &str) -> String {
    if has_umbriel_include(config, filename) {
        return config.to_string();
    }
    if let Some(section) = config.find("[include.optional]") {
        let after = &config[section..];
        if let Some(files_at) = after.find("files") {
            let files_abs = section + files_at;
            if let Some(eq_at) = config[files_abs..].find('=') {
                let bracket_abs = files_abs + eq_at + 1;
                if let Some(open_at) = config[bracket_abs..].find('[') {
                    let inner_abs = bracket_abs + open_at + 1;
                    if let Some(close_at) = config[inner_abs..].find(']') {
                        let close_abs = inner_abs + close_at;
                        let inner = config[inner_abs..close_abs].trim();
                        let next = if inner.is_empty() {
                            format!("\"{filename}\"")
                        } else {
                            format!("{inner}, \"{filename}\"")
                        };
                        return format!("{}{}{}", &config[..inner_abs], next, &config[close_abs..]);
                    }
                }
            }
        }
    }
    let sep = if config.is_empty() || config.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{config}{sep}\n[include.optional]\nfiles = [\"{filename}\"]\n")
}

/// Every `files = [...]` entry in order, mirroring
/// `parseUmbrielIncludes`.
pub fn parse_umbriel_includes(config: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = config;
    while let Some(files_at) = rest.find("files") {
        let after_files = &rest[files_at + "files".len()..];
        let Some(eq_at) = after_files.find('=') else {
            break;
        };
        let after_eq = &after_files[eq_at + 1..];
        let Some(open_at) = after_eq.find('[') else {
            break;
        };
        let inner_start = open_at + 1;
        let Some(close_at) = after_eq[inner_start..].find(']') else {
            break;
        };
        let inner = &after_eq[inner_start..inner_start + close_at];
        let mut chars = inner.chars().peekable();
        while let Some(next) = chars.by_ref().find(|token| *token == '"' || *token == '\'') {
            let mut name = String::new();
            for token in chars.by_ref() {
                if token == next {
                    break;
                }
                name.push(token);
            }
            if !name.is_empty() && !out.contains(&name) {
                out.push(name);
            }
        }
        rest = &after_eq[inner_start + close_at + 1..];
    }
    out
}

/// Match one TOML keybind line for the chord, mirroring the
/// `removeUmbrielKeybindFromToml` pattern: optional indent, the
/// quoted chord, optional spaces, `=`, anything, case-insensitive.
fn is_keybind_line(line: &str, chord: &str) -> bool {
    let trimmed = line.trim_start();
    let quote = match trimmed.chars().next() {
        Some(q @ ('"' | '\'')) => q,
        _ => return false,
    };
    let after_open = &trimmed[quote.len_utf8()..];
    let Some(close_at) = after_open.find(quote) else {
        return false;
    };
    if !after_open[..close_at].eq_ignore_ascii_case(chord) {
        return false;
    }
    after_open[close_at + quote.len_utf8()..]
        .trim_start()
        .starts_with('=')
}

/// Remove the chord's lines from one TOML document, mirroring
/// `removeUmbrielKeybindFromToml`.
pub fn remove_umbriel_keybind_from_toml(toml: &str, chord: &str) -> String {
    toml.split('\n')
        .filter(|line| !is_keybind_line(line, chord))
        .collect::<Vec<&str>>()
        .join("\n")
}

/// The expected include line per backend. Umbriel names the file in
/// its TOML; Niri includes the generated KDL; Hyprland sources the
/// generated conf by absolute path, and a Lua config requires the module.
fn expected_include(backend: Backend, paths: &Paths) -> Option<String> {
    match backend {
        Backend::Umbriel => Some(format!("\"{}\"", GENERATED_UMBRIEL)),
        Backend::Niri => Some(format!("include \"{GENERATED_NIRI}\"")),
        Backend::Hyprland if paths.generated.extension().is_some_and(|ext| ext == "lua") => {
            Some(format!(
                "require(\"{}\")",
                GENERATED_HYPR_LUA.trim_end_matches(".lua")
            ))
        }
        Backend::Hyprland => Some(format!("source = {}", paths.generated.display())),
        Backend::Unknown => None,
    }
}

/// Config and generated file paths per backend.
pub struct Paths {
    pub config: PathBuf,
    pub generated: PathBuf,
}

pub fn backend_paths(backend: Backend, config_home: &Path) -> Option<Paths> {
    Some(Paths {
        config: config_home
            .join(config_dir(backend)?)
            .join(config_file(backend, config_home)?),
        generated: config_home
            .join(config_dir(backend)?)
            .join(generated_file(backend, config_home)?),
    })
}

/// Report whether the compositor config includes the generated
/// file, as `{"included":true|false}`.
pub fn include_status(backend: Backend, config_home: &Path, out: &mut dyn Write) -> i32 {
    let Some(paths) = backend_paths(backend, config_home) else {
        eprintln!("noir-compat: keybinds include-status is not supported here");
        return EXIT_UNSUPPORTED;
    };
    let Some(expected) = expected_include(backend, &paths) else {
        return EXIT_UNSUPPORTED;
    };
    let included = if backend == Backend::Umbriel {
        has_umbriel_include(&read_file(&paths.config), GENERATED_UMBRIEL)
    } else {
        read_file(&paths.config)
            .lines()
            .any(|line| line.trim() == expected)
    };
    let _ = writeln!(out, "{{\"included\":{included}}}");
    EXIT_OK
}

/// Add the include line once, leaving the rest of the file alone.
/// Prints `{"included":true,"changed":true|false}`.
pub fn enable_include(backend: Backend, config_home: &Path, out: &mut dyn Write) -> i32 {
    let Some(paths) = backend_paths(backend, config_home) else {
        eprintln!("noir-compat: keybinds enable-include is not supported here");
        return EXIT_UNSUPPORTED;
    };
    if backend == Backend::Umbriel {
        let current = read_file(&paths.config);
        let updated = add_umbriel_include(&current, GENERATED_UMBRIEL);
        let changed = updated != current;
        if changed {
            if let Err(error) = write_generated(&paths.config, &updated) {
                eprintln!(
                    "noir-compat: cannot write {}: {error}",
                    paths.config.display()
                );
                return EXIT_UNREACHABLE;
            }
        }
        let _ = writeln!(out, "{{\"included\":true,\"changed\":{changed}}}");
        return EXIT_OK;
    }
    let Some(expected) = expected_include(backend, &paths) else {
        return EXIT_UNSUPPORTED;
    };
    let mut current = read_file(&paths.config);
    let included = current.lines().any(|line| line.trim() == expected);
    if !included {
        if !current.is_empty() && !current.ends_with('\n') {
            current.push('\n');
        }
        current.push_str(&expected);
        current.push('\n');
        if let Err(error) = write_generated(&paths.config, &current) {
            eprintln!(
                "noir-compat: cannot write {}: {error}",
                paths.config.display()
            );
            return EXIT_UNREACHABLE;
        }
    }
    let _ = writeln!(out, "{{\"included\":true,\"changed\":{}}}", !included);
    EXIT_OK
}

/// Remove the chord from the other included files, mirroring
/// `removeUmbrielKeybind`. Umbriel only; elsewhere exit 3.
pub fn remove(backend: Backend, config_home: &Path, chord: &str, out: &mut dyn Write) -> i32 {
    let _ = out;
    if backend != Backend::Umbriel {
        eprintln!(
            "noir-compat: keybinds remove is not supported on {}",
            backend.name()
        );
        return EXIT_UNSUPPORTED;
    }
    let Some(valid) = parse_chord(chord) else {
        eprintln!("noir-compat: invalid chord: {chord}");
        return EXIT_USAGE;
    };
    let normalized = convert_chord(&valid, Backend::Umbriel);
    let Some(paths) = backend_paths(backend, config_home) else {
        return EXIT_UNSUPPORTED;
    };
    for name in parse_umbriel_includes(&read_file(&paths.config)) {
        if name == GENERATED_UMBRIEL {
            continue;
        }
        let full = if name.starts_with('/') {
            PathBuf::from(&name)
        } else {
            paths.config.parent().unwrap_or(Path::new("")).join(&name)
        };
        let current = read_file(&full);
        if current.is_empty() {
            continue;
        }
        let updated = remove_umbriel_keybind_from_toml(&current, &normalized);
        if updated != current {
            if let Err(error) = write_generated(&full, &updated) {
                eprintln!("noir-compat: cannot write {}: {error}", full.display());
                return EXIT_UNREACHABLE;
            }
        }
    }
    EXIT_OK
}

/// Normalize one `umbriel config get keybinds` document to the
/// `[{"chord","action"}]` list the settings conflict check reads.
pub fn normalize_umbriel_list(raw: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let object = value.as_object()?;
    let mut list = Vec::new();
    for (chord, entry) in object {
        let action = match entry {
            serde_json::Value::String(action) => action.clone(),
            entry
                if entry
                    .get("action")
                    .and_then(|action| action.as_str())
                    .is_some() =>
            {
                entry["action"].as_str().unwrap_or("").to_string()
            }
            other => other.to_string(),
        };
        list.push(serde_json::json!({"chord": chord, "action": action}));
    }
    Some(serde_json::Value::Array(list).to_string())
}

/// Normalize one `hyprctl -j binds` document. Modifiers map by bit
/// (Shift 1, Ctrl 4, Alt 8, Super 64); the key rides along verbatim.
pub fn normalize_hyprland_binds(raw: &str) -> Option<String> {
    let items: Vec<serde_json::Value> = serde_json::from_str(raw.trim()).ok()?;
    let mut list = Vec::new();
    for item in &items {
        let mask = item
            .get("modmask")
            .and_then(|mask| mask.as_u64())
            .unwrap_or(0);
        let mut mods = Vec::new();
        if mask & 64 != 0 {
            mods.push("SUPER");
        }
        if mask & 4 != 0 {
            mods.push("CTRL");
        }
        if mask & 8 != 0 {
            mods.push("ALT");
        }
        if mask & 1 != 0 {
            mods.push("SHIFT");
        }
        let key = item.get("key").and_then(|key| key.as_str()).unwrap_or("");
        if key.is_empty() {
            continue;
        }
        mods.push(key);
        let action = format!(
            "{} {}",
            item.get("dispatcher")
                .and_then(|value| value.as_str())
                .unwrap_or(""),
            item.get("arg")
                .and_then(|value| value.as_str())
                .unwrap_or("")
        )
        .trim()
        .to_string();
        list.push(serde_json::json!({"chord": mods.join("+"), "action": action}));
    }
    Some(serde_json::Value::Array(list).to_string())
}

/// Print the active binds normalized to `[{"chord","action"}]`.
/// Umbriel reads `config get keybinds`; Hyprland reads `hyprctl`;
/// Niri cannot list, so it exits 3.
pub fn list(runner: &dyn Runner, backend: Backend, out: &mut dyn Write) -> i32 {
    let raw = match backend {
        Backend::Umbriel => match runner.output(
            "umbriel",
            &["config", "get", "keybinds"],
            super::umbriel::CMD_TIMEOUT,
        ) {
            Some(result) if result.code == 0 => result.stdout,
            _ => return failed("umbriel config get keybinds failed"),
        },
        Backend::Hyprland => {
            match runner.output("hyprctl", &["-j", "binds"], super::hyprland::QUERY_TIMEOUT) {
                Some(result) if result.code == 0 => result.stdout,
                _ => return failed("hyprctl binds failed"),
            }
        }
        _ => {
            eprintln!(
                "noir-compat: keybinds list is not supported on {}",
                backend.name()
            );
            return EXIT_UNSUPPORTED;
        }
    };
    let normalized = match backend {
        Backend::Umbriel => normalize_umbriel_list(&raw),
        _ => normalize_hyprland_binds(&raw),
    };
    match normalized {
        Some(list) => {
            let _ = writeln!(out, "{list}");
            EXIT_OK
        }
        None => failed("compositor keybinds gave no snapshot"),
    }
}

/// Toggle the shortcut inhibit through the compositor. Umbriel only;
/// elsewhere exit 3.
pub fn shortcuts_inhibit_toggle(runner: &dyn Runner, backend: Backend, out: &mut dyn Write) -> i32 {
    let _ = out;
    if backend != Backend::Umbriel {
        eprintln!(
            "noir-compat: shortcuts-inhibit-toggle is not supported on {}",
            backend.name()
        );
        return EXIT_UNSUPPORTED;
    }
    match runner.status(
        "umbriel",
        &["msg", "shortcuts-inhibit-toggle"],
        super::umbriel::CMD_TIMEOUT,
    ) {
        Some(0) => EXIT_OK,
        _ => failed("umbriel shortcuts-inhibit-toggle failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::CmdOutput;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::Duration;

    struct FakeRunner {
        outputs: RefCell<VecDeque<Option<CmdOutput>>>,
        statuses: RefCell<VecDeque<Option<i32>>>,
        calls: RefCell<Vec<(String, Vec<String>)>>,
    }

    impl FakeRunner {
        fn new() -> Self {
            FakeRunner {
                outputs: RefCell::new(VecDeque::new()),
                statuses: RefCell::new(VecDeque::new()),
                calls: RefCell::new(Vec::new()),
            }
        }

        fn push_output(&self, code: i32, stdout: &str) {
            self.outputs.borrow_mut().push_back(Some(CmdOutput {
                code,
                stdout: stdout.to_string(),
            }));
        }

        fn recorded(&self) -> Vec<(String, Vec<String>)> {
            self.calls.borrow().clone()
        }
    }

    impl Runner for FakeRunner {
        fn status(&self, prog: &str, args: &[&str], _timeout: Duration) -> Option<i32> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.statuses.borrow_mut().pop_front().unwrap_or(Some(0))
        }

        fn output(&self, prog: &str, args: &[&str], _timeout: Duration) -> Option<CmdOutput> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            self.outputs.borrow_mut().pop_front().unwrap_or(None)
        }

        fn first_line(&self, _prog: &str, _args: &[&str], _timeout: Duration) -> Option<String> {
            None
        }

        fn stream(&self, prog: &str, args: &[&str], _emit: &mut dyn FnMut(&str)) -> Option<i32> {
            self.calls.borrow_mut().push((
                prog.to_string(),
                args.iter().map(|item| item.to_string()).collect(),
            ));
            None
        }
    }

    fn temp_home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "noir-compat-keybinds-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entries_json() -> String {
        serde_json::json!({"entries": [
            {"id": "sidebar", "chord": "Super+Shift+W", "command": "", "repeat": false},
            {"id": "launcher", "chord": "Super+Space", "command": "noir-launcher-toggle", "repeat": false},
            {"id": "wallpaper", "chord": "", "command": "", "repeat": false},
        ]})
        .to_string()
    }

    #[test]
    fn keybinds_renders_umbriel_toml_like_settings() {
        let entries = parse_entries(&entries_json()).expect("entries parse");
        let toml = render_umbriel(&entries).expect("toml renders");
        assert!(toml.contains(
            "\"Mod+Shift+W\" = { action = \"spawn qs -c noir-shell ipc call sidebar toggle\", repeat = false }"
        ));
        assert!(toml.contains(
            "\"Mod+Space\" = { action = \"spawn noir-launcher-toggle\", repeat = false }"
        ));
        assert!(toml.starts_with("# Generated by noir-shell Settings.\n[keybinds]\n"));
    }

    #[test]
    fn keybinds_renders_wallpaper_and_empty_slots() {
        let only = serde_json::json!({"entries": [
            {"id": "sidebar", "chord": "", "command": "", "repeat": false},
            {"id": "launcher", "chord": "", "command": "noir-launcher-toggle", "repeat": false},
            {"id": "wallpaper", "chord": "Super+Shift+W", "command": "", "repeat": false},
        ]})
        .to_string();
        let entries = parse_entries(&only).expect("entries parse");
        let toml = render_umbriel(&entries).expect("toml renders");
        assert!(toml.contains(
            "\"Mod+Shift+W\" = { action = \"spawn qs -c noir-shell ipc call wallpaper toggle\", repeat = false }"
        ));
        let none = serde_json::json!({"entries": [
            {"id": "sidebar", "chord": "", "command": "", "repeat": false},
            {"id": "launcher", "chord": "", "command": "noir-launcher-toggle", "repeat": false},
            {"id": "wallpaper", "chord": "", "command": "", "repeat": false},
        ]})
        .to_string();
        let empty = parse_entries(&none).expect("entries parse");
        assert_eq!(
            render_umbriel(&empty).expect("toml renders"),
            "# Generated by noir-shell Settings.\n[keybinds]\n"
        );
    }

    #[test]
    fn keybinds_validates_chords_and_commands() {
        assert_eq!(parse_chord("Super+Space"), Some("Super+Space".to_string()));
        assert_eq!(parse_chord(""), None);
        assert_eq!(parse_chord(&"x".repeat(65)), None);
        assert_eq!(parse_chord("Super\nSpace"), None);
        assert!(parse_entries("not json").is_none());
        assert!(parse_entries("{}").is_none());
        assert!(parse_entries(r#"{"entries":[{"id":1}]}"#).is_none());
    }

    #[test]
    fn keybinds_apply_rejects_bad_entries_and_writes_nothing() {
        let home = temp_home();
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        let bad_chord = serde_json::json!({"entries": [
            {"id": "sidebar", "chord": "Super\x01Space", "command": "", "repeat": false},
        ]})
        .to_string();
        assert_eq!(
            apply(&runner, Backend::Umbriel, &home, &bad_chord, &mut out),
            2
        );
        let long = serde_json::json!({"entries": [
            {"id": "launcher", "chord": "Super+Space", "command": "x".repeat(513), "repeat": false},
        ]})
        .to_string();
        assert_eq!(apply(&runner, Backend::Umbriel, &home, &long, &mut out), 2);
        assert_eq!(
            apply(&runner, Backend::Umbriel, &home, "not json", &mut out),
            2
        );
        assert!(!home.join("umbriel").join("keybinds.toml").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn keybinds_apply_writes_each_backend_file() {
        let home = temp_home();
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(
            apply(&runner, Backend::Umbriel, &home, &entries_json(), &mut out),
            0
        );
        let toml = std::fs::read_to_string(home.join("umbriel").join("keybinds.toml")).unwrap();
        assert!(toml.contains("\"Mod+Space\" = { action = \"spawn noir-launcher-toggle\""));
        assert_eq!(
            apply(&runner, Backend::Niri, &home, &entries_json(), &mut out),
            0
        );
        let kdl =
            std::fs::read_to_string(home.join("niri").join("noir-shell-keybinds.kdl")).unwrap();
        assert!(kdl.contains("binds {"));
        assert!(kdl.contains("Mod+Space repeat=false { spawn \"noir-launcher-toggle\"; }"));
        assert_eq!(
            apply(&runner, Backend::Hyprland, &home, &entries_json(), &mut out),
            0
        );
        let conf =
            std::fs::read_to_string(home.join("hypr").join("noir-shell-keybinds.conf")).unwrap();
        assert!(conf.contains("bind = SUPER, Space, exec, noir-launcher-toggle"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn keybinds_hyprland_lua_config_gets_a_lua_file_and_a_require() {
        let home = temp_home();
        std::fs::create_dir_all(home.join("hypr")).unwrap();
        std::fs::write(home.join("hypr").join("hyprland.lua"), "-- user config\n").unwrap();
        let runner = FakeRunner::new();
        let mut out = Vec::new();
        assert_eq!(
            apply(&runner, Backend::Hyprland, &home, &entries_json(), &mut out),
            0
        );
        let lua =
            std::fs::read_to_string(home.join("hypr").join("noir-shell-keybinds.lua")).unwrap();
        assert!(
            lua.contains("hl.bind(\"SUPER + Space\", hl.dsp.exec_cmd(\"noir-launcher-toggle\"))")
        );
        assert!(!home.join("hypr").join("noir-shell-keybinds.conf").exists());

        let mut status = Vec::new();
        assert_eq!(include_status(Backend::Hyprland, &home, &mut status), 0);
        assert_eq!(
            String::from_utf8(status).unwrap().trim(),
            "{\"included\":false}"
        );
        let mut first = Vec::new();
        assert_eq!(enable_include(Backend::Hyprland, &home, &mut first), 0);
        assert!(String::from_utf8(first)
            .unwrap()
            .contains("\"changed\":true"));
        let mut second = Vec::new();
        assert_eq!(enable_include(Backend::Hyprland, &home, &mut second), 0);
        assert!(String::from_utf8(second)
            .unwrap()
            .contains("\"changed\":false"));
        let config = std::fs::read_to_string(home.join("hypr").join("hyprland.lua")).unwrap();
        assert!(config.starts_with("-- user config\n"));
        assert_eq!(
            config.matches("require(\"noir-shell-keybinds\")").count(),
            1
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn keybinds_hyprland_lua_escapes_quotes_and_backslashes() {
        let rendered = render_hyprland_lua(&[Entry {
            id: "x".to_string(),
            chord: "Super+X".to_string(),
            command: "say \"hi\" \\ now".to_string(),
            repeat: false,
        }])
        .unwrap();
        assert!(rendered.contains("hl.dsp.exec_cmd(\"say \\\"hi\\\" \\\\ now\")"));
    }

    #[test]
    fn keybinds_include_helpers_match_settings() {
        let base =
            "[include.optional]\nfiles = [\"base.toml\", \"private.toml\", \"outputs.toml\"]\n";
        assert!(!has_umbriel_include(base, "keybinds.toml"));
        assert!(has_umbriel_include(base, "outputs.toml"));
        let added = add_umbriel_include(base, "keybinds.toml");
        assert!(has_umbriel_include(&added, "keybinds.toml"));
        assert!(added.contains("\"outputs.toml\", \"keybinds.toml\""));
        assert_eq!(add_umbriel_include(&added, "keybinds.toml"), added);
        let no_section = "[general]\nfoo = 1\n";
        let with_section = add_umbriel_include(no_section, "keybinds.toml");
        assert!(has_umbriel_include(&with_section, "keybinds.toml"));
    }

    #[test]
    fn keybinds_parses_includes_and_removes_chords() {
        let cfg = "[include.optional]\nfiles = [\"base.toml\", \"private.toml\", \"outputs.toml\", \"keybinds.toml\"]\n";
        let includes = parse_umbriel_includes(cfg);
        assert_eq!(includes.len(), 4);
        assert_eq!(includes[0], "base.toml");
        assert_eq!(includes[1], "private.toml");
        assert_eq!(includes[3], "keybinds.toml");
        let toml = [
            "[keybinds]",
            "\"Mod+Space\" = { action = \"spawn old\", repeat = false }",
            "\"Mod+D\" = { action = \"spawn launcher\", repeat = false }",
            "",
        ]
        .join("\n");
        let removed = remove_umbriel_keybind_from_toml(&toml, "Mod+Space");
        assert!(!removed.contains("\"Mod+Space\""));
        assert!(removed.contains("\"Mod+D\""));
    }

    #[test]
    fn keybinds_remove_only_touches_other_files() {
        let home = temp_home();
        let umbriel = home.join("umbriel");
        std::fs::create_dir_all(&umbriel).unwrap();
        std::fs::write(
            umbriel.join("config.toml"),
            "[include.optional]\nfiles = [\"private.toml\", \"keybinds.toml\"]\n",
        )
        .unwrap();
        std::fs::write(
            umbriel.join("private.toml"),
            "[keybinds]\n\"Mod+Space\" = { action = \"spawn old\" }\n\"Mod+D\" = {}\n",
        )
        .unwrap();
        std::fs::write(umbriel.join("keybinds.toml"), "[keybinds]\n").unwrap();
        let mut out = Vec::new();
        assert_eq!(remove(Backend::Umbriel, &home, "Super+Space", &mut out), 0);
        let private = std::fs::read_to_string(umbriel.join("private.toml")).unwrap();
        assert!(!private.contains("Mod+Space"));
        assert!(private.contains("Mod+D"));
        assert_eq!(
            std::fs::read_to_string(umbriel.join("keybinds.toml")).unwrap(),
            "[keybinds]\n"
        );
        assert_eq!(remove(Backend::Niri, &home, "Super+Space", &mut out), 3);
        assert_eq!(remove(Backend::Umbriel, &home, "", &mut out), 2);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn keybinds_include_status_roundtrip() {
        let home = temp_home();
        let mut out = Vec::new();
        assert_eq!(include_status(Backend::Niri, &home, &mut out), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "{\"included\":false}\n");
        let mut changed = Vec::new();
        assert_eq!(enable_include(Backend::Niri, &home, &mut changed), 0);
        assert_eq!(
            String::from_utf8(changed).unwrap(),
            "{\"included\":true,\"changed\":true}\n"
        );
        let raw = std::fs::read_to_string(home.join("niri").join("config.kdl")).unwrap();
        assert!(raw.contains("include \"noir-shell-keybinds.kdl\""));
        let mut again = Vec::new();
        assert_eq!(enable_include(Backend::Niri, &home, &mut again), 0);
        assert_eq!(
            String::from_utf8(again).unwrap(),
            "{\"included\":true,\"changed\":false}\n"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn keybinds_normalizes_lists() {
        let raw = r#"{"Mod+D":{"action":"spawn x","repeat":false},"Mod+W":"column-toggle-tabbed"}"#;
        let list: serde_json::Value =
            serde_json::from_str(&normalize_umbriel_list(raw).expect("list normalizes")).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 2);
        let hypr = r#"[{"modmask":64,"key":"T","dispatcher":"exec","arg":"foot"},{"modmask":5,"key":"q","dispatcher":"killactive","arg":""}]"#;
        let binds: serde_json::Value =
            serde_json::from_str(&normalize_hyprland_binds(hypr).expect("binds normalize"))
                .unwrap();
        let items = binds.as_array().unwrap();
        assert_eq!(items[0]["chord"], "SUPER+T");
        assert_eq!(items[0]["action"], "exec foot");
        assert_eq!(items[1]["chord"], "CTRL+SHIFT+q");
        assert_eq!(normalize_hyprland_binds("not json"), None);
    }

    #[test]
    fn keybinds_list_shortcuts_and_unsupported_backends() {
        let runner = FakeRunner::new();
        runner.push_output(0, r#"{"Mod+D":{"action":"spawn x"}}"#);
        let mut out = Vec::new();
        assert_eq!(list(&runner, Backend::Umbriel, &mut out), 0);
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(value.as_array().unwrap().len(), 1);
        assert_eq!(value[0]["chord"], "Mod+D");
        let mut missing = Vec::new();
        assert_eq!(list(&runner, Backend::Niri, &mut missing), 3);
        assert!(missing.is_empty());
        let mut toggle = Vec::new();
        assert_eq!(
            shortcuts_inhibit_toggle(&runner, Backend::Niri, &mut toggle),
            3
        );
        assert!(toggle.is_empty());
        assert_eq!(
            shortcuts_inhibit_toggle(&runner, Backend::Umbriel, &mut toggle),
            0
        );
        assert_eq!(
            runner.recorded(),
            vec![
                (
                    "umbriel".to_string(),
                    vec![
                        "config".to_string(),
                        "get".to_string(),
                        "keybinds".to_string()
                    ],
                ),
                (
                    "umbriel".to_string(),
                    vec!["msg".to_string(), "shortcuts-inhibit-toggle".to_string(),],
                ),
            ]
        );
    }
}
