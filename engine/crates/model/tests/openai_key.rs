//! The OpenAI key: its shape, its Keychain item, the refusal of a value that the macOS prompt cut short, the refusal of
//! each provider's key by the other provider, and the redaction of both keys in formatted output. The store is a fake.
//! Every key here is fake.

use hypertrial_model::fake::FakeStore;
use hypertrial_model::{
    ApiKey, CredentialError, OPENAI_KEYCHAIN_ACCOUNT, OPENAI_KEYCHAIN_SERVICE, OpenAiKey,
    SecretSource, load_api_key, load_openai_key,
};

const FAKE_OPENAI: &str = "sk-FAKE-OPENAI-TEST-KEY-0123456789";
const FAKE_ANTHROPIC: &str = "sk-ant-api03-FAKE-TEST-KEY-0123456789";

fn openai_keychain() -> SecretSource {
    SecretSource::openai_keychain()
}

/// A fake OpenAI-shaped value of exactly `length` characters.
fn openai_of_length(length: usize) -> String {
    let mut value = String::from("sk-");
    while value.len() < length {
        value.push('A');
    }
    value
}

#[test]
fn the_openai_keychain_item_is_hypertrial_openai_and_openai() {
    assert_eq!(OPENAI_KEYCHAIN_SERVICE, "hypertrial-openai");
    assert_eq!(OPENAI_KEYCHAIN_ACCOUNT, "openai");
    assert_eq!(
        openai_keychain(),
        SecretSource::Keychain {
            service: "hypertrial-openai".to_owned(),
            account: "openai".to_owned()
        }
    );
}

#[test]
fn an_openai_key_has_the_openai_shape_and_no_anthropic_one() {
    assert!(OpenAiKey::new(FAKE_OPENAI).is_some());
    assert!(
        OpenAiKey::new(FAKE_ANTHROPIC).is_none(),
        "an Anthropic key is refused"
    );
    assert!(OpenAiKey::new("sk-short").is_none(), "too short");
    assert!(OpenAiKey::new(&openai_of_length(301)).is_none(), "too long");
    assert!(
        OpenAiKey::new(&openai_of_length(20)).is_some(),
        "20 characters in all"
    );
    assert!(
        OpenAiKey::new("sk-FAKE OPENAI TEST KEY 0123456789").is_none(),
        "a space"
    );
    assert!(
        OpenAiKey::new("pk-FAKE-OPENAI-TEST-KEY-0123456789").is_none(),
        "another prefix"
    );
}

#[test]
fn an_anthropic_key_is_refused_for_the_openai_provider_and_an_openai_key_for_claude() {
    assert!(ApiKey::new(FAKE_OPENAI).is_none());
    let store = FakeStore::holding(FAKE_OPENAI);
    let claude = load_api_key(&store, &SecretSource::anthropic_keychain());
    assert!(
        matches!(claude, Err(CredentialError::Malformed(_))),
        "{claude:?}"
    );
    let store = FakeStore::holding(FAKE_ANTHROPIC);
    let openai = load_openai_key(&store, &openai_keychain());
    assert!(
        matches!(openai, Err(CredentialError::OpenAiMalformed(_))),
        "{openai:?}"
    );
}

#[test]
fn a_value_of_exactly_128_characters_is_refused_as_cut_short() {
    let store = FakeStore::holding(&openai_of_length(128));
    let error = load_openai_key(&store, &openai_keychain()).expect_err("refused");
    assert!(
        matches!(error, CredentialError::OpenAiCutShort(_)),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains("128 characters"), "{message}");
    assert!(!message.contains("sk-AAAA"), "the value is not shown");
    // A value of 127 or 129 characters is not the prompt's length, so it is judged by its shape.
    let store = FakeStore::holding(&openai_of_length(127));
    assert!(load_openai_key(&store, &openai_keychain()).is_ok());
    let store = FakeStore::holding(&openai_of_length(129));
    assert!(load_openai_key(&store, &openai_keychain()).is_ok());
}

#[test]
fn a_missing_or_unreadable_openai_key_is_reported_without_a_value() {
    let store = FakeStore::empty();
    assert!(matches!(
        load_openai_key(&store, &openai_keychain()),
        Err(CredentialError::Missing(_))
    ));
    let store = FakeStore::unreadable("the test store refused");
    assert!(matches!(
        load_openai_key(&store, &openai_keychain()),
        Err(CredentialError::Store(_))
    ));
}

#[test]
fn a_loaded_openai_key_is_redacted_in_every_format() {
    let store = FakeStore::holding(FAKE_OPENAI);
    let key = load_openai_key(&store, &openai_keychain()).expect("loads");
    assert_eq!(format!("{key:?}"), "OpenAiKey(<redacted>)");
    assert_eq!(format!("{key}"), "<redacted>");
    let error = load_openai_key(&FakeStore::holding("sk-ant-api03-x"), &openai_keychain())
        .expect_err("refused");
    assert!(!error.to_string().contains("api03"), "{error}");
}
