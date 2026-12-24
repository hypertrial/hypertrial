//! The framing of a server-sent event stream, by the public format: lines, fields, and events that a blank line ends. Each
//! provider parses the data of an event and judges its order. A pending event that the body ends inside is not received.

use crate::provider::ProviderError;

pub(crate) const NOT_EVENT_STREAM: &str = "the reply is not an event stream";
pub(crate) const NOT_UTF8: &str = "the reply is not valid UTF-8";
pub(crate) const CUT_SHORT: &str = "the reply was cut short";

/// Whether a 200 reply's content type names an event stream. Parameters after the media type, such as a charset, are
/// ignored.
pub(crate) fn is_event_stream(content_type: Option<&str>) -> bool {
    content_type
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"))
}

/// A malformed reply with no usage, for a stream that cannot be read as events.
pub(crate) fn malformed(reason: &'static str) -> ProviderError {
    ProviderError::Malformed {
        reason,
        usage: None,
        model: None,
    }
}

/// Whether an assembly error only says that the stream had not stopped. A failed read keeps its own error for such a
/// stream, and reports any other reason the bytes hold.
pub(crate) fn merely_unstopped(error: &ProviderError) -> bool {
    matches!(error, ProviderError::Malformed { reason, .. } if *reason == CUT_SHORT)
}

/// The bytes of `raw` without a last character that the read did not finish. A read that failed can stop inside a
/// character, which says nothing about the stream.
pub(crate) fn read_prefix(raw: &[u8]) -> &[u8] {
    match std::str::from_utf8(raw) {
        Err(error) if error.error_len().is_none() => &raw[..error.valid_up_to()],
        _ => raw,
    }
}

/// Calls `each` with the name and the data of every event of `text`, in order. The name is the `event` field, when the
/// event had one. Data lines are joined with a newline. Comments, `id`, `retry` and unknown fields are skipped. An error
/// from `each` stops the walk and is returned.
pub(crate) fn for_each_event<E>(
    text: &str,
    mut each: impl FnMut(Option<&str>, &str) -> Result<(), E>,
) -> Result<(), E> {
    let mut event = Event::default();
    for line in lines(text) {
        if line.is_empty() {
            if let Some((name, data)) = event.dispatch() {
                each(name.as_deref(), &data)?;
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
    Ok(())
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
