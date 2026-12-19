//! A local stub of the Messages API on 127.0.0.1 with an ephemeral port. It answers connections in order with
//! scripted replies, and records each request it receives. No test reaches the network.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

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

/// One scripted reply.
#[derive(Debug, Clone)]
pub struct Reply {
    raw: Vec<u8>,
    delay: Duration,
}

impl Reply {
    /// A reply with `status`, a JSON body and the given extra headers.
    pub fn json(status: u16, body: &str) -> Self {
        Self::status_with(status, body, &[])
    }

    pub fn status_with(status: u16, body: &str, headers: &[(&str, &str)]) -> Self {
        let mut head = format!("HTTP/1.1 {status} Scripted\r\n");
        head.push_str("Content-Type: application/json\r\n");
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("Connection: close\r\n\r\n");
        let mut raw = head.into_bytes();
        raw.extend_from_slice(body.as_bytes());
        Self {
            raw,
            delay: Duration::ZERO,
        }
    }

    /// Exactly these bytes, then the connection closes. Used for truncated replies.
    pub fn raw(bytes: &[u8]) -> Self {
        Self {
            raw: bytes.to_vec(),
            delay: Duration::ZERO,
        }
    }

    /// Waits before answering, so the client's time limit can expire first.
    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

/// A success reply for a Haiku call that reports `input` and `output` tokens.
pub fn haiku_answer(text: &str, input: u64, output: u64) -> Reply {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    let body = format!(
        r#"{{"id":"msg_01","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{{"type":"text","text":"{escaped}"}}],"stop_reason":"end_turn","stop_sequence":null,"usage":{{"input_tokens":{input},"output_tokens":{output},"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}}"#
    );
    Reply::status_with(200, &body, &[("request-id", "req_test_123")])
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
                thread::sleep(reply.delay);
                let _ = stream.write_all(&reply.raw);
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
pub const GOLDEN_BODY: &str = r#"{"max_tokens":256,"messages":[{"content":"Is 2 < 3?--- source path: src/queue.py ---\nprint(1)\n","role":"user"}],"model":"claude-haiku-5-5","output_config":{"format":{"schema":{"additionalProperties":false,"properties":{"answer":{"type":"boolean"}},"required":["answer"],"type":"object"},"type":"json_schema"}},"system":"You judge claims."}"#;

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
