//! Credentials: key shape, redacted formatting, the Keychain item names, environment variables and fallback order. The
//! Keychain command itself is tested in the crate's unit tests, through a stand-in program. No test reaches the real
//! Keychain or reads a real key.

mod support;

use hypertrial_model::{
    ApiKey, CredentialError, KEYCHAIN_ACCOUNT, KEYCHAIN_SERVICE, SecretSource, SecretStore,
    SystemStore, load_api_key, load_api_key_from_any,
};
use support::FAKE_KEY;

fn keychain() -> SecretSource {
    SecretSource::anthropic_keychain()
}

#[test]
fn the_keychain_names_match_v1() {
    assert_eq!(KEYCHAIN_SERVICE, "org.hypertrial.anthropic");
    assert_eq!(KEYCHAIN_ACCOUNT, "api-key");
    assert_eq!(
        keychain(),
        SecretSource::Keychain {
            service: "org.hypertrial.anthropic".to_owned(),
            account: "api-key".to_owned()
        }
    );
}

#[test]
fn an_environment_variable_that_is_not_set_is_missing() {
    let store = SystemStore::new();
    let source = SecretSource::Environment("HYPERTRIAL_MODEL_TEST_NOT_SET_7F3A".to_owned());
    assert_eq!(store.read(&source), Ok(None));
}

#[test]
fn an_environment_variable_holding_something_that_is_not_a_key_is_refused() {
    let store = SystemStore::new();
    // PATH is set in every environment and is not a key.
    let error =
        load_api_key(&store, &SecretSource::Environment("PATH".to_owned())).expect_err("not a key");
    assert!(matches!(error, CredentialError::Malformed(_)));
    assert!(!error.to_string().contains('/'));
}

#[test]
fn an_environment_name_must_be_an_uppercase_identifier() {
    let store = SystemStore::new();
    for name in ["", "lower", "HAS SPACE", "A-B"] {
        assert!(
            matches!(
                store.read(&SecretSource::Environment(name.to_owned())),
                Err(CredentialError::Store(_))
            ),
            "{name:?} should be refused"
        );
    }
}

#[test]
fn key_shape_is_checked_and_the_value_is_never_shown() {
    assert!(ApiKey::new(FAKE_KEY).is_some());
    assert!(ApiKey::new("sk-ant-short").is_none());
    assert!(ApiKey::new("sk-openai-api03-FAKE-TEST-KEY-0123456789").is_none());
    assert!(ApiKey::new("sk-ant-has space in it 0123456789012345").is_none());
    assert!(ApiKey::new(&format!("sk-ant-{}", "a".repeat(301))).is_none());
    let key = ApiKey::new(FAKE_KEY).expect("shape");
    assert_eq!(format!("{key}"), "<redacted>");
    assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
    assert!(!format!("{key:?} {key}").contains(FAKE_KEY));
}

/// A store that holds values by source, for the fallback order tests.
struct Holding(Vec<(SecretSource, String)>);

impl SecretStore for Holding {
    fn read(
        &self,
        source: &SecretSource,
    ) -> Result<Option<zeroize::Zeroizing<String>>, CredentialError> {
        Ok(self
            .0
            .iter()
            .find(|(held, _)| held == source)
            .map(|(_, value)| zeroize::Zeroizing::new(value.clone())))
    }
}

#[test]
fn a_later_source_is_a_fallback_when_the_first_is_missing() {
    let store = Holding(vec![(
        SecretSource::Environment("CI_KEY".to_owned()),
        FAKE_KEY.to_owned(),
    )]);
    let key = load_api_key_from_any(
        &store,
        &[keychain(), SecretSource::Environment("CI_KEY".to_owned())],
    )
    .expect("the environment variable is the fallback");
    assert_eq!(format!("{key}"), "<redacted>");
    assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
}

#[test]
fn an_earlier_source_holding_a_non_key_is_an_error_not_a_reason_to_fall_back() {
    let store = Holding(vec![
        (keychain(), "not-a-key".to_owned()),
        (
            SecretSource::Environment("CI_KEY".to_owned()),
            FAKE_KEY.to_owned(),
        ),
    ]);
    let error = load_api_key_from_any(
        &store,
        &[keychain(), SecretSource::Environment("CI_KEY".to_owned())],
    )
    .expect_err("the keychain value is malformed");
    assert_eq!(error, CredentialError::Malformed(keychain()));
}

#[test]
fn when_no_source_holds_a_key_the_error_names_the_first_source() {
    let store = Holding(vec![]);
    let error = load_api_key_from_any(
        &store,
        &[keychain(), SecretSource::Environment("CI_KEY".to_owned())],
    )
    .expect_err("nothing is set");
    assert_eq!(error, CredentialError::Missing(keychain()));
    assert!(load_api_key_from_any(&store, &[]).is_err());
}
