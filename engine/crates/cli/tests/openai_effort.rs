//! The reasoning effort the OpenAI provider sends is the effort a run records. A run line's `effort` is
//! `ModelProvider::effort`, and a resume that names another is refused (O102), so the two must agree. The check reads the
//! bytes the provider encodes, which is the same call the gateway makes before it sends.

use hypertrial_contracts::{RecordId, Text};
use hypertrial_model::{Message, OpenAiKey, OpenAiProvider, Part, Provider, Request, Role};
use hypertrial_orchestration::ports::ModelProvider;
use serde_json::Value;

#[test]
fn the_effort_the_openai_provider_sends_is_the_effort_a_run_records() {
    let provider = OpenAiProvider::new(
        OpenAiKey::new("sk-FAKE-OPENAI-EFFORT-0123456789").expect("the fake key has the shape"),
    );
    let request = Request {
        call_id: RecordId::new("effort-check").expect("id"),
        model: Text::new("gpt-6.1-terra").expect("model"),
        prompt_version: Text::new("effort-check/1").expect("prompt version"),
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("Answer.".to_owned())],
        }],
        schema: None,
        max_output_tokens: 8192,
        recorded_at: "2026-12-24T10:00:00Z".to_owned(),
    };
    let bytes = provider.encode(&request).expect("the request encodes");
    let body: Value = serde_json::from_slice(&bytes).expect("the body is JSON");
    let sent = body["reasoning"]["effort"]
        .as_str()
        .expect("the body states an effort");
    assert_eq!(Some(sent), ModelProvider::OpenAi.effort());
}
