//! Reads the Responses API's event stream. The stream is framed and its events are parsed here, and the one final event
//! is kept with its response, which is the only part of the stream the reply rules use. The other events must parse and
//! are otherwise ignored, so an event type this client does not know is accepted.

use crate::common::framing::{CUT_SHORT, NOT_UTF8, for_each_event, malformed};
use crate::common::scrub::{KEY_REASON, leaks, value_has_key};
use crate::provider::ProviderError;
use crate::strict;
use serde_json::{Map, Value};

const EVENT_SHAPE: &str = "a stream event lacks a field it needs";
const EVENT_TYPE: &str = "a stream event's type does not match its event field";
const STREAM_ERROR: &str = "the stream reported an error";
const DONE_EARLY: &str = "the stream's end marker came before its final event";

/// The end marker, which is data and not JSON. It is allowed once, after the final event, and nowhere else.
const DONE: &str = "[DONE]";

/// How the final event ends the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Final {
    /// `response.completed`.
    Completed,
    /// `response.incomplete`.
    Incomplete,
    /// `response.failed`.
    Failed,
}

impl Final {
    /// The status the final response must report for this event.
    pub(super) fn status(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Failed => "failed",
        }
    }
}

/// The final event of a stream, with its response. `trailing` says that an event came after it, which is malformed.
/// `leaked` says that the key is in the stream, in its raw bytes or in a decoded string.
pub(super) struct Terminal {
    pub(super) kind: Final,
    pub(super) response: Map<String, Value>,
    pub(super) trailing: bool,
    pub(super) leaked: bool,
}

/// Reads the stream `raw`, which the caller has read whole. `key` is the secret the attempt was signed with. A stream that
/// is not valid UTF-8 or not framed as events, an event that does not parse, an `error` event, or an end marker before
/// the final event is malformed. A stream with no final event was cut short, and one that holds the key without a final
/// event is refused with the key's phrase, as the Claude stream is.
pub(super) fn assemble(raw: &[u8], key: &str) -> Result<Terminal, ProviderError> {
    let text = std::str::from_utf8(raw).map_err(|_| malformed(NOT_UTF8))?;
    let mut leaked = leaks(text, key);
    let mut last: Option<(Final, Map<String, Value>)> = None;
    let mut trailing = false;
    let mut done = false;
    for_each_event(text, |name, data| -> Result<(), ProviderError> {
        if let Ok(value) = strict::parse_str(data) {
            leaked |= value_has_key(&value, key);
        }
        if last.is_some() {
            // The end marker is allowed once after the final event. Any other event after it is malformed.
            if data == DONE && !done {
                done = true;
            } else {
                trailing = true;
            }
            return Ok(());
        }
        if data == DONE {
            return Err(malformed(DONE_EARLY));
        }
        let value =
            strict::parse_str(data).map_err(|flaw| malformed(strict::reply_reason(flaw)))?;
        let Value::Object(object) = value else {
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
        let finished = match kind {
            "error" => return Err(malformed(STREAM_ERROR)),
            "response.completed" => Final::Completed,
            "response.incomplete" => Final::Incomplete,
            "response.failed" => Final::Failed,
            // Every other event type is parsed, and then ignored.
            _ => return Ok(()),
        };
        let response = object
            .get("response")
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| malformed(EVENT_SHAPE))?;
        last = Some((finished, response));
        Ok(())
    })?;
    let Some((kind, response)) = last else {
        return Err(malformed(if leaked { KEY_REASON } else { CUT_SHORT }));
    };
    Ok(Terminal {
        kind,
        response,
        trailing,
        leaked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_final_event_is_kept_and_other_events_are_ignored() {
        let text = "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{}}\n\n\
            event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"x\"}\n\n\
            event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n\
            data: [DONE]\n\n";
        let terminal = assemble(text.as_bytes(), "").expect("the stream frames");
        assert_eq!(terminal.kind, Final::Completed);
        assert_eq!(terminal.response["status"], "completed");
        assert!(!terminal.trailing);
    }

    #[test]
    fn an_event_after_the_final_one_marks_the_stream_trailing() {
        let text = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{}}\n\n\
            event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\"}\n\n";
        assert!(assemble(text.as_bytes(), "").expect("frames").trailing);
    }

    #[test]
    fn a_stream_without_a_final_event_is_cut_short() {
        let text = "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\"}\n\n";
        let error = assemble(text.as_bytes(), "").err().expect("refused");
        assert_eq!(error.phrase(), CUT_SHORT);
    }

    #[test]
    fn an_end_marker_before_the_final_event_is_malformed() {
        let text = "data: [DONE]\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{}}\n\n";
        let error = assemble(text.as_bytes(), "").err().expect("refused");
        assert_eq!(error.phrase(), DONE_EARLY);
    }
}
