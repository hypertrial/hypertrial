//! Every reply schema of the engine passes the OpenAI provider's strict-schema check, so none of them is refused before a
//! send. The check runs through `encode`, which is the same call the gateway makes before it reserves anything.

use hypertrial_contracts::{RecordId, Text};
use hypertrial_model::{Message, OpenAiKey, OpenAiProvider, Part, Provider, Request, Role};
use hypertrial_orchestration::prompt::{
    check_review, checks, checks_change, claims_inferred, claims_stated, edges, fidelity,
    missing_claim, obligations, sources_disagree,
};
use serde_json::Value;

fn request_with(schema: Value) -> Request {
    Request {
        call_id: RecordId::new("schema-check").expect("id"),
        model: Text::new("gpt-6.1-terra").expect("model"),
        prompt_version: Text::new("schema-check/1").expect("prompt version"),
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("Answer in the schema.".to_owned())],
        }],
        schema: Some(schema),
        max_output_tokens: 8192,
        recorded_at: "2026-12-24T10:00:00Z".to_owned(),
    }
}

#[test]
fn every_engine_reply_schema_is_accepted_by_the_strict_check() {
    let provider = OpenAiProvider::new(
        OpenAiKey::new("sk-FAKE-OPENAI-TEST-KEY-0123456789").expect("the fake key has the shape"),
    );
    let schemas = [
        ("check_review", check_review::schema()),
        ("checks", checks::schema()),
        ("checks_change", checks_change::schema()),
        ("claims_inferred", claims_inferred::schema()),
        ("claims_stated", claims_stated::schema()),
        ("edges", edges::schema()),
        ("fidelity", fidelity::schema()),
        ("missing_claim", missing_claim::schema()),
        ("obligations", obligations::schema()),
        ("sources_disagree", sources_disagree::schema()),
    ];
    for (name, schema) in schemas {
        let request = request_with(schema);
        request
            .validate()
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        provider
            .encode(&request)
            .unwrap_or_else(|error| panic!("{name} is refused by the strict check: {error}"));
    }
}
