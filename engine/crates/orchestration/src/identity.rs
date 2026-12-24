//! The model a run began with, and the check that a resume names it again (O102).
//!
//! A run's `run` line records the provider, model and effort of its calls, from the invocation that started it. A run
//! line from before that field counts as Anthropic. Its model is the one its journal's last reply names, the last
//! transfer with the outcome `replied`. A run with no such transfer has no model on record, so any Claude model may
//! resume it, and the caller checks that the model is a Claude model through the price table.
//!
//! The check reads the store and writes nothing. A run with a `complete` entry is returned as stored whatever the flags
//! say (O96), so it is not checked.

use crate::Error;
use crate::ports::{ModelIdentity, ModelProvider};
use crate::store::{JournalEntry, RunDir, Store, TransferOutcome};
use hypertrial_contracts::{RecordId, Text};
use serde_json::{Map, Value};
use std::fmt;

/// What a run began with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Recorded {
    /// The `run` line names the identity.
    Line(ModelIdentity),
    /// A run line from before the field existed: Anthropic, with the model of its last accepted reply, or none when it has
    /// no such reply.
    Legacy(Option<Text>),
}

impl Recorded {
    /// The provider the run began with.
    pub(crate) fn provider(&self) -> ModelProvider {
        match self {
            Self::Line(identity) => identity.provider,
            Self::Legacy(_) => ModelProvider::Anthropic,
        }
    }

    /// Whether a resume that asks for `requested` names the run's identity.
    fn admits(&self, requested: &ModelIdentity) -> bool {
        match self {
            Self::Line(identity) => identity == requested,
            Self::Legacy(Some(model)) => {
                requested.provider == ModelProvider::Anthropic && &requested.model == model
            }
            Self::Legacy(None) => requested.provider == ModelProvider::Anthropic,
        }
    }
}

impl fmt::Display for Recorded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Line(identity) => write!(f, "{identity}"),
            Self::Legacy(Some(model)) => write!(
                f,
                "provider anthropic, model {}, effort none, from before the provider was recorded",
                model.as_str()
            ),
            Self::Legacy(None) => write!(
                f,
                "provider anthropic, from before the provider was recorded"
            ),
        }
    }
}

/// The `model` field of a run line, when it has one. A field of another shape is refused with the reason.
pub(crate) fn model_field(run: &Map<String, Value>) -> Result<Option<ModelIdentity>, String> {
    let Some(field) = run.get("model") else {
        return Ok(None);
    };
    let shape = || "the run's model is not a provider, model and effort".to_owned();
    let object = field.as_object().ok_or_else(shape)?;
    if object.len() != 3 {
        return Err(shape());
    }
    let provider = object
        .get("provider")
        .and_then(Value::as_str)
        .and_then(ModelProvider::parse)
        .ok_or_else(shape)?;
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .map(Text::new)
        .ok_or_else(shape)?
        .map_err(|_| shape())?;
    // The effort is null or text, and any text is read: a resume is refused for another effort, not the store (O102).
    let effort = match object.get("effort") {
        Some(Value::Null) => None,
        Some(Value::String(text)) => Some(Text::new(text).map_err(|_| shape())?),
        _ => return Err(shape()),
    };
    Ok(Some(ModelIdentity::recorded(provider, model, effort)))
}

/// What a run began with, and whether it has its `complete` entry. `None` when the run has no `run` line.
fn read(dir: &RunDir<'_>) -> Result<Option<(Recorded, bool)>, Error> {
    let entries = dir.complete_index_entries()?;
    let complete = entries
        .iter()
        .any(|entry| entry.get("kind").and_then(Value::as_str) == Some("complete"));
    let Some(run) = entries
        .iter()
        .find(|entry| entry.get("kind").and_then(Value::as_str) == Some("run"))
    else {
        return Ok(None);
    };
    let recorded = match model_field(run) {
        Ok(Some(identity)) => Recorded::Line(identity),
        Ok(None) => {
            let mut model = None;
            for entry in dir.journal_entries_tolerant()? {
                if let JournalEntry::Transfer {
                    model: called,
                    outcome: TransferOutcome::Replied,
                    ..
                } = entry
                {
                    model = Some(called);
                }
            }
            Recorded::Legacy(model)
        }
        Err(reason) => {
            return Err(Error::Corrupt {
                path: dir.index_path(),
                reason,
            });
        }
    };
    Ok(Some((recorded, complete)))
}

/// The provider a run began with. A run from before the field, or one with no run line, counts as Anthropic.
pub fn recorded_provider(store: &Store, run: &RecordId) -> Result<ModelProvider, Error> {
    let dir = store.run_dir(run)?;
    Ok(
        read(&dir)?.map_or(ModelProvider::Anthropic, |(recorded, _)| {
            recorded.provider()
        }),
    )
}

/// Why a resume cannot name the identity it asks for.
#[derive(Debug)]
pub enum ResumeModelError {
    /// The run began with another provider, model or effort. The message names both, and nothing was written or sent.
    Changed(String),
    /// The store could not be read.
    Store(Error),
}

impl fmt::Display for ResumeModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed(reason) => f.write_str(reason),
            Self::Store(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ResumeModelError {}

/// Checks that a resume of `run` names the identity the run began with. A run with no `run` line, or with a `complete`
/// entry, is not checked here. Reads the store only.
pub fn check_resume(
    store: &Store,
    run: &RecordId,
    requested: &ModelIdentity,
) -> Result<(), ResumeModelError> {
    let dir = store.run_dir(run).map_err(ResumeModelError::Store)?;
    let Some((recorded, complete)) = read(&dir).map_err(ResumeModelError::Store)? else {
        return Ok(());
    };
    if complete || recorded.admits(requested) {
        return Ok(());
    }
    Err(ResumeModelError::Changed(format!(
        "run {run} began with {recorded}; this resume names {requested}, and a resume must name the same provider, model and effort; nothing was written or sent"
    )))
}

/// The check of a resume inside the build and the step: the same rule as [`check_resume`], for a run whose directory
/// is already open. The reason is the text of the refusal.
pub(crate) fn refuse_resume(dir: &RunDir<'_>, requested: &ModelIdentity) -> Result<(), String> {
    let Some((recorded, complete)) = read(dir).map_err(|error| error.to_string())? else {
        return Ok(());
    };
    if complete || recorded.admits(requested) {
        return Ok(());
    }
    Err(format!(
        "run {} began with {recorded}; this resume names {requested}, and a resume must name the same provider, model and effort; nothing was written or sent",
        dir.id()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => panic!("an object"),
        }
    }

    #[test]
    fn a_model_field_of_the_right_shape_is_read_and_any_other_is_refused() {
        let claude = object(
            json!({"model": {"provider": "anthropic", "model": "claude-haiku-5-5", "effort": null}}),
        );
        let identity = model_field(&claude).expect("shape").expect("a field");
        assert_eq!(identity.provider, ModelProvider::Anthropic);
        assert_eq!(identity.model.as_str(), "claude-haiku-5-5");

        let openai = object(
            json!({"model": {"provider": "openai", "model": "gpt-6.1-terra", "effort": "xhigh"}}),
        );
        assert_eq!(
            model_field(&openai)
                .expect("shape")
                .expect("a field")
                .provider,
            ModelProvider::OpenAi
        );

        assert_eq!(model_field(&object(json!({}))).expect("no field"), None);
        for bad in [
            json!({"model": "claude-haiku-5-5"}),
            json!({"model": {"provider": "gemini", "model": "x", "effort": null}}),
            json!({"model": {"provider": "anthropic", "model": "x"}}),
            json!({"model": {"provider": "anthropic", "model": "x", "effort": null, "extra": 1}}),
            json!({"model": {"provider": "openai", "model": "", "effort": "xhigh"}}),
            // An effort that is neither null nor text is a shape fault, as a missing one is.
            json!({"model": {"provider": "openai", "model": "x", "effort": 3}}),
            json!({"model": {"provider": "openai", "model": "x", "effort": ["xhigh"]}}),
            json!({"model": {"provider": "openai", "model": "x", "effort": ""}}),
        ] {
            assert!(model_field(&object(bad.clone())).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_effort_other_than_the_providers_is_read_and_a_resume_is_refused_for_it() {
        // The store reads any text effort, so verify and the readers accept a run that recorded one. Only a resume compares
        // it, and it refuses a difference as a usage error.
        let medium = object(
            json!({"model": {"provider": "openai", "model": "gpt-6.1-terra", "effort": "medium"}}),
        );
        let recorded = model_field(&medium)
            .expect("any text effort is a shape the store reads")
            .expect("a field");
        assert_eq!(recorded.effort(), Some("medium"));
        let null_effort = object(
            json!({"model": {"provider": "anthropic", "model": "claude-haiku-5-5", "effort": null}}),
        );
        assert_eq!(
            model_field(&null_effort)
                .expect("shape")
                .expect("a field")
                .effort(),
            None
        );
        let recorded = Recorded::Line(recorded);
        let default = ModelIdentity::new(
            ModelProvider::OpenAi,
            Text::new("gpt-6.1-terra").expect("a model"),
        );
        assert_eq!(default.effort(), Some("xhigh"));
        assert!(
            !recorded.admits(&default),
            "a resume with xhigh is refused for a medium run"
        );
        assert!(recorded.admits(&ModelIdentity::recorded(
            ModelProvider::OpenAi,
            Text::new("gpt-6.1-terra").expect("a model"),
            Some(Text::new("medium").expect("text")),
        )));
    }

    #[test]
    fn a_legacy_run_admits_anthropic_with_its_last_model_or_any_claude_model() {
        let requested = |provider, model: &str| {
            ModelIdentity::new(provider, Text::new(model).expect("a model"))
        };
        let last = Recorded::Legacy(Some(Text::new("claude-sonnet-5-5").expect("a model")));
        assert!(last.admits(&requested(ModelProvider::Anthropic, "claude-sonnet-5-5")));
        assert!(!last.admits(&requested(ModelProvider::Anthropic, "claude-haiku-5-5")));
        assert!(!last.admits(&requested(ModelProvider::OpenAi, "claude-sonnet-5-5")));

        let none = Recorded::Legacy(None);
        assert!(none.admits(&requested(ModelProvider::Anthropic, "claude-opus-5-5")));
        assert!(!none.admits(&requested(ModelProvider::OpenAi, "gpt-6.1-terra")));
    }

    #[test]
    fn a_recorded_identity_admits_only_its_own_provider_model_and_effort() {
        let recorded = Recorded::Line(ModelIdentity::new(
            ModelProvider::OpenAi,
            Text::new("gpt-6.1-terra").expect("a model"),
        ));
        assert!(recorded.admits(&ModelIdentity::new(
            ModelProvider::OpenAi,
            Text::new("gpt-6.1-terra").expect("a model"),
        )));
        assert!(!recorded.admits(&ModelIdentity::new(
            ModelProvider::Anthropic,
            Text::new("gpt-6.1-terra").expect("a model"),
        )));
    }
}
