//! A loopback stub of the OpenAI Responses API for this crate's tests. It binds 127.0.0.1 on an ephemeral port, answers each
//! connection with the next scripted reply, and records the body of each request. Past its script it answers 500, so an extra
//! attempt is visible. No test reaches the network.

#![allow(dead_code)]

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// The model every reply names: the price table's OpenAI model.
pub const MODEL: &str = "gpt-6.1-terra";

/// One scripted reply: a status, a content type and a body, which the stub writes in one piece.
pub struct Reply {
    status: u16,
    content_type: &'static str,
    body: String,
}

impl Reply {
    /// A 200 event stream with `events`, and a request id.
    pub fn stream(events: String) -> Self {
        Self {
            status: 200,
            content_type: "text/event-stream",
            body: events,
        }
    }

    /// A JSON error reply with `status`.
    pub fn error(status: u16, body: Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.to_string(),
        }
    }
}

/// The stub server. Requests are read in order, one connection each.
pub struct Stub {
    pub base_url: String,
    bodies: Arc<Mutex<Vec<String>>>,
}

impl Stub {
    pub fn start(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral loopback port");
        let address = listener.local_addr().expect("the local address");
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&bodies);
        thread::spawn(move || {
            let mut replies = replies.into_iter();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let Some(body) = read_request(&mut stream) else {
                    continue;
                };
                seen.lock().unwrap().push(body);
                let reply = replies.next().unwrap_or_else(|| {
                    Reply::error(500, json!({"error": {"message": "stub script exhausted"}}))
                });
                let head = format!(
                    "HTTP/1.1 {} STUB\r\ncontent-type: {}\r\ncontent-length: {}\r\nx-request-id: req_stub_{}\r\nconnection: close\r\n\r\n",
                    reply.status,
                    reply.content_type,
                    reply.body.len(),
                    seen.lock().unwrap().len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(reply.body.as_bytes());
                let _ = stream.shutdown(Shutdown::Both);
            }
        });
        Self {
            base_url: format!("http://{address}"),
            bodies,
        }
    }

    /// How many requests the stub has received.
    pub fn requests(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }

    /// The body of each request received, in order.
    pub fn bodies(&self) -> Vec<String> {
        self.bodies.lock().unwrap().clone()
    }
}

/// Reads one request, returning its body. A request whose head cannot be read is skipped.
fn read_request(stream: &mut TcpStream) -> Option<String> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 1024];
    let head_end = loop {
        if let Some(at) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break at;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&bytes[..head_end]).into_owned();
    let length: usize = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0);
    let mut body = bytes[head_end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Some(String::from_utf8_lossy(&body).into_owned())
}

/// The usage of a reply: 100 input and 20 output tokens, 12 of them reasoning.
pub fn usage() -> Value {
    json!({
        "input_tokens": 100,
        "input_tokens_details": { "cached_tokens": 0 },
        "output_tokens": 20,
        "output_tokens_details": { "reasoning_tokens": 12 },
        "total_tokens": 120
    })
}

/// A message item whose content is `parts`.
pub fn message(parts: Value) -> Value {
    json!({
        "type": "message",
        "id": "msg_stub_1",
        "role": "assistant",
        "status": "completed",
        "content": parts
    })
}

/// An `output_text` part with `text`.
pub fn output_text(text: &str) -> Value {
    json!({ "type": "output_text", "text": text, "annotations": [] })
}

/// A final response with `status`, `output` and `usage`. A `None` usage is left out.
pub fn response(status: &str, output: Value, usage: Option<Value>) -> Value {
    let mut response = json!({
        "id": "resp_stub_1",
        "object": "response",
        "model": MODEL,
        "status": status,
        "service_tier": "default",
        "output": output
    });
    if let Some(usage) = usage {
        response["usage"] = usage;
    }
    response
}

/// One server-sent event, as the API writes it.
pub fn event(name: &str, data: &Value) -> String {
    format!("event: {name}\ndata: {data}\n\n")
}

/// A whole stream: a `response.created` event, then the terminal event `name` carrying `response`, then the end marker.
pub fn stream(name: &str, response: Value) -> String {
    event(
        "response.created",
        &json!({"type": "response.created", "response": {}}),
    ) + &event(name, &json!({"type": name, "response": response}))
        + "data: [DONE]\n\n"
}

/// A 200 reply whose answer is `text`, as the model writes it, and which completed with `usage`.
pub fn answer(text: &str, usage: Option<Value>) -> Reply {
    let output = json!([
        { "type": "reasoning", "id": "rs_stub_1", "summary": [] },
        message(json!([output_text(text)]))
    ]);
    Reply::stream(stream(
        "response.completed",
        response("completed", output, usage),
    ))
}

/// The answer that is a review of `review`, as the schema asks it.
pub fn review(review: &str) -> Reply {
    answer(&json!({ "review": review }).to_string(), Some(usage()))
}
