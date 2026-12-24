//! Daemon protocol `noir-compat/1`: one JSON object per line.
//!
//! The client sends `{"op":"hello","proto":"noir-compat/1"}` and gets the
//! compositor name with its capabilities. `{"id":1,"op":"sub","topic":
//! "workspaces"}` answers `{"id":1,"ok":true}` and then pushes full
//! snapshots. `{"id":2,"op":"req","cmd":"workspace-switch","args":{...}}`
//! answers `{"id":2,"ok":true,"data":...}` or `{"id":2,"ok":false,"code":
//! "E_USAGE|E_UNSUPPORTED|E_UNREACHABLE","message":"..."}`. A wrong
//! protocol version closes the connection after an `E_PROTO` error.

/// The only protocol version the daemon speaks.
pub const PROTO: &str = "noir-compat/1";
/// Longest accepted line: one mebibyte, per the plan.
pub const MAX_LINE: usize = 1024 * 1024;

/// Wrong request shape or unknown command.
pub const E_USAGE: &str = "E_USAGE";
/// Valid command the backend cannot do.
pub const E_UNSUPPORTED: &str = "E_UNSUPPORTED";
/// The compositor did not answer.
pub const E_UNREACHABLE: &str = "E_UNREACHABLE";
/// Wrong protocol version.
pub const E_PROTO: &str = "E_PROTO";

/// The topics a client can subscribe to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topic {
    Workspaces,
    Outputs,
    Windows,
}

impl Topic {
    /// Parse a subscription topic. Anything else is a usage error.
    pub fn parse(raw: &str) -> Option<Topic> {
        match raw {
            "workspaces" => Some(Topic::Workspaces),
            "outputs" => Some(Topic::Outputs),
            "windows" => Some(Topic::Windows),
            _ => None,
        }
    }
}

/// One validated client request. Ids echo back untouched, so a client
/// can match replies with whatever number or string it sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Hello {
        proto: String,
    },
    Sub {
        id: serde_json::Value,
        topic: Topic,
    },
    Req {
        id: serde_json::Value,
        cmd: String,
        args: serde_json::Value,
    },
}

/// Why a line is not a request: the reply code plus an optional id to
/// echo when the broken line carried one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestError {
    pub id: Option<serde_json::Value>,
    pub code: &'static str,
    pub message: String,
}

fn request_id(value: &serde_json::Value) -> Option<serde_json::Value> {
    match value.get("id") {
        Some(id @ serde_json::Value::Number(_)) => Some(id.clone()),
        Some(id @ serde_json::Value::String(_)) => Some(id.clone()),
        _ => None,
    }
}

/// Validate one client line into a [`Request`]. Anything malformed is a
/// [`RequestError`] with the reply code and the id when the line had a
/// usable one.
pub fn parse_request(line: &str) -> Result<Request, RequestError> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).map_err(|_| RequestError {
        id: None,
        code: E_PROTO,
        message: "not a JSON object".to_string(),
    })?;
    let object = value.as_object().ok_or(RequestError {
        id: None,
        code: E_PROTO,
        message: "not a JSON object".to_string(),
    })?;
    let id = request_id(&value);
    let op = object
        .get("op")
        .and_then(|op| op.as_str())
        .ok_or(RequestError {
            id: id.clone(),
            code: E_PROTO,
            message: "missing op".to_string(),
        })?;
    match op {
        "hello" => {
            let proto = object
                .get("proto")
                .and_then(|proto| proto.as_str())
                .unwrap_or("")
                .to_string();
            Ok(Request::Hello { proto })
        }
        "sub" => {
            let Some(id) = id else {
                return Err(RequestError {
                    id: None,
                    code: E_PROTO,
                    message: "sub needs an id".to_string(),
                });
            };
            let topic = object
                .get("topic")
                .and_then(|topic| topic.as_str())
                .unwrap_or("");
            match Topic::parse(topic) {
                Some(topic) => Ok(Request::Sub { id, topic }),
                None => Err(RequestError {
                    id: Some(id),
                    code: E_USAGE,
                    message: format!("unknown topic: {topic}"),
                }),
            }
        }
        "req" => {
            let Some(id) = id else {
                return Err(RequestError {
                    id: None,
                    code: E_PROTO,
                    message: "req needs an id".to_string(),
                });
            };
            let cmd = object
                .get("cmd")
                .and_then(|cmd| cmd.as_str())
                .ok_or(RequestError {
                    id: Some(id.clone()),
                    code: E_USAGE,
                    message: "req needs a cmd".to_string(),
                })?;
            let args = object
                .get("args")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            Ok(Request::Req {
                id,
                cmd: cmd.to_string(),
                args,
            })
        }
        other => Err(RequestError {
            id,
            code: E_PROTO,
            message: format!("unknown op: {other}"),
        }),
    }
}

/// The hello answer: protocol, compositor and capabilities.
pub fn hello_reply(compositor: &str, capabilities: &serde_json::Value) -> String {
    serde_json::json!({
        "op": "hello",
        "proto": PROTO,
        "compositor": compositor,
        "capabilities": capabilities,
    })
    .to_string()
}

/// A subscription acknowledgement.
pub fn sub_ack(id: &serde_json::Value) -> String {
    serde_json::json!({ "id": id, "ok": true }).to_string()
}

/// A request answer. `data` rides along when the command printed JSON.
pub fn req_reply(
    id: &serde_json::Value,
    ok: bool,
    code: &str,
    message: &str,
    data: Option<&serde_json::Value>,
) -> String {
    let mut reply = serde_json::Map::new();
    reply.insert("id".to_string(), id.clone());
    reply.insert("ok".to_string(), serde_json::Value::from(ok));
    if !ok {
        reply.insert("code".to_string(), serde_json::Value::from(code));
        reply.insert("message".to_string(), serde_json::Value::from(message));
    }
    if let Some(data) = data {
        reply.insert("data".to_string(), data.clone());
    }
    serde_json::Value::Object(reply).to_string()
}

/// A line-level error: protocol errors and unparsable lines. The id
/// rides along when the broken line carried a usable one.
pub fn line_error(id: Option<&serde_json::Value>, code: &str, message: &str) -> String {
    let mut reply = serde_json::Map::new();
    if let Some(id) = id {
        reply.insert("id".to_string(), id.clone());
    } else {
        reply.insert("id".to_string(), serde_json::Value::Null);
    }
    reply.insert("ok".to_string(), serde_json::Value::from(false));
    reply.insert("code".to_string(), serde_json::Value::from(code));
    reply.insert("message".to_string(), serde_json::Value::from(message));
    serde_json::Value::Object(reply).to_string()
}

/// Map an adapter exit code to its protocol error. Only call with a
/// nonzero code: 2 is usage, 3 is unsupported, everything else means
/// the compositor did not answer.
pub fn exit_to_code(code: i32) -> &'static str {
    match code {
        2 => E_USAGE,
        3 => E_UNSUPPORTED,
        _ => E_UNREACHABLE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proto_parses_hello() {
        let request = parse_request(r#"{"op":"hello","proto":"noir-compat/1"}"#).unwrap();
        assert_eq!(
            request,
            Request::Hello {
                proto: "noir-compat/1".to_string()
            }
        );
    }

    #[test]
    fn proto_parses_windows_subscription() {
        let sub = parse_request(r#"{"id":9,"op":"sub","topic":"windows"}"#).unwrap();
        assert_eq!(
            sub,
            Request::Sub {
                id: serde_json::Value::from(9),
                topic: Topic::Windows,
            }
        );
        assert_eq!(Topic::parse("windows"), Some(Topic::Windows));
    }

    #[test]
    fn proto_parses_sub_and_req_with_string_ids() {
        let sub = parse_request(r#"{"id":"a","op":"sub","topic":"outputs"}"#).unwrap();
        assert_eq!(
            sub,
            Request::Sub {
                id: serde_json::Value::from("a"),
                topic: Topic::Outputs,
            }
        );
        let req = parse_request(r#"{"id":2,"op":"req","cmd":"session-quit","args":{"index":3}}"#)
            .unwrap();
        assert_eq!(
            req,
            Request::Req {
                id: serde_json::Value::from(2),
                cmd: "session-quit".to_string(),
                args: serde_json::json!({"index": 3}),
            }
        );
    }

    #[test]
    fn proto_rejects_bad_lines_with_codes() {
        let bad_topic = parse_request(r#"{"id":1,"op":"sub","topic":"monitors"}"#).unwrap_err();
        assert_eq!(bad_topic.code, E_USAGE);
        assert_eq!(bad_topic.id, Some(serde_json::Value::from(1)));
        let bad_op = parse_request(r#"{"op":"frobnicate"}"#).unwrap_err();
        assert_eq!(bad_op.code, E_PROTO);
        assert_eq!(bad_op.id, None);
        let not_json = parse_request("hello").unwrap_err();
        assert_eq!(not_json.code, E_PROTO);
        let missing_id = parse_request(r#"{"op":"sub","topic":"workspaces"}"#).unwrap_err();
        assert_eq!(missing_id.code, E_PROTO);
    }

    #[test]
    fn proto_builds_replies() {
        let caps = serde_json::json!({"corner_radius": false});
        let hello: serde_json::Value = serde_json::from_str(&hello_reply("niri", &caps)).unwrap();
        assert_eq!(hello["op"], "hello");
        assert_eq!(hello["proto"], PROTO);
        assert_eq!(hello["compositor"], "niri");
        let ack: serde_json::Value =
            serde_json::from_str(&sub_ack(&serde_json::Value::from(1))).unwrap();
        assert_eq!(ack["ok"], true);
        let err: serde_json::Value = serde_json::from_str(&line_error(
            Some(&serde_json::Value::from(1)),
            E_USAGE,
            "unknown topic",
        ))
        .unwrap();
        assert_eq!(err["ok"], false);
        assert_eq!(err["code"], E_USAGE);
        let ok: serde_json::Value = serde_json::from_str(&req_reply(
            &serde_json::Value::from(2),
            true,
            "",
            "",
            Some(&serde_json::json!({"id": "0x1"})),
        ))
        .unwrap();
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["data"]["id"], "0x1");
    }

    #[test]
    fn proto_maps_exit_codes() {
        assert_eq!(exit_to_code(2), E_USAGE);
        assert_eq!(exit_to_code(3), E_UNSUPPORTED);
        assert_eq!(exit_to_code(4), E_UNREACHABLE);
        assert_eq!(exit_to_code(1), E_UNREACHABLE);
    }
}
