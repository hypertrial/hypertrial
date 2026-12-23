//! Assembles one Messages API reply from the server-sent event stream of a streamed request. The caller reads the whole
//! stream first. This module frames the events, checks their order and joins the deltas into the one message object an
//! unstreamed reply has. That object is then judged by `reply::success`, which keeps every other rule.

use super::reply;
use crate::provider::ProviderError;
use crate::strict;
use serde_json::{Map, Value, json};

/// The fixed phrases of a stream that cannot be assembled. None holds provider text.
pub(super) const NOT_EVENT_STREAM: &str = "the reply is not an event stream";
const NOT_UTF8: &str = "the reply is not valid UTF-8";
const EVENT_SHAPE: &str = "a stream event lacks a field it needs";
const EVENT_TYPE: &str = "a stream event's type does not match its event field";
const OUT_OF_ORDER: &str = "a stream event is out of order";
const DELTA: &str = "a stream delta does not fit its content block";
const STREAM_ERROR: &str = "the stream reported an error";
const CUT_SHORT: &str = "the reply was cut short";
const NO_OUTPUT_COUNT: &str = "the stream gives no output count";

/// The usage counts that the reply rules read. They are cumulative, so each one is the largest seen.
const COUNTS: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cache_creation_input_tokens",
    "cache_read_input_tokens",
];

/// Whether a 200 reply's content type names an event stream. Parameters after the media type, such as a charset, are
/// ignored.
pub(super) fn is_event_stream(content_type: Option<&str>) -> bool {
    content_type
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"))
}

/// The message object of the stream `raw`, as JSON bytes for `reply::success`. `key` is the secret the attempt was signed
/// with. A stream that is not valid UTF-8, is not framed as events, holds an event out of order or one that does not
/// parse, reports an error, gives no output count, or ends before `message_stop` is malformed, with a fixed phrase that
/// says which. A stream that holds the key is refused with the key's phrase, whether or not it stopped.
pub(super) fn assemble(raw: &[u8], key: &str) -> Result<Vec<u8>, ProviderError> {
    let text = std::str::from_utf8(raw).map_err(|_| malformed(NOT_UTF8))?;
    let mut assembly = Assembly::new(key);
    assembly.leaked = reply::leaks(text, key);
    let mut event = Event::default();
    for line in lines(text) {
        if line.is_empty() {
            if let Some((name, data)) = event.dispatch() {
                assembly.event(name.as_deref(), &data)?;
            }
        } else if line.starts_with(':') {
            // A comment is skipped. Its text is still in the raw bytes, which the key check covers.
        } else {
            let (field, value) = match line.split_once(':') {
                Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
                None => (line, ""),
            };
            event.field(field, value);
        }
    }
    // A pending event that the body ends inside was not received, so it is dropped with `event`.
    let leaked = assembly.leaked;
    if leaked && assembly.phase != Phase::Stopped {
        // Without a stop no usage is final, so this refusal reads none, as the cut stream it is would be charged.
        return Err(malformed(reply::KEY_REASON));
    }
    let message = assembly.finish()?;
    let bytes = serde_json::to_vec(&message).map_err(|_| malformed(EVENT_SHAPE))?;
    if leaked {
        return Err(reply::unsafe_reply(&bytes));
    }
    Ok(bytes)
}

/// Whether an assembly error only says that the stream had not stopped. A failed read keeps its own error for such a
/// stream, and reports any other reason the bytes hold.
pub(super) fn merely_unstopped(error: &ProviderError) -> bool {
    matches!(error, ProviderError::Malformed { reason, .. } if *reason == CUT_SHORT)
}

/// The bytes of `raw` without a last character that the read did not finish. A read that failed can stop inside a
/// character, which says nothing about the stream.
pub(super) fn read_prefix(raw: &[u8]) -> &[u8] {
    match std::str::from_utf8(raw) {
        Err(error) if error.error_len().is_none() => &raw[..error.valid_up_to()],
        _ => raw,
    }
}

fn malformed(reason: &'static str) -> ProviderError {
    ProviderError::Malformed {
        reason,
        usage: None,
        model: None,
    }
}

/// The complete lines of `text`, each ended by LF, CRLF or CR. A last piece with no terminator is not a line, and an
/// event cannot end on it, so it is left out.
fn lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['\r', '\n']) {
        lines.push(&rest[..at]);
        let end = if rest[at..].starts_with("\r\n") {
            at + 2
        } else {
            at + 1
        };
        rest = &rest[end..];
    }
    lines
}

/// The fields of the event being read. Its data lines are joined with a newline.
#[derive(Default)]
struct Event {
    name: Option<String>,
    data: Option<String>,
}

impl Event {
    fn field(&mut self, field: &str, value: &str) {
        match field {
            "event" => self.name = Some(value.to_owned()),
            "data" => {
                let data = self.data.get_or_insert_with(String::new);
                data.push_str(value);
                data.push('\n');
            }
            // `id`, `retry` and any other field are not used by this client.
            _ => {}
        }
    }

    /// The event at a blank line, if it has data. The fields are reset either way.
    fn dispatch(&mut self) -> Option<(Option<String>, String)> {
        let name = self.name.take();
        let mut data = self.data.take()?;
        data.pop();
        Some((name, data))
    }
}

/// Where the stream is in the order the API sends it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Before `message_start`.
    Start,
    /// After `message_start`, or after a content block has stopped, and before `message_delta`.
    Between,
    /// Inside a content block.
    Open,
    /// After `message_delta`, and before `message_stop`.
    Delta,
    /// After `message_stop`.
    Stopped,
}

/// A content block, as it is assembled. A block that the reply rules refuse is kept as it started, and its deltas are
/// not read, because the refusal does not depend on them.
enum Block {
    Text(String),
    Thinking {
        thinking: String,
        signature: String,
    },
    /// A `redacted_thinking` block. It arrives whole, so a delta for it is malformed.
    Whole(Value),
    /// Any other block type, which arrives as its start and takes no delta that matters.
    Other(Value),
}

impl Block {
    fn into_value(self) -> Value {
        match self {
            Self::Text(text) => json!({ "type": "text", "text": text }),
            Self::Thinking {
                thinking,
                signature,
            } => json!({ "type": "thinking", "thinking": thinking, "signature": signature }),
            Self::Whole(value) | Self::Other(value) => value,
        }
    }
}

struct Assembly<'a> {
    key: &'a str,
    /// Whether the key appears in the raw bytes or in the data of an event, which refuses the reply once it is complete.
    leaked: bool,
    phase: Phase,
    /// The four fields of the message that `message_start` gives.
    message: Map<String, Value>,
    usage: Map<String, Value>,
    blocks: Vec<Block>,
    open: Option<Block>,
    stop_reason: Value,
    stop_sequence: Value,
    /// Whether a `message_delta` has given an output count, which the final usage needs.
    output_counted: bool,
}

impl<'a> Assembly<'a> {
    fn new(key: &'a str) -> Self {
        Self {
            key,
            leaked: false,
            phase: Phase::Start,
            message: Map::new(),
            usage: Map::new(),
            blocks: Vec::new(),
            open: None,
            stop_reason: Value::Null,
            stop_sequence: Value::Null,
            output_counted: false,
        }
    }

    /// Reads one event: its data is parsed strictly and its type is found, then the event is applied in order.
    fn event(&mut self, name: Option<&str>, data: &str) -> Result<(), ProviderError> {
        let value =
            strict::parse_str(data).map_err(|flaw| malformed(strict::reply_reason(flaw)))?;
        let Value::Object(object) = &value else {
            return Err(malformed(EVENT_SHAPE));
        };
        let type_name = match object.get("type") {
            None => None,
            Some(Value::String(type_name)) => Some(type_name.as_str()),
            Some(_) => return Err(malformed(EVENT_TYPE)),
        };
        let kind = match (name, type_name) {
            (Some(name), Some(type_name)) if name != type_name => {
                return Err(malformed(EVENT_TYPE));
            }
            (Some(name), _) => name,
            (None, Some(type_name)) => type_name,
            (None, None) => return Err(malformed(EVENT_TYPE)),
        };
        if reply::value_has_key(&value, self.key) {
            self.leaked = true;
        }
        match kind {
            "error" => Err(malformed(STREAM_ERROR)),
            "message_start" => self.message_start(object),
            "content_block_start" => self.block_start(object),
            "content_block_delta" => self.block_delta(object),
            "content_block_stop" => self.block_stop(object),
            "message_delta" => self.message_delta(object),
            "message_stop" => self.message_stop(),
            // A `ping`, and any event type this client does not know, is skipped once its data has parsed.
            _ => Ok(()),
        }
    }

    fn message_start(&mut self, object: &Map<String, Value>) -> Result<(), ProviderError> {
        if self.phase != Phase::Start {
            return Err(malformed(OUT_OF_ORDER));
        }
        let message = object
            .get("message")
            .and_then(Value::as_object)
            .ok_or_else(|| malformed(EVENT_SHAPE))?;
        for field in ["id", "type", "role", "model"] {
            let value = message.get(field).cloned().unwrap_or(Value::Null);
            self.message.insert(field.to_owned(), value);
        }
        if let Some(usage) = message.get("usage") {
            self.merge_usage(usage)?;
        }
        self.phase = Phase::Between;
        Ok(())
    }

    fn block_start(&mut self, object: &Map<String, Value>) -> Result<(), ProviderError> {
        if self.phase != Phase::Between || index_of(object)? != self.blocks.len() {
            return Err(malformed(OUT_OF_ORDER));
        }
        let block = object
            .get("content_block")
            .and_then(Value::as_object)
            .ok_or_else(|| malformed(EVENT_SHAPE))?;
        self.open = Some(match block.get("type").and_then(Value::as_str) {
            Some("text") => Block::Text(string_field(block, "text")?),
            Some("thinking") => Block::Thinking {
                thinking: string_field(block, "thinking")?,
                signature: block
                    .get("signature")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            Some("redacted_thinking") => Block::Whole(Value::Object(block.clone())),
            _ => Block::Other(Value::Object(block.clone())),
        });
        self.phase = Phase::Open;
        Ok(())
    }

    fn block_delta(&mut self, object: &Map<String, Value>) -> Result<(), ProviderError> {
        if self.phase != Phase::Open || index_of(object)? != self.blocks.len() {
            return Err(malformed(OUT_OF_ORDER));
        }
        let delta = object
            .get("delta")
            .and_then(Value::as_object)
            .ok_or_else(|| malformed(EVENT_SHAPE))?;
        let kind = delta
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match self.open.as_mut() {
            Some(Block::Text(text)) if kind == "text_delta" => {
                text.push_str(&string_field(delta, "text")?);
            }
            Some(Block::Thinking { thinking, .. }) if kind == "thinking_delta" => {
                thinking.push_str(&string_field(delta, "thinking")?);
            }
            Some(Block::Thinking { signature, .. }) if kind == "signature_delta" => {
                signature.push_str(&string_field(delta, "signature")?);
            }
            // The reply rules refuse this block whatever its deltas hold.
            Some(Block::Other(_)) => {}
            _ => return Err(malformed(DELTA)),
        }
        Ok(())
    }

    fn block_stop(&mut self, object: &Map<String, Value>) -> Result<(), ProviderError> {
        if self.phase != Phase::Open || index_of(object)? != self.blocks.len() {
            return Err(malformed(OUT_OF_ORDER));
        }
        if let Some(block) = self.open.take() {
            self.blocks.push(block);
        }
        self.phase = Phase::Between;
        Ok(())
    }

    /// One or more `message_delta` events may follow the blocks. The last stop reason that is not null stands.
    fn message_delta(&mut self, object: &Map<String, Value>) -> Result<(), ProviderError> {
        if !matches!(self.phase, Phase::Between | Phase::Delta) {
            return Err(malformed(OUT_OF_ORDER));
        }
        let delta = object
            .get("delta")
            .and_then(Value::as_object)
            .ok_or_else(|| malformed(EVENT_SHAPE))?;
        if let Some(reason) = delta.get("stop_reason").filter(|reason| !reason.is_null()) {
            self.stop_reason = reason.clone();
        }
        if let Some(sequence) = delta
            .get("stop_sequence")
            .filter(|sequence| !sequence.is_null())
        {
            self.stop_sequence = sequence.clone();
        }
        if let Some(usage) = object.get("usage") {
            let counted = self.merge_usage(usage)?;
            self.output_counted |= counted;
        }
        self.phase = Phase::Delta;
        Ok(())
    }

    /// Merges one usage object into the counts, and says whether it gives an output count. Each count of `COUNTS` is the
    /// largest seen, in `message_start` or any `message_delta`. A null count changes nothing, and a count that is not a
    /// whole number is malformed. Other fields are kept as they come.
    fn merge_usage(&mut self, usage: &Value) -> Result<bool, ProviderError> {
        let usage = usage.as_object().ok_or_else(|| malformed(EVENT_SHAPE))?;
        for (name, count) in usage {
            if !COUNTS.contains(&name.as_str()) {
                self.usage.insert(name.clone(), count.clone());
                continue;
            }
            match count {
                Value::Null => {}
                Value::Number(_) => {
                    let count = count.as_u64().ok_or_else(|| malformed(EVENT_SHAPE))?;
                    let seen = self.usage.get(name).and_then(Value::as_u64).unwrap_or(0);
                    self.usage
                        .insert(name.clone(), Value::from(seen.max(count)));
                }
                _ => return Err(malformed(EVENT_SHAPE)),
            }
        }
        Ok(usage
            .get("output_tokens")
            .is_some_and(|count| count.as_u64().is_some()))
    }

    fn message_stop(&mut self) -> Result<(), ProviderError> {
        if self.phase != Phase::Delta {
            return Err(malformed(OUT_OF_ORDER));
        }
        self.phase = Phase::Stopped;
        Ok(())
    }

    /// The assembled message, once the stream has stopped. A stream that stopped earlier was cut short.
    fn finish(mut self) -> Result<Value, ProviderError> {
        if self.phase != Phase::Stopped {
            return Err(malformed(CUT_SHORT));
        }
        if !self.output_counted {
            return Err(malformed(NO_OUTPUT_COUNT));
        }
        let content = self.blocks.into_iter().map(Block::into_value).collect();
        self.message
            .insert("content".to_owned(), Value::Array(content));
        self.message
            .insert("stop_reason".to_owned(), self.stop_reason);
        self.message
            .insert("stop_sequence".to_owned(), self.stop_sequence);
        self.message
            .insert("usage".to_owned(), Value::Object(self.usage));
        Ok(Value::Object(self.message))
    }
}

fn index_of(object: &Map<String, Value>) -> Result<usize, ProviderError> {
    object
        .get("index")
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok())
        .ok_or_else(|| malformed(EVENT_SHAPE))
}

fn string_field(object: &Map<String, Value>, name: &str) -> Result<String, ProviderError> {
    object
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| malformed(EVENT_SHAPE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ReplyFacts;
    use proptest::prelude::*;

    const KEY: &str = "sk-ant-api03-FAKE-TEST-KEY-0123456789";

    fn event(name: &str, data: &Value) -> String {
        format!("event: {name}\ndata: {data}\n\n")
    }

    fn start() -> String {
        event(
            "message_start",
            &json!({"type": "message_start", "message": {
                "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
                "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 3, "output_tokens": 1}
            }}),
        )
    }

    fn finish() -> String {
        event(
            "message_delta",
            &json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                    "usage": {"output_tokens": 5}}),
        ) + &event("message_stop", &json!({"type": "message_stop"}))
    }

    fn block_start(index: usize, block: Value) -> String {
        event(
            "content_block_start",
            &json!({"type": "content_block_start", "index": index, "content_block": block}),
        )
    }

    fn block_stop(index: usize) -> String {
        event(
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": index}),
        )
    }

    fn delta(index: usize, delta: Value) -> String {
        event(
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": index, "delta": delta}),
        )
    }

    /// A `message_delta` event with the given delta and, if any, usage.
    fn delta_event(delta: Value, usage: Option<Value>) -> String {
        let mut data = json!({"type": "message_delta", "delta": delta});
        if let Some(usage) = usage {
            data["usage"] = usage;
        }
        event("message_delta", &data)
    }

    /// A complete stream with one text block, whose only `message_delta` is `delta`.
    fn with_delta(delta: String) -> String {
        start()
            + &block_start(0, json!({"type": "text", "text": ""}))
            + &block_stop(0)
            + &delta
            + &event("message_stop", &json!({"type": "message_stop"}))
    }

    /// A complete stream whose one text block is the deltas `pieces`, in order.
    fn text_stream(pieces: &[&str]) -> String {
        let mut out = start() + &block_start(0, json!({"type": "text", "text": ""}));
        for piece in pieces {
            out += &delta(0, json!({"type": "text_delta", "text": piece}));
        }
        out + &block_stop(0) + &finish()
    }

    fn assembled(stream: &str) -> Value {
        let bytes = assemble(stream.as_bytes(), "").expect("the stream assembles");
        serde_json::from_slice(&bytes).expect("the assembled message is JSON")
    }

    fn refused(stream: &str, key: &str) -> ProviderError {
        assemble(stream.as_bytes(), key).expect_err("the stream is refused")
    }

    /// The stream judged as a reply: assembled, then checked by `reply::success`, which sees the assembled text.
    fn judged(stream: &str, key: &str) -> Result<crate::response::Response, ProviderError> {
        let bytes = assemble(stream.as_bytes(), key)?;
        let facts = ReplyFacts::new(None, stream.as_bytes(), key);
        reply::success(&bytes, false, &facts, key)
    }

    fn reason_of(error: &ProviderError) -> &'static str {
        match error {
            ProviderError::Malformed { reason, .. } => reason,
            other => panic!("expected a malformed reply, got {other:?}"),
        }
    }

    #[test]
    fn the_content_type_names_an_event_stream_whatever_its_case_or_parameters() {
        assert!(is_event_stream(Some("text/event-stream")));
        assert!(is_event_stream(Some("Text/Event-Stream; charset=utf-8")));
        assert!(!is_event_stream(Some("application/json")));
        assert!(!is_event_stream(Some("text/event-stream-x")));
        assert!(!is_event_stream(None));
    }

    #[test]
    fn text_deltas_are_joined_in_order_and_the_message_has_the_reply_shape() {
        let message = assembled(&text_stream(&["{\"a\"", ":1", "}"]));
        assert_eq!(message["id"], "msg_1");
        assert_eq!(message["type"], "message");
        assert_eq!(message["model"], "claude-haiku-5-5");
        assert_eq!(message["stop_reason"], "end_turn");
        assert_eq!(message["stop_sequence"], Value::Null);
        assert_eq!(message["content"][0]["text"], "{\"a\":1}");
        assert_eq!(message["content"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn message_delta_counts_are_the_largest_seen() {
        let message = assembled(&text_stream(&["x"]));
        assert_eq!(message["usage"]["input_tokens"], 3, "not in message_delta");
        assert_eq!(
            message["usage"]["output_tokens"], 5,
            "larger than message_start's"
        );

        let stream = start()
            + &block_start(0, json!({"type": "text", "text": ""}))
            + &block_stop(0)
            + &delta_event(
                json!({"stop_reason": "end_turn"}),
                Some(json!({"input_tokens": 9, "output_tokens": 0})),
            )
            + &event("message_stop", &json!({"type": "message_stop"}));
        let message = assembled(&stream);
        assert_eq!(message["usage"]["input_tokens"], 9, "a larger count stands");
        assert_eq!(
            message["usage"]["output_tokens"], 1,
            "a smaller count does not"
        );
    }

    #[test]
    fn a_count_only_grows_and_a_null_count_changes_nothing() {
        let stream = start()
            + &block_start(0, json!({"type": "text", "text": ""}))
            + &block_stop(0)
            + &delta_event(
                json!({"stop_reason": null}),
                Some(json!({"input_tokens": null, "output_tokens": 50})),
            )
            + &delta_event(
                json!({"stop_reason": null}),
                Some(
                    json!({"input_tokens": 2, "output_tokens": 0, "cache_read_input_tokens": null}),
                ),
            )
            + &event("message_stop", &json!({"type": "message_stop"}));
        let message = assembled(&stream);
        assert_eq!(
            message["usage"]["input_tokens"], 3,
            "null and smaller counts do not lower it"
        );
        assert_eq!(
            message["usage"]["output_tokens"], 50,
            "the largest seen stands"
        );
    }

    #[test]
    fn several_message_deltas_are_accepted_and_the_last_stop_reason_that_is_not_null_stands() {
        let stream = start()
            + &block_start(0, json!({"type": "text", "text": "x"}))
            + &block_stop(0)
            + &delta_event(
                json!({"stop_reason": null, "stop_sequence": null}),
                Some(json!({"output_tokens": 150, "service_tier": "standard"})),
            )
            + &delta_event(
                json!({"stop_reason": "end_turn", "stop_sequence": "END"}),
                Some(json!({"output_tokens": 200})),
            )
            + &delta_event(
                json!({"stop_reason": null, "stop_sequence": null}),
                Some(json!({"output_tokens": 200})),
            )
            + &event("message_stop", &json!({"type": "message_stop"}));
        let message = assembled(&stream);
        assert_eq!(message["stop_reason"], "end_turn");
        assert_eq!(
            message["stop_sequence"], "END",
            "the stop sequence is kept the same way"
        );
        assert_eq!(message["usage"]["output_tokens"], 200);
        assert_eq!(
            message["usage"]["service_tier"], "standard",
            "other fields come as they are"
        );
    }

    #[test]
    fn a_stream_without_an_output_count_in_any_message_delta_is_malformed_and_charged_the_worst_case()
     {
        let deltas = [
            delta_event(json!({"stop_reason": "end_turn"}), None),
            delta_event(
                json!({"stop_reason": "end_turn"}),
                Some(json!({"input_tokens": 9})),
            ),
            delta_event(
                json!({"stop_reason": "end_turn"}),
                Some(json!({"output_tokens": null})),
            ),
        ];
        for delta in deltas {
            let error = refused(&with_delta(delta), "");
            assert_eq!(reason_of(&error), NO_OUTPUT_COUNT);
            assert!(
                matches!(error, ProviderError::Malformed { usage: None, .. }),
                "no usage is read from a stream without a final count"
            );
        }
    }

    #[test]
    fn a_usage_that_is_not_an_object_is_malformed() {
        for delta in [
            delta_event(json!({"stop_reason": "end_turn"}), Some(json!([1]))),
            delta_event(json!({"stop_reason": "end_turn"}), Some(Value::Null)),
        ] {
            assert_eq!(reason_of(&refused(&with_delta(delta), "")), EVENT_SHAPE);
        }
        let start_usage_not_object = event(
            "message_start",
            &json!({"type": "message_start", "message": {
                "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
                "content": [], "stop_reason": null, "stop_sequence": null, "usage": 5
            }}),
        ) + &finish();
        assert_eq!(
            reason_of(&refused(&start_usage_not_object, "")),
            EVENT_SHAPE
        );
    }

    #[test]
    fn a_count_that_is_not_a_whole_number_is_malformed() {
        for usage in [
            json!({"output_tokens": 5.5}),
            json!({"output_tokens": "5"}),
            json!({"input_tokens": -1, "output_tokens": 5}),
        ] {
            let delta = delta_event(json!({"stop_reason": "end_turn"}), Some(usage));
            assert_eq!(reason_of(&refused(&with_delta(delta), "")), EVENT_SHAPE);
        }
    }

    #[test]
    fn a_message_delta_without_delta_is_malformed() {
        let stream = with_delta(event(
            "message_delta",
            &json!({"type": "message_delta", "usage": {"output_tokens": 5}}),
        ));
        assert_eq!(reason_of(&refused(&stream, "")), EVENT_SHAPE);
    }

    #[test]
    fn text_in_a_block_start_is_kept_before_its_deltas() {
        let text = start()
            + &block_start(0, json!({"type": "text", "text": "ab"}))
            + &delta(0, json!({"type": "text_delta", "text": "cd"}))
            + &block_stop(0)
            + &finish();
        assert_eq!(assembled(&text)["content"][0]["text"], "abcd");
        let thinking = start()
            + &block_start(
                0,
                json!({"type": "thinking", "thinking": "t", "signature": ""}),
            )
            + &delta(0, json!({"type": "thinking_delta", "thinking": "u"}))
            + &block_stop(0)
            + &finish();
        assert_eq!(assembled(&thinking)["content"][0]["thinking"], "tu");
    }

    #[test]
    fn a_delta_or_stop_with_the_wrong_index_is_out_of_order() {
        let open = start() + &block_start(0, json!({"type": "text", "text": ""}));
        let wrong_delta = open.clone() + &delta(1, json!({"type": "text_delta", "text": "x"}));
        let wrong_stop = open + &block_stop(1);
        for stream in [wrong_delta, wrong_stop] {
            assert_eq!(reason_of(&refused(&stream, "")), OUT_OF_ORDER);
        }
    }

    #[test]
    fn a_type_that_is_not_a_string_is_refused_even_under_an_event_field() {
        let ping = "event: ping\ndata: {\"type\": 5}\n\n";
        let stream = start() + ping + &finish();
        assert_eq!(reason_of(&refused(&stream, "")), EVENT_TYPE);
    }

    #[test]
    fn the_message_type_is_the_one_the_stream_sent() {
        let stream = event(
            "message_start",
            &json!({"type": "message_start", "message": {
                "id": "msg_1", "type": "other", "role": "assistant", "model": "claude-haiku-5-5",
                "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 3, "output_tokens": 1}
            }}),
        ) + &finish();
        assert_eq!(assembled(&stream)["type"], "other");
        let error = judged(&stream, "").expect_err("the reply is refused");
        assert_eq!(reason_of(&error), "the reply is not a message");
    }

    #[test]
    fn each_cache_count_is_the_largest_seen_and_a_null_or_smaller_one_changes_nothing() {
        let stream = event(
            "message_start",
            &json!({"type": "message_start", "message": {
                "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
                "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 3, "output_tokens": 1,
                          "cache_creation_input_tokens": 8000, "cache_read_input_tokens": 500}
            }}),
        ) + &block_start(0, json!({"type": "text", "text": ""}))
            + &block_stop(0)
            + &delta_event(
                json!({"stop_reason": "end_turn"}),
                Some(
                    json!({"output_tokens": 5, "cache_creation_input_tokens": null,
                            "cache_read_input_tokens": 0}),
                ),
            )
            + &event("message_stop", &json!({"type": "message_stop"}));
        let message = assembled(&stream);
        assert_eq!(
            message["usage"]["cache_creation_input_tokens"], 8000,
            "a null does not erase it"
        );
        assert_eq!(
            message["usage"]["cache_read_input_tokens"], 500,
            "a smaller count does not lower it"
        );
    }

    #[test]
    fn the_last_stop_reason_that_is_not_null_stands_over_an_earlier_one() {
        let two_reasons = |first: &str, second: &str| {
            start()
                + &block_start(0, json!({"type": "text", "text": ""}))
                + &block_stop(0)
                + &delta_event(
                    json!({"stop_reason": first}),
                    Some(json!({"output_tokens": 5})),
                )
                + &delta_event(
                    json!({"stop_reason": second}),
                    Some(json!({"output_tokens": 6})),
                )
                + &event("message_stop", &json!({"type": "message_stop"}))
        };
        assert_eq!(
            assembled(&two_reasons("end_turn", "max_tokens"))["stop_reason"],
            "max_tokens"
        );
        assert_eq!(
            assembled(&two_reasons("max_tokens", "end_turn"))["stop_reason"],
            "end_turn"
        );
    }

    #[test]
    fn a_later_message_delta_without_a_count_keeps_the_earlier_count() {
        let stream = start()
            + &block_start(0, json!({"type": "text", "text": ""}))
            + &block_stop(0)
            + &delta_event(
                json!({"stop_reason": null}),
                Some(json!({"output_tokens": 50})),
            )
            + &delta_event(json!({"stop_reason": "end_turn"}), None)
            + &event("message_stop", &json!({"type": "message_stop"}));
        let message = assembled(&stream);
        assert_eq!(message["usage"]["output_tokens"], 50);
        assert_eq!(message["stop_reason"], "end_turn");
    }

    #[test]
    fn a_stream_that_holds_the_key_and_did_not_stop_is_refused_with_the_key_phrase_and_no_usage() {
        let stream =
            start() + &block_start(0, json!({"type": "text", "text": KEY})) + &block_stop(0);
        assert!(matches!(
            refused(&stream, KEY),
            ProviderError::Malformed {
                reason: reply::KEY_REASON,
                usage: None,
                model: None
            }
        ));
    }

    #[test]
    fn a_failed_read_that_stops_inside_a_character_is_cut_short_and_an_error_event_is_not() {
        let whole = text_stream(&["é"]);
        let at = whole.find('é').expect("the character");
        let cut = &whole.as_bytes()[..at + 1];
        let error = assemble(read_prefix(cut), "").expect_err("the stream had not stopped");
        assert_eq!(reason_of(&error), CUT_SHORT);
        assert!(merely_unstopped(&error));
        let failed = refused(
            &(start()
                + &event(
                    "error",
                    &json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}),
                )),
            "",
        );
        assert!(!merely_unstopped(&failed));
    }

    #[test]
    fn crlf_and_cr_line_ends_assemble_as_lf_does() {
        let lf = text_stream(&["a", "b"]);
        assert_eq!(
            assemble(lf.replace('\n', "\r\n").as_bytes(), "").expect("CRLF"),
            assemble(lf.as_bytes(), "").expect("LF")
        );
        assert_eq!(
            assemble(lf.replace('\n', "\r").as_bytes(), "").expect("CR"),
            assemble(lf.as_bytes(), "").expect("LF")
        );
    }

    #[test]
    fn data_lines_of_one_event_are_joined_with_a_newline() {
        let whole = text_stream(&["x"]);
        let split = whole.replacen("\"message\":{", "\ndata: \"message\":{", 1);
        assert_ne!(split, whole);
        assert_eq!(
            assemble(split.as_bytes(), "").expect("the split event parses"),
            assemble(whole.as_bytes(), "").expect("the whole event parses")
        );
    }

    #[test]
    fn a_string_split_across_two_data_lines_is_refused_because_the_join_adds_a_newline() {
        let whole = text_stream(&["abc"]);
        let split = whole.replacen("\"text\":\"abc\"", "\"text\":\"a\ndata: bc\"", 1);
        assert_ne!(split, whole);
        assert_eq!(reason_of(&refused(&split, "")), "the reply is not JSON");
    }

    #[test]
    fn comment_lines_and_fields_other_than_event_and_data_are_skipped() {
        let whole = text_stream(&["x"]);
        let commented = format!(
            ": keep-alive\n\n{}",
            whole.replacen("\n\n", "\n: event: error\nid: 7\nretry: 100\n\n", 1)
        );
        assert_eq!(
            assemble(commented.as_bytes(), "").expect("comments are skipped"),
            assemble(whole.as_bytes(), "").expect("the plain stream assembles")
        );
    }

    #[test]
    fn pings_and_unknown_events_are_skipped_once_their_data_parses() {
        let whole = text_stream(&["x"]);
        let noisy = format!(
            "{}{}{}event: future_event\ndata: {{\"type\":\"future_event\",\"n\":[1,2]}}\n\ndata: {{\"type\":\"ping\"}}\n\n{}",
            start(),
            event("ping", &json!({"type": "ping"})),
            block_start(0, json!({"type": "text", "text": ""})),
            delta(0, json!({"type": "text_delta", "text": "x"})) + &block_stop(0) + &finish()
        );
        assert_eq!(
            assemble(noisy.as_bytes(), "").expect("the noise is skipped"),
            assemble(whole.as_bytes(), "").expect("the plain stream assembles")
        );
    }

    #[test]
    fn an_unknown_event_with_bad_data_is_still_refused() {
        let stream = start() + "event: future_event\ndata: {\"a\":1,\"a\":2}\n\n";
        assert_eq!(
            reason_of(&refused(&stream, "")),
            "the reply repeats an object key"
        );
    }

    #[test]
    fn the_event_field_must_agree_with_the_type_in_the_data() {
        let mismatched =
            start() + "event: content_block_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        assert_eq!(
            reason_of(&refused(&mismatched, "")),
            "a stream event's type does not match its event field"
        );
        let untyped = start() + "data: {\"index\":0}\n\n";
        assert_eq!(
            reason_of(&refused(&untyped, "")),
            "a stream event's type does not match its event field"
        );
    }

    #[test]
    fn a_type_in_the_data_alone_is_enough_when_the_event_field_is_absent() {
        let bare = text_stream(&["x"]).replace("event: ", "event_absent: ");
        assert_eq!(
            assemble(bare.as_bytes(), "").expect("the data types name each event"),
            assemble(text_stream(&["x"]).as_bytes(), "").expect("the plain stream")
        );
    }

    #[test]
    fn a_known_event_out_of_order_is_refused() {
        let text_block = || block_start(0, json!({"type": "text", "text": ""}));
        let cases: Vec<(&str, String)> = vec![
            ("a block before message_start", text_block() + &start()),
            (
                "a block index that is not the next one",
                start() + &block_start(1, json!({"type": "text", "text": ""})),
            ),
            (
                "a delta before its block starts",
                start() + &delta(0, json!({"type": "text_delta", "text": "x"})),
            ),
            (
                "a stop for a block that is not open",
                start() + &block_stop(0),
            ),
            (
                "a block that is not stopped before message_delta",
                start() + &text_block() + &finish(),
            ),
            (
                "message_stop before message_delta",
                start() + &event("message_stop", &json!({"type": "message_stop"})),
            ),
            ("a second message_start", start() + &start()),
            (
                "a known event after message_stop",
                text_stream(&["x"]) + &block_start(1, json!({"type": "text", "text": ""})),
            ),
            (
                "a content block after message_delta",
                start()
                    + &block_start(0, json!({"type": "text", "text": ""}))
                    + &block_stop(0)
                    + &delta_event(
                        json!({"stop_reason": "end_turn"}),
                        Some(json!({"output_tokens": 5})),
                    )
                    + &block_start(1, json!({"type": "text", "text": ""})),
            ),
            (
                "message_delta after message_stop",
                text_stream(&["x"]) + &finish(),
            ),
        ];
        for (label, stream) in cases {
            assert_eq!(
                reason_of(&refused(&stream, "")),
                "a stream event is out of order",
                "{label}"
            );
        }
    }

    #[test]
    fn a_delta_that_does_not_fit_its_block_is_refused() {
        let cases = [
            json!({"type": "thinking_delta", "thinking": "x"}),
            json!({"type": "input_json_delta", "partial_json": "{"}),
            json!({"type": "citations_delta", "citation": {}}),
        ];
        for case in cases {
            let stream = start()
                + &block_start(0, json!({"type": "text", "text": ""}))
                + &delta(0, case.clone())
                + &block_stop(0)
                + &finish();
            assert_eq!(
                reason_of(&refused(&stream, "")),
                "a stream delta does not fit its content block",
                "{case}"
            );
        }
    }

    #[test]
    fn a_thinking_block_is_kept_with_its_text_and_signature_and_the_text_block_follows_it() {
        let stream = start()
            + &block_start(
                0,
                json!({"type": "thinking", "thinking": "", "signature": ""}),
            )
            + &delta(0, json!({"type": "thinking_delta", "thinking": "a"}))
            + &delta(0, json!({"type": "thinking_delta", "thinking": "b"}))
            + &delta(0, json!({"type": "signature_delta", "signature": "s1"}))
            + &block_stop(0)
            + &block_start(1, json!({"type": "text", "text": ""}))
            + &delta(1, json!({"type": "text_delta", "text": "hi"}))
            + &block_stop(1)
            + &finish();
        let message = assembled(&stream);
        assert_eq!(message["content"][0]["type"], "thinking");
        assert_eq!(message["content"][0]["thinking"], "ab");
        assert_eq!(message["content"][0]["signature"], "s1");
        assert_eq!(message["content"][1]["text"], "hi");
    }

    #[test]
    fn a_redacted_thinking_block_arrives_whole_and_takes_no_delta() {
        let whole = start()
            + &block_start(0, json!({"type": "redacted_thinking", "data": "opaque"}))
            + &block_stop(0)
            + &block_start(1, json!({"type": "text", "text": ""}))
            + &delta(1, json!({"type": "text_delta", "text": "hi"}))
            + &block_stop(1)
            + &finish();
        let message = assembled(&whole);
        assert_eq!(message["content"][0]["data"], "opaque");

        let with_delta = start()
            + &block_start(0, json!({"type": "redacted_thinking", "data": "opaque"}))
            + &delta(0, json!({"type": "thinking_delta", "thinking": "x"}))
            + &block_stop(0)
            + &finish();
        assert_eq!(
            reason_of(&refused(&with_delta, "")),
            "a stream delta does not fit its content block"
        );
    }

    #[test]
    fn a_block_of_another_type_is_kept_as_it_started_for_the_reply_rules_to_refuse() {
        let stream = start()
            + &block_start(
                0,
                json!({"type": "tool_use", "id": "toolu_1", "name": "read", "input": {}}),
            )
            + &delta(0, json!({"type": "input_json_delta", "partial_json": "{}"}))
            + &block_stop(0)
            + &finish();
        let message = assembled(&stream);
        assert_eq!(message["content"][0]["type"], "tool_use");
        assert_eq!(message["content"][0]["name"], "read");
    }

    #[test]
    fn an_error_event_refuses_the_stream_before_or_after_message_start() {
        let error = event(
            "error",
            &json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}),
        );
        for stream in [
            error.clone(),
            start() + &error,
            text_stream(&["x"]) + &error,
        ] {
            assert_eq!(
                reason_of(&refused(&stream, "")),
                "the stream reported an error"
            );
        }
    }

    #[test]
    fn a_stream_that_ends_before_message_stop_is_cut_short_at_every_length() {
        let complete = text_stream(&["{\"a\":", "1}"]);
        assert!(assemble(complete.as_bytes(), "").is_ok());
        for cut in 0..complete.len() {
            let prefix = &complete.as_bytes()[..cut];
            let error = assemble(prefix, "").expect_err("a prefix is not a whole reply");
            assert_eq!(reason_of(&error), "the reply was cut short", "cut at {cut}");
        }
    }

    #[test]
    fn a_partial_event_after_message_stop_is_not_received_and_does_not_refuse_the_reply() {
        let stream = text_stream(&["x"]) + "event: ping\ndata: {\"type\":";
        assert!(assemble(stream.as_bytes(), "").is_ok());
    }

    #[test]
    fn invalid_utf8_is_refused() {
        let mut bytes = text_stream(&["x"]).into_bytes();
        bytes.insert(10, 0xff);
        assert_eq!(
            reason_of(&assemble(&bytes, "").expect_err("refused")),
            "the reply is not valid UTF-8"
        );
    }

    #[test]
    fn a_duplicate_key_in_an_event_is_refused_with_no_usage() {
        let stream = format!(
            "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"a\",\"id\":\"b\"}}}}\n\n{}",
            finish()
        );
        assert_eq!(
            refused(&stream, ""),
            ProviderError::Malformed {
                reason: "the reply repeats an object key",
                usage: None,
                model: None,
            }
        );
    }

    #[test]
    fn the_key_is_refused_when_it_is_raw_escaped_in_an_event_or_split_across_deltas() {
        let raw_text = format!("a{KEY}");
        let raw = text_stream(&[raw_text.as_str()]);
        // The first letter written as a JSON escape: the raw bytes do not hold the key, the decoded text does.
        let escaped_key = format!("\\u0073{}", &KEY[1..]);
        assert!(!escaped_key.contains(KEY));
        let escaped = text_stream(&["x"]).replacen(
            "\"text\":\"x\"",
            &format!("\"text\":\"{escaped_key}\""),
            1,
        );
        assert!(!escaped.contains(KEY));
        let escaped_in_ping = text_stream(&["x"])
            + &format!("event: ping\ndata: {{\"type\":\"ping\",\"x\":\"{escaped_key}\"}}\n\n");
        let split = text_stream(&[&KEY[..12], &KEY[12..]]);
        let in_comment = format!(": {KEY}\n\n{}", text_stream(&["x"]));
        let in_thinking_split = start()
            + &block_start(
                0,
                json!({"type": "thinking", "thinking": "", "signature": ""}),
            )
            + &delta(0, json!({"type": "thinking_delta", "thinking": &KEY[..10]}))
            + &delta(0, json!({"type": "thinking_delta", "thinking": &KEY[10..]}))
            + &block_stop(0)
            + &finish();
        for stream in [raw, escaped, escaped_in_ping, in_comment] {
            assert_eq!(
                reason_of(&refused(&stream, KEY)),
                "the reply contains the configured key"
            );
        }
        // Split over two deltas, the key is in no one event, so `assemble` passes it on; the assembled text is refused.
        for stream in [split, in_thinking_split] {
            assert_eq!(
                reason_of(&judged(&stream, KEY).expect_err("refused")),
                "the reply contains the configured key"
            );
        }
    }

    #[test]
    fn a_refused_key_keeps_the_usage_of_a_complete_stream() {
        let raw_text = format!("a{KEY}");
        let stream = text_stream(&[raw_text.as_str()]);
        assert_eq!(
            refused(&stream, KEY),
            ProviderError::Malformed {
                reason: "the reply contains the configured key",
                usage: Some(crate::response::Usage {
                    input_tokens: 3,
                    output_tokens: 5,
                    ..crate::response::Usage::default()
                }),
                model: None,
            }
        );
    }

    /// Splits `text` into pieces at character boundaries, at the cut points given (taken modulo the length).
    fn split_at_chars(text: &str, cuts: &[usize]) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let mut points: Vec<usize> = cuts.iter().map(|cut| cut % (chars.len() + 1)).collect();
        points.sort_unstable();
        let mut pieces = Vec::new();
        let mut from = 0;
        for point in points {
            pieces.push(chars[from..point].iter().collect());
            from = point;
        }
        pieces.push(chars[from..].iter().collect());
        pieces
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic_the_assembler(
            bytes in prop::collection::vec(any::<u8>(), 0..512),
            key in prop_oneof![Just(String::new()), Just(KEY.to_owned())],
        ) {
            let _ = assemble(&bytes, &key);
        }

        #[test]
        fn arbitrary_event_lines_never_panic_the_assembler(
            lines in prop::collection::vec(
                prop::sample::select(vec![
                    "event: message_start",
                    "event: content_block_delta",
                    "event: message_stop",
                    "event: error",
                    "event: ping",
                    "data: {\"type\":\"message_start\",\"message\":{}}",
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}",
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"é\"}}",
                    "data: {\"type\":\"message_delta\",\"delta\":{}}",
                    "data: {\"type\":\"message_stop\"}",
                    "data: [1,",
                    ": comment",
                    "",
                    "",
                    "\r",
                ]),
                0..24,
            ),
            separator in prop::sample::select(vec!["\n", "\r\n", "\r"]),
        ) {
            let text = lines.join(separator);
            let _ = assemble(text.as_bytes(), KEY);
        }

        #[test]
        fn how_the_text_is_divided_into_deltas_does_not_change_the_message(
            text in "\\PC{0,40}",
            cuts in prop::collection::vec(any::<usize>(), 0..6),
        ) {
            let whole = text_stream(&[text.as_str()]);
            let pieces = split_at_chars(&text, &cuts);
            let refs: Vec<&str> = pieces.iter().map(String::as_str).collect();
            let divided = text_stream(&refs);
            prop_assert_eq!(
                assemble(divided.as_bytes(), KEY).expect("divided text assembles"),
                assemble(whole.as_bytes(), KEY).expect("whole text assembles")
            );
        }

        #[test]
        fn a_divided_reply_is_the_same_under_any_line_ends(
            text in "[ -~é😀\\n]{0,30}",
            cuts in prop::collection::vec(any::<usize>(), 0..4),
        ) {
            let pieces = split_at_chars(&text, &cuts);
            let refs: Vec<&str> = pieces.iter().map(String::as_str).collect();
            let lf = text_stream(&refs);
            prop_assert_eq!(
                assemble(lf.replace('\n', "\r\n").as_bytes(), "").expect("CRLF"),
                assemble(lf.as_bytes(), "").expect("LF")
            );
        }
    }
}
