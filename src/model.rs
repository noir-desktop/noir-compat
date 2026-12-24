//! Normalized compositor values and the validators every adapter shares.
//!
//! The rules mirror the QML helpers they replace: output names match
//! `^[A-Za-z0-9._:-]+$`, workspace indexes run from 1 to 64, positions are
//! integers from -100000 to 100000 (the Umbriel limit the display editor
//! already clamps to), and the corner radius is a non-negative integer.

/// Lowest and highest output position every adapter accepts.
pub const POSITION_MIN: i64 = -100000;
/// Lowest and highest output position every adapter accepts.
pub const POSITION_MAX: i64 = 100000;

/// Lowest valid workspace index.
pub const INDEX_MIN: i64 = 1;
/// Highest valid workspace index.
pub const INDEX_MAX: i64 = 64;

/// True for `^[A-Za-z0-9._-]{1,64}$`: the scratchpad names plugins toggle.
pub fn is_valid_scratchpad_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'_' || byte == b'-'
        })
}

/// True for `^[A-Za-z0-9._:-]{1,64}$`: the window ids plugins focus.
pub fn is_valid_window_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || byte == b'.'
                || byte == b'_'
                || byte == b'-'
                || byte == b':'
        })
}

/// True for `^[A-Za-z0-9._:-]+$`: the connector names every adapter accepts.
pub fn is_valid_output_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || byte == b'.'
                || byte == b'_'
                || byte == b'-'
                || byte == b':'
        })
}

/// Parse a workspace index of 1 to 64. Anything else is a usage error.
pub fn parse_workspace_index(raw: &str) -> Option<i64> {
    let value: i64 = raw.parse().ok()?;
    if (INDEX_MIN..=INDEX_MAX).contains(&value) {
        Some(value)
    } else {
        None
    }
}

/// Parse an output position of -100000 to 100000. Anything else is a usage error.
pub fn parse_position(raw: &str) -> Option<i64> {
    let value: i64 = raw.parse().ok()?;
    if (POSITION_MIN..=POSITION_MAX).contains(&value) {
        Some(value)
    } else {
        None
    }
}

/// Parse a non-negative corner radius. Anything else is a usage error.
pub fn parse_corner_radius(raw: &str) -> Option<u32> {
    raw.parse().ok()
}

/// One focused window in normalized form: `{id, title, output}` plus the
/// geometry when the compositor reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

/// The parsed `umbriel focused-window` line: id, title and optional geometry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFocus {
    pub id: String,
    pub title: String,
    pub geometry: Option<Rect>,
}

/// Parse one `umbriel focused-window` line (`*<id>\t<title>\t[<kind>
/// `WxH+X+Y]`). Returns `None` on empty or malformed input; a line with an
/// id but no usable geometry parses with `geometry` unset.
pub fn parse_focused_window_line(line: &str) -> Option<ParsedFocus> {
    let clean = line.trim();
    if clean.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = clean.split('\t').collect();
    if parts.len() < 2 {
        return None;
    }
    let id = parts.remove(0).trim_start_matches('*').trim().to_string();
    if id.is_empty() {
        return None;
    }
    let bracket = parts.pop().unwrap_or("").trim().to_string();
    let title = parts.join("\t");
    let geometry = parse_bracket_geometry(&bracket);
    Some(ParsedFocus {
        id,
        title,
        geometry,
    })
}

/// Parse the trailing `[<kind> WxH+X+Y]` bracket. Anything else means the
/// compositor gave no geometry.
fn parse_bracket_geometry(bracket: &str) -> Option<Rect> {
    let inner = bracket.strip_prefix('[')?.strip_suffix(']')?;
    let (_, geometry) = inner.split_once(char::is_whitespace)?;
    let (width_raw, rest) = geometry.split_once('x')?;
    let width: i64 = width_raw.parse().ok()?;
    let mut numbers: Vec<String> = Vec::new();
    let mut current = String::new();
    for token in rest.chars() {
        if (token == '+' || token == '-') && !current.is_empty() {
            numbers.push(std::mem::take(&mut current));
        }
        current.push(token);
    }
    numbers.push(current);
    if numbers.len() != 3 {
        return None;
    }
    let height: i64 = numbers[0].parse().ok()?;
    let x: i64 = numbers[1].parse().ok()?;
    let y: i64 = numbers[2].parse().ok()?;
    Some(Rect {
        x,
        y,
        width,
        height,
    })
}

/// Output name of the `(focused)` line of the `umbriel workspaces` text
/// output, or `""` when no line is focused. Mirrors `parseFocusedOutput`.
pub fn parse_focused_output(text: &str) -> String {
    let mut best = "";
    for line in text.lines() {
        if !line.contains("(focused)") {
            continue;
        }
        let mut rest = line.trim_start();
        if let Some(stripped) = rest.strip_prefix('*') {
            rest = stripped.trim_start();
        }
        for (index, _) in rest.match_indices(':') {
            let candidate = rest[..index].trim_end();
            if candidate.len() > best.len() && is_valid_output_name(candidate) {
                best = rest[..index].trim_end();
            }
        }
        if !best.is_empty() {
            return best.to_string();
        }
    }
    String::new()
}

/// One normalized window: `{id, app_id, title, output, focused, scratchpad,
/// visible}`. The plugin reads these six fields plus the id.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Window {
    pub id: String,
    pub app_id: String,
    pub title: String,
    pub output: String,
    pub focused: bool,
    pub scratchpad: String,
    pub visible: bool,
}

fn string_field(item: &serde_json::Value, key: &str) -> String {
    item.get(key)
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string()
}

fn bool_field(item: &serde_json::Value, key: &str) -> bool {
    item.get(key)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

fn id_field(item: &serde_json::Value) -> Option<String> {
    match item.get("id") {
        Some(serde_json::Value::String(text)) if !text.is_empty() => Some(text.clone()),
        Some(serde_json::Value::Number(number)) => Some(number.to_string()),
        _ => None,
    }
}

/// Tag one pushed snapshot line with the topic the shell routes by and the
/// event name its parsers match. Umbriel prints bare `{"data":[...]}` lines
/// while Niri and Hyprland snapshots already carry `event`, so the daemon
/// tags every stored line and keeps `data` untouched. Returns `None` when
/// the line holds no data array.
pub fn tag_snapshot(line: &str, topic: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let data = value.get("data")?.as_array()?.clone();
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("topic".to_string(), serde_json::Value::from(topic));
    snapshot.insert("event".to_string(), serde_json::Value::from(topic));
    snapshot.insert("data".to_string(), serde_json::Value::Array(data));
    Some(serde_json::Value::Object(snapshot).to_string())
}

/// Normalize one `umbriel subscribe windows` line into
/// `{"event":"windows","data":[...]}`. The id is stringified, items without
/// one are skipped, other missing fields fall back to empty or false, and
/// every compositor-specific field is dropped. Returns `None` when the line
/// holds no window array.
pub fn normalize_windows_snapshot(line: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let items = value.get("data")?.as_array()?;
    let mut windows = Vec::new();
    for item in items {
        let Some(id) = id_field(item) else {
            continue;
        };
        windows.push(Window {
            id,
            app_id: string_field(item, "app_id"),
            title: string_field(item, "title"),
            output: string_field(item, "output"),
            focused: bool_field(item, "focused"),
            scratchpad: string_field(item, "scratchpad"),
            visible: bool_field(item, "visible"),
        });
    }
    let data = serde_json::to_value(&windows).ok()?;
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("event".to_string(), serde_json::Value::from("windows"));
    snapshot.insert("data".to_string(), data);
    Some(serde_json::Value::Object(snapshot).to_string())
}

/// Encode the normalized `focused-window` object. The geometry keys are
/// omitted when the compositor reports none.
pub fn encode_focused_window(
    id: &str,
    title: &str,
    output: &str,
    geometry: Option<Rect>,
) -> String {
    let mut map = serde_json::Map::new();
    map.insert("id".to_string(), serde_json::Value::from(id));
    map.insert("title".to_string(), serde_json::Value::from(title));
    map.insert("output".to_string(), serde_json::Value::from(output));
    if let Some(rect) = geometry {
        map.insert("x".to_string(), serde_json::Value::from(rect.x));
        map.insert("y".to_string(), serde_json::Value::from(rect.y));
        map.insert("width".to_string(), serde_json::Value::from(rect.width));
        map.insert("height".to_string(), serde_json::Value::from(rect.height));
    }
    serde_json::Value::Object(map).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_tags_bare_umbriel_lines_with_topic_and_event() {
        let line = tag_snapshot(r#"{"data":[{"id":"ws-1","index":1}]}"#, "workspaces")
            .expect("bare data line tags");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["topic"], "workspaces");
        assert_eq!(value["event"], "workspaces");
        assert_eq!(value["data"][0]["id"], "ws-1");
    }

    #[test]
    fn model_tagging_keeps_event_snapshots_and_rejects_garbage() {
        let line =
            tag_snapshot(r#"{"event":"outputs","data":[]}"#, "outputs").expect("event line tags");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["topic"], "outputs");
        assert_eq!(value["event"], "outputs");
        assert!(tag_snapshot(r#"{"event":"workspaces"}"#, "workspaces").is_none());
        assert!(tag_snapshot("not json", "workspaces").is_none());
    }

    #[test]
    fn model_accepts_connector_names() {
        assert!(is_valid_output_name("DP-1"));
        assert!(is_valid_output_name("HDMI-A-1"));
        assert!(is_valid_output_name("eDP-1"));
        assert!(!is_valid_output_name(""));
        assert!(!is_valid_output_name("DP 1"));
        assert!(!is_valid_output_name("DP/1"));
    }

    #[test]
    fn model_bounds_workspace_indexes() {
        assert_eq!(parse_workspace_index("1"), Some(1));
        assert_eq!(parse_workspace_index("64"), Some(64));
        assert_eq!(parse_workspace_index("0"), None);
        assert_eq!(parse_workspace_index("65"), None);
        assert_eq!(parse_workspace_index("abc"), None);
        assert_eq!(parse_workspace_index(""), None);
    }

    #[test]
    fn model_bounds_positions() {
        assert_eq!(parse_position("0"), Some(0));
        assert_eq!(parse_position("-100000"), Some(-100000));
        assert_eq!(parse_position("100000"), Some(100000));
        assert_eq!(parse_position("-100001"), None);
        assert_eq!(parse_position("100001"), None);
        assert_eq!(parse_position("1.5"), None);
    }

    #[test]
    fn model_bounds_corner_radius() {
        assert_eq!(parse_corner_radius("0"), Some(0));
        assert_eq!(parse_corner_radius("12"), Some(12));
        assert_eq!(parse_corner_radius("-1"), None);
        assert_eq!(parse_corner_radius("x"), None);
    }

    #[test]
    fn model_parses_focused_window_geometry() {
        let parsed = parse_focused_window_line("*win-1\tExample\t[tile 800x600+10+20]").unwrap();
        assert_eq!(parsed.id, "win-1");
        assert_eq!(parsed.title, "Example");
        assert_eq!(
            parsed.geometry,
            Some(Rect {
                x: 10,
                y: 20,
                width: 800,
                height: 600,
            })
        );
    }

    #[test]
    fn model_parses_negative_geometry_offsets() {
        let parsed = parse_focused_window_line("*win-1\tExample\t[tile 800x600-10-20]").unwrap();
        assert_eq!(
            parsed.geometry,
            Some(Rect {
                x: -10,
                y: -20,
                width: 800,
                height: 600,
            })
        );
    }

    #[test]
    fn model_keeps_focus_without_geometry() {
        let parsed = parse_focused_window_line("*win-2\tPlain Window").unwrap();
        assert_eq!(parsed.id, "win-2");
        assert_eq!(parsed.geometry, None);
        assert_eq!(parse_focused_window_line("   "), None);
        assert_eq!(parse_focused_window_line("no-tabs-here"), None);
    }

    #[test]
    fn model_reads_focused_output() {
        let text = "* DP-1: 1 [scrolling] (focused)\n  DP-1: 2 [scrolling]\n";
        assert_eq!(parse_focused_output(text), "DP-1");
        assert_eq!(parse_focused_output("  DP-1: 2 [scrolling]\n"), "");
        assert_eq!(parse_focused_output(""), "");
    }

    #[test]
    fn model_validates_scratchpad_names() {
        assert!(is_valid_scratchpad_name("spotify"));
        assert!(is_valid_scratchpad_name("a-b_c.d9"));
        assert!(!is_valid_scratchpad_name(""));
        assert!(!is_valid_scratchpad_name("has space"));
        assert!(!is_valid_scratchpad_name("has:colon"));
        assert!(!is_valid_scratchpad_name(&"x".repeat(65)));
        assert!(is_valid_scratchpad_name(&"x".repeat(64)));
    }

    #[test]
    fn model_validates_window_ids() {
        assert!(is_valid_window_id("7e89b75f"));
        assert!(is_valid_window_id("win:1-2.3_4"));
        assert!(!is_valid_window_id(""));
        assert!(!is_valid_window_id("has space"));
        assert!(!is_valid_window_id("semi;colon"));
        assert!(!is_valid_window_id(&"x".repeat(65)));
    }

    #[test]
    fn model_normalizes_windows_snapshot() {
        let raw = include_str!("../tests/fixtures/umbriel/windows.json");
        let line = normalize_windows_snapshot(raw).expect("fixture normalizes");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["event"], "windows");
        let data = value["data"].as_array().unwrap();
        assert_eq!(data.len(), 3);
        assert_eq!(data[0]["id"], "7e89b75f4cc52d10beddcfba97069ea8");
        assert_eq!(data[0]["app_id"], "org.example.editor");
        assert_eq!(data[0]["title"], "notes - Example Editor");
        assert_eq!(data[0]["output"], "HDMI-A-1");
        assert_eq!(data[0]["focused"], true);
        assert_eq!(data[0]["scratchpad"], "");
        assert_eq!(data[0]["visible"], true);
        assert_eq!(data[1]["scratchpad"], "music");
        assert_eq!(data[1]["visible"], false);
        assert_eq!(data[2]["id"], "42");
        for item in data {
            assert_eq!(item.as_object().unwrap().len(), 7);
        }
    }

    #[test]
    fn model_skips_windows_without_id_and_defaults_missing_fields() {
        let raw = r#"{"data":[{"app_id":"org.example.kept"},{"id":""},{"id":7},{"id":"w-3","focused":"yes","visible":1}]}"#;
        let line = normalize_windows_snapshot(raw).expect("snapshot normalizes");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        let data = value["data"].as_array().unwrap();
        assert_eq!(data.len(), 2);
        assert_eq!(data[0]["id"], "7");
        assert_eq!(data[0]["app_id"], "");
        assert_eq!(data[0]["focused"], false);
        assert_eq!(data[0]["visible"], false);
        assert_eq!(data[1]["id"], "w-3");
        assert_eq!(data[1]["focused"], false);
        assert_eq!(data[1]["visible"], false);
    }

    #[test]
    fn model_rejects_bad_windows_snapshots() {
        assert_eq!(normalize_windows_snapshot("not json"), None);
        assert_eq!(normalize_windows_snapshot("{}"), None);
        assert_eq!(normalize_windows_snapshot(r#"{"data":{}}"#), None);
        assert_eq!(normalize_windows_snapshot(""), None);
    }

    #[test]
    fn model_omits_missing_geometry_from_json() {
        let line = encode_focused_window("win-2", "Plain", "DP-1", None);
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["id"], "win-2");
        assert!(value.get("x").is_none());
        assert!(value.get("width").is_none());
    }
}
