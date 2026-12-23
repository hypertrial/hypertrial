//! A local stub of the Messages API on 127.0.0.1 with an ephemeral port. It answers connections in order with
//! scripted replies, and records each request it receives. No test reaches the network.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use serde_json::Value;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// A request the stub received.
#[derive(Debug, Clone)]
pub struct Received {
    pub path: String,
    /// Header names are lowercased.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Received {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// One scripted reply: the bytes it writes, each after its pause, then the connection closes.
#[derive(Debug, Clone)]
pub struct Reply {
    pieces: Vec<(Duration, Vec<u8>)>,
}

impl Reply {
    /// A reply with `status`, a JSON body and the given extra headers.
    pub fn json(status: u16, body: &str) -> Self {
        Self::status_with(status, body, &[])
    }

    pub fn status_with(status: u16, body: &str, headers: &[(&str, &str)]) -> Self {
        Self::with_head(
            status,
            "application/json",
            Some(body.len()),
            headers,
            body.as_bytes(),
        )
    }

    /// A 200 reply whose body is the event stream `events`, read to the end of the connection.
    pub fn stream(events: &str) -> Self {
        Self::stream_with(events, &[])
    }

    /// The same, with the given extra headers.
    pub fn stream_with(events: &str, headers: &[(&str, &str)]) -> Self {
        Self::with_head(200, "text/event-stream", None, headers, events.as_bytes())
    }

    /// A 200 event stream of the reply `message` (a Messages API reply as JSON), made by `stream_of`.
    pub fn message_with(message: &str, headers: &[(&str, &str)]) -> Self {
        Self::stream_with(&stream_of(message), headers)
    }

    /// A 200 event stream sent over time: `first` at once, then `rest` after `pause`.
    pub fn paced(first: &str, pause: Duration, rest: &str) -> Self {
        let mut reply = Self::with_head(200, "text/event-stream", None, &[], first.as_bytes());
        reply.pieces.push((pause, rest.as_bytes().to_vec()));
        reply
    }

    /// A 200 event stream written in pieces, split at the byte offsets `cuts` of `events`, with no pause between them.
    pub fn stream_in_writes(events: &str, cuts: &[usize]) -> Self {
        let whole = Self::stream(events);
        let raw = &whole.pieces[0].1;
        let head = raw.len() - events.len();
        let mut points: Vec<usize> = cuts.iter().map(|cut| head + cut).collect();
        points.push(raw.len());
        let mut pieces = Vec::new();
        let mut from = 0;
        for point in points {
            pieces.push((Duration::ZERO, raw[from..point].to_vec()));
            from = point;
        }
        Self { pieces }
    }

    /// Exactly these bytes, then the connection closes. Used for truncated replies.
    pub fn raw(bytes: &[u8]) -> Self {
        Self {
            pieces: vec![(Duration::ZERO, bytes.to_vec())],
        }
    }

    /// Waits before answering, so the client's time limit can expire first.
    pub fn delayed(mut self, delay: Duration) -> Self {
        if let Some(first) = self.pieces.first_mut() {
            first.0 = delay;
        }
        self
    }

    fn with_head(
        status: u16,
        content_type: &str,
        length: Option<usize>,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Self {
        let mut head = format!("HTTP/1.1 {status} Scripted\r\n");
        head.push_str(&format!("Content-Type: {content_type}\r\n"));
        if let Some(length) = length {
            head.push_str(&format!("Content-Length: {length}\r\n"));
        }
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("Connection: close\r\n\r\n");
        let mut raw = head.into_bytes();
        raw.extend_from_slice(body);
        Self {
            pieces: vec![(Duration::ZERO, raw)],
        }
    }
}

/// One server-sent event, as the API writes it: its name, its data, and the blank line that ends it.
pub fn event(name: &str, data: &Value) -> String {
    format!("event: {name}\ndata: {data}\n\n")
}

/// The event stream the API sends for the reply `message`, a Messages API reply as JSON. It has `message_start` with
/// the message and no content, then each content block in order, then `message_delta` with the stop reason and the
/// final usage, then `message_stop`. `message_start` counts one output token, so the counts of `message_delta` are the
/// ones that stand. A text or thinking block comes in deltas of at most four characters. Any other block is sent whole,
/// in its `content_block_start`.
pub fn stream_of(message: &str) -> String {
    let Value::Object(mut whole) =
        serde_json::from_str::<Value>(message).expect("the message is JSON")
    else {
        panic!("the message is not a JSON object");
    };
    let content = whole.remove("content").unwrap_or_else(|| json!([]));
    let stop_reason = whole.remove("stop_reason").unwrap_or(Value::Null);
    let stop_sequence = whole.remove("stop_sequence").unwrap_or(Value::Null);
    let usage = whole.remove("usage");
    let mut start = whole;
    start.insert("content".to_owned(), json!([]));
    start.insert("stop_reason".to_owned(), Value::Null);
    start.insert("stop_sequence".to_owned(), Value::Null);
    if let Some(mut first) = usage.clone() {
        if let Some(counts) = first.as_object_mut() {
            counts.insert("output_tokens".to_owned(), json!(1));
        }
        start.insert("usage".to_owned(), first);
    }
    let mut out = event(
        "message_start",
        &json!({"type": "message_start", "message": start}),
    );
    for (index, block) in content
        .as_array()
        .expect("the content is an array")
        .iter()
        .enumerate()
    {
        let text_of = |name: &str| block.get(name).and_then(Value::as_str).unwrap_or_default();
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                out += &event(
                    "content_block_start",
                    &json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}),
                );
                for piece in chunks(text_of("text")) {
                    out += &event(
                        "content_block_delta",
                        &json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": piece}}),
                    );
                }
            }
            Some("thinking") => {
                out += &event(
                    "content_block_start",
                    &json!({"type": "content_block_start", "index": index, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
                );
                for piece in chunks(text_of("thinking")) {
                    out += &event(
                        "content_block_delta",
                        &json!({"type": "content_block_delta", "index": index, "delta": {"type": "thinking_delta", "thinking": piece}}),
                    );
                }
                if let Some(signature) = block.get("signature").and_then(Value::as_str) {
                    out += &event(
                        "content_block_delta",
                        &json!({"type": "content_block_delta", "index": index, "delta": {"type": "signature_delta", "signature": signature}}),
                    );
                }
            }
            _ => {
                out += &event(
                    "content_block_start",
                    &json!({"type": "content_block_start", "index": index, "content_block": block}),
                );
            }
        }
        out += &event(
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": index}),
        );
    }
    let mut delta = json!({"type": "message_delta", "delta": {"stop_reason": stop_reason, "stop_sequence": stop_sequence}});
    if let Some(usage) = usage {
        delta["usage"] = usage;
    }
    out += &event("message_delta", &delta);
    out += &event("message_stop", &json!({"type": "message_stop"}));
    out
}

/// The text in pieces of at most four characters.
fn chunks(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(4)
        .map(|piece| piece.iter().collect())
        .collect()
}

/// A success reply for a Haiku call that reports `input` and `output` tokens, streamed.
pub fn haiku_answer(text: &str, input: u64, output: u64) -> Reply {
    let text = serde_json::to_string(text).expect("text encodes");
    let body = format!(
        r#"{{"id":"msg_01","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{{"type":"text","text":{text}}}],"stop_reason":"end_turn","stop_sequence":null,"usage":{{"input_tokens":{input},"output_tokens":{output},"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}}"#
    );
    Reply::message_with(&body, &[("request-id", "req_test_123")])
}

/// The stub server. It serves one connection per scripted reply. After the script runs out it answers 500, so an
/// unexpected extra attempt is visible in the results.
pub struct Stub {
    pub base_url: String,
    received: Arc<Mutex<Vec<Received>>>,
}

impl Stub {
    pub fn start(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let address = listener.local_addr().expect("local address");
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&received);
        thread::spawn(move || {
            let mut replies = replies.into_iter();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let Some(request) = read_request(&mut stream) else {
                    continue;
                };
                log.lock().unwrap().push(request);
                let reply = replies.next().unwrap_or_else(|| {
                    Reply::status_with(500, r#"{"error":{"message":"stub script exhausted"}}"#, &[])
                });
                for (pause, bytes) in &reply.pieces {
                    thread::sleep(*pause);
                    let _ = stream.write_all(bytes);
                }
                let _ = stream.shutdown(Shutdown::Both);
            }
        });
        Self {
            base_url: format!("http://{address}"),
            received,
        }
    }

    /// Every request received so far, in order.
    pub fn received(&self) -> Vec<Received> {
        self.received.lock().unwrap().clone()
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Received> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 1024];
    let head_end = loop {
        if let Some(at) = find(&bytes, b"\r\n\r\n") {
            break at;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&bytes[..head_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let path = request_line.split_whitespace().nth(1)?.to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let length: usize = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(0);
    let mut body = bytes[head_end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Some(Received {
        path,
        headers,
        body,
    })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// A local address with nothing listening: connecting to it is refused.
pub fn closed_base_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    drop(listener);
    format!("http://{address}")
}

use hypertrial_contracts::{RecordId, Text};
use hypertrial_model::{ApiKey, Included, Message, Part, Request, Role, Sleeper};
use serde_json::json;
use std::time::Duration as StdDuration;

/// A key with the right shape. It is not a real key, and it is the string the redaction tests search for.
pub const FAKE_KEY: &str = "sk-ant-api03-FAKE-TEST-KEY-0123456789";

pub fn key() -> ApiKey {
    ApiKey::new(FAKE_KEY).expect("the fake key has the key shape")
}

/// A request with a schema that uses a keyword the API rejects, so the stripping is visible in the body.
pub fn request() -> Request {
    Request {
        call_id: RecordId::new("call-1").expect("id"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        prompt_version: Text::new("claims-v1").expect("prompt version"),
        system: "You judge claims.".to_owned(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![
                Part::Text("Is 2 < 3?".to_owned()),
                Part::Source {
                    source: Included::Path("src/queue.py".to_owned()),
                    bytes: "print(1)".to_owned(),
                },
            ],
        }],
        schema: Some(json!({
            "type": "object",
            "properties": { "answer": { "type": "boolean", "minLength": 1 } },
            "required": ["answer"],
            "additionalProperties": false
        })),
        max_output_tokens: 256,
        recorded_at: "2026-12-19T10:00:00Z".to_owned(),
    }
}

/// The body `request()` must encode to: sorted keys, and `minLength` removed.
pub const GOLDEN_BODY: &str = r#"{"max_tokens":256,"messages":[{"content":"Is 2 < 3?--- source path: src/queue.py ---\nprint(1)\n","role":"user"}],"model":"claude-haiku-5-5","output_config":{"format":{"schema":{"additionalProperties":false,"properties":{"answer":{"type":"boolean"}},"required":["answer"],"type":"object"},"type":"json_schema"}},"stream":true,"system":"You judge claims."}"#;

/// Records every sleep instead of sleeping.
#[derive(Debug, Default)]
pub struct Recorder {
    pub sleeps: Mutex<Vec<StdDuration>>,
}

impl Recorder {
    pub fn sleeps(&self) -> Vec<StdDuration> {
        self.sleeps.lock().unwrap().clone()
    }
}

impl Sleeper for Recorder {
    fn sleep(&self, duration: StdDuration) {
        self.sleeps.lock().unwrap().push(duration);
    }
}

/// Seconds as a `Duration`, for readable expectations.
pub fn secs(n: u64) -> StdDuration {
    StdDuration::from_secs(n)
}

/// Each wait lies between half of its backoff and all of it: the jitter the gateway applies to backoffs.
pub fn assert_jittered(waits: &[StdDuration], bases: &[StdDuration]) {
    assert_eq!(waits.len(), bases.len(), "one wait per retry");
    for (wait, base) in waits.iter().zip(bases) {
        assert!(
            *wait >= *base / 2 && *wait <= *base,
            "{wait:?} is outside the jitter of {base:?}"
        );
    }
}
