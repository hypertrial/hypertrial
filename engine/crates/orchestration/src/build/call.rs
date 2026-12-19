//! Model calls. A call is answered from the journal when the same request completed before. Otherwise the port is called,
//! and its reply is validated item by item. A reply with refused items gets one repair retry, which names the refusals.

use super::journal::{CallInfo, Reply};
use super::state::{Rejected, StageOut};
use super::{Halt, Run, Step};
use crate::ports::{ModelCallError, ModelRequest, Part};
use crate::prompt::Prompt;
use hypertrial_contracts::Digest;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// An item the stage keeps. Two items with the same key are one, so a repair that repeats an item adds nothing.
pub(crate) trait Keyed {
    /// The key that identifies the item within its stage.
    fn key(&self) -> String;
}

/// The items of a reply, each with a label such as `claims[2]` and whether it is accepted. An `Err` for the whole reply
/// means its shape is wrong, and no item of it is read.
pub(crate) type Checked<T> = Result<Vec<(String, Result<T, String>)>, String>;

/// A validator of a reply: the items it checks, with the call that answered.
pub(crate) type Validate<'v, T> = dyn Fn(&Value, &CallInfo) -> Checked<T> + 'v;

impl Run<'_> {
    /// Makes one call, or replays it. `None` means the attempt was refused or failed; its cost is charged and recorded.
    pub(crate) fn ask(
        &mut self,
        stage: &'static str,
        request: &ModelRequest,
    ) -> Step<Option<Reply>> {
        let key = request_key(request)?;
        if let Some(reply) = self.log.reply(&key) {
            self.replayed += 1;
            return Ok(Some(reply));
        }
        match self.models.call(request) {
            Ok(reply) => {
                let info = CallInfo {
                    call: reply.call,
                    model: reply.model,
                    cost: reply.cost,
                    prompt_version: request.prompt_version.clone(),
                };
                self.log.record_ok(&key, &reply.value, &info)?;
                Ok(Some(Reply {
                    value: reply.value,
                    info,
                }))
            }
            Err(ModelCallError::BudgetStop { spent }) => Err(Halt::Stop { stage, spent }),
            Err(ModelCallError::Refused { charged }) => {
                self.log.record_attempt(&key, "refused", charged)?;
                Ok(None)
            }
            Err(ModelCallError::Failed { charged }) => {
                self.log.record_attempt(&key, "failed", charged)?;
                Ok(None)
            }
        }
    }

    /// Runs a prompt through the model and returns the accepted items. Refused items are listed in `out`. When some were
    /// refused, the prompt is sent once more with the refusal reasons, and the items of both replies are kept.
    pub(crate) fn gather<T: Keyed>(
        &mut self,
        stage: &'static str,
        prompt: &Prompt,
        out: &mut StageOut,
        validate: &Validate<'_, T>,
    ) -> Step<Vec<T>> {
        let mut items: Vec<T> = Vec::new();
        let mut keys: BTreeSet<String> = BTreeSet::new();
        let mut request = prompt.request()?;
        for attempt in 0..2 {
            let Some(reply) = self.ask(stage, &request)? else {
                break;
            };
            let checked = match validate(&reply.value, &reply.info) {
                Ok(checked) => checked,
                Err(shape) => vec![("reply".to_owned(), Err(shape))],
            };
            let mut refusals = Vec::new();
            for (item, result) in checked {
                match result {
                    Ok(value) => {
                        if keys.insert(value.key()) {
                            items.push(value);
                        }
                    }
                    Err(reason) => {
                        refusals.push(format!("{item}: {reason}"));
                        out.rejected.push(Rejected {
                            stage: stage.to_owned(),
                            item,
                            reason,
                        });
                    }
                }
            }
            if refusals.is_empty() || attempt == 1 {
                break;
            }
            request = prompt.repair_request(&refusals)?;
        }
        Ok(items)
    }
}

/// The key of a request: its stage, prompt version, the digests of what it sends, and its schema. The same request
/// always has the same key, so a completed call is found again on resume.
fn request_key(request: &ModelRequest) -> Step<String> {
    let parts: Vec<Value> = request.parts.iter().map(part_key).collect();
    let value = json!({
        "stage": request.stage.as_str(),
        "prompt_version": request.prompt_version.as_str(),
        "parts": parts,
        "schema": request.schema,
        "max_output_tokens": request.max_output_tokens,
    });
    let bytes = serde_json_canonicalizer::to_vec(&value)
        .map_err(|error| super::BuildError::Record(error.to_string()))?;
    Ok(Digest::of_bytes(&bytes).to_string())
}

fn part_key(part: &Part) -> Value {
    match part {
        Part::Instruction(text) => json!({"instruction": text}),
        Part::Included { path, lines, bytes } => json!({
            "path": path.as_str(),
            "lines": match lines {
                Some(range) => json!([range.start(), range.end()]),
                None => Value::Null,
            },
            "sha256": Digest::of_bytes(bytes).to_string(),
        }),
        Part::Record { id, json } => json!({"record": id.as_str(), "json": json}),
    }
}
