//! Prices and the integer cost of a call.
//!
//! A price table is data. The crate ships one in `data/prices.json`, and a caller may load another with
//! [`PriceTable::from_json`]. Rates are integers in micro-dollars per million tokens: `100000` is $0.10 per million
//! tokens. A call's cost is the exact sum of its token counts times their rates, rounded up to a whole micro-dollar.

use crate::response::Usage;
use hypertrial_contracts::Cost;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt;

const BUILTIN: &str = include_str!("../data/prices.json");
const UNIT: &str = "micro_usd_per_million_tokens";
const PER_MILLION: u128 = 1_000_000;
/// The providers a model may belong to. A model names one of them in the table.
const PROVIDERS: [&str; 2] = ["anthropic", "openai"];

/// Why a price table is unusable, or why a model has no price.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PriceError {
    /// The reply reports cache tokens, and the table does not yet confirm the cache prices for this model.
    CacheUnconfirmed,
    /// The model id has no entry in the table. An unknown model is an error, never a zero cost.
    UnknownModel(String),
    /// The table text is not a valid price table. The reason is a fixed phrase.
    Malformed(&'static str),
    /// A cost does not fit in the integer type.
    Overflow,
}

impl fmt::Display for PriceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownModel(model) => write!(f, "no price is known for model {model}"),
            Self::Malformed(reason) => write!(f, "the price table is invalid: {reason}"),
            Self::CacheUnconfirmed => {
                f.write_str("the cache prices for this model are not confirmed")
            }
            Self::Overflow => f.write_str("a cost is too large to represent"),
        }
    }
}

impl std::error::Error for PriceError {}

/// Rates for one tier, in micro-dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rates {
    input: u64,
    output: u64,
    cache_write: u64,
    cache_read: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct LongPrompt {
    above_tokens: u64,
    rates: Rates,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPrice {
    /// The provider the model belongs to, such as `anthropic`.
    provider: String,
    /// Where this model's prices came from, and the date they took effect. Absent, the table's own are used.
    source: Option<String>,
    effective_date: Option<String>,
    standard: Rates,
    long_prompt: Option<LongPrompt>,
    /// Whether the cache write and read rates are confirmed against the provider's price list. Until they are, a
    /// reply that reports cache tokens is charged the worst case.
    #[serde(default)]
    cache_confirmed: bool,
    /// Whether an answer with an HTTP status and no usage (400, 401, 403, 404, 413, 422, 429, 503 or 529) is confirmed
    /// to cost nothing. Until it is, such a status is charged the worst case.
    #[serde(default)]
    zero_status_confirmed: bool,
    /// Model ids the provider may echo in a reply for this model, besides the id requested. An alias may come back as a
    /// dated id. Each entry is configuration that the live call must confirm. Empty means the echo must match exactly.
    #[serde(default)]
    accepted_model_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    unit: String,
    effective_date: String,
    source: String,
    models: BTreeMap<String, RawPrice>,
}

/// The price of one model: a standard tier, and optionally a higher tier for prompts above a token count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Price {
    provider: String,
    source: String,
    effective_date: String,
    standard: Rates,
    long_prompt: Option<LongPrompt>,
    cache_confirmed: bool,
    zero_status_confirmed: bool,
    accepted_model_ids: Vec<String>,
}

impl Price {
    /// The provider the model belongs to, such as `anthropic` or `openai`.
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// Where the model's prices came from, and the date they took effect. A model with none of its own gives the
    /// table's.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The date the model's prices took effect.
    pub fn effective_date(&self) -> &str {
        &self.effective_date
    }

    /// Whether a reply may name `echo` when the request named this model. An exact match is always accepted; any other
    /// id must be listed in the table.
    pub fn accepts_echo(&self, requested: &str, echo: &str) -> bool {
        echo == requested
            || self
                .accepted_model_ids
                .iter()
                .any(|accepted| accepted == echo)
    }

    /// Whether the price table confirms that an answer with a status and no usage costs nothing.
    pub fn zero_status_confirmed(&self) -> bool {
        self.zero_status_confirmed
    }

    /// The rates that apply to a call with this usage. A prompt above the long-prompt threshold uses the long tier.
    fn tier(&self, usage: &Usage) -> &Rates {
        match &self.long_prompt {
            Some(long) if prompt_tokens(usage) > u128::from(long.above_tokens) => &long.rates,
            _ => &self.standard,
        }
    }

    /// The cost of a call that reported `usage`, rounded up to a whole micro-dollar.
    pub fn cost(&self, usage: &Usage) -> Result<Cost, PriceError> {
        if (usage.cache_write_tokens > 0 || usage.cache_read_tokens > 0) && !self.cache_confirmed {
            return Err(PriceError::CacheUnconfirmed);
        }
        charge(self.tier(usage), usage)
    }

    /// The most a call can cost when its prompt is at most `input_tokens` and its output at most `max_output_tokens`.
    ///
    /// Cost is linear in each token count, so the worst case is at one of the corners: all the prompt as uncached
    /// input, as cache writes, or as cache reads, with all the output. The tier depends on the actual prompt length, so
    /// the standard tier is always tried, and the long tier only when the prompt bound can exceed its threshold.
    pub fn worst_case(
        &self,
        input_tokens: u64,
        max_output_tokens: u64,
    ) -> Result<Cost, PriceError> {
        let long = self
            .long_prompt
            .as_ref()
            .filter(|long| input_tokens > long.above_tokens)
            .map(|long| &long.rates);
        let tiers = std::iter::once(&self.standard).chain(long);
        let mut worst: u128 = 0;
        for rates in tiers {
            for usage in [
                Usage {
                    input_tokens,
                    output_tokens: max_output_tokens,
                    ..Usage::default()
                },
                Usage {
                    cache_write_tokens: input_tokens,
                    output_tokens: max_output_tokens,
                    ..Usage::default()
                },
                Usage {
                    cache_read_tokens: input_tokens,
                    output_tokens: max_output_tokens,
                    ..Usage::default()
                },
            ] {
                worst = worst.max(numerator(rates, &usage)?);
            }
        }
        to_cost(worst)
    }
}

/// Every token of the prompt, as a wide integer so the sum cannot overflow.
fn prompt_tokens(usage: &Usage) -> u128 {
    u128::from(usage.input_tokens)
        + u128::from(usage.cache_write_tokens)
        + u128::from(usage.cache_read_tokens)
}

/// The exact cost in micro-dollars times one million, before rounding.
/// The rate-weighted token sum, in micro-dollars times a million. Every step is checked, so no input can wrap.
fn numerator(rates: &Rates, usage: &Usage) -> Result<u128, PriceError> {
    [
        (usage.input_tokens, rates.input),
        (usage.output_tokens, rates.output),
        (usage.cache_write_tokens, rates.cache_write),
        (usage.cache_read_tokens, rates.cache_read),
    ]
    .into_iter()
    .try_fold(0u128, |sum, (tokens, rate)| {
        // Two u64 values multiply within u128, so only the running sum can overflow.
        sum.checked_add(u128::from(tokens) * u128::from(rate))
            .ok_or(PriceError::Overflow)
    })
}

fn charge(rates: &Rates, usage: &Usage) -> Result<Cost, PriceError> {
    to_cost(numerator(rates, usage)?)
}

/// Rounds a numerator up to whole micro-dollars.
fn to_cost(numerator: u128) -> Result<Cost, PriceError> {
    let micro = u64::try_from(numerator.div_ceil(PER_MILLION)).map_err(|_| PriceError::Overflow)?;
    Ok(Cost::from_micro_dollars(micro))
}

/// A price table: the rates of each model, and where they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceTable {
    effective_date: String,
    source: String,
    models: BTreeMap<String, Price>,
}

impl PriceTable {
    /// The table shipped with the crate, in `data/prices.json`.
    pub fn builtin() -> Result<Self, PriceError> {
        Self::from_json(BUILTIN)
    }

    /// Reads a price table from JSON text. Unknown fields, a key repeated at any depth, an unknown unit, an empty table,
    /// an empty model id or a zero long-prompt threshold are refused.
    pub fn from_json(text: &str) -> Result<Self, PriceError> {
        let value = crate::strict::parse_str(text).map_err(|flaw| {
            PriceError::Malformed(match flaw {
                crate::strict::Flaw::Syntax => "it is not the expected JSON",
                crate::strict::Flaw::DuplicateKey => "it repeats an object key",
                crate::strict::Flaw::TooDeep => "it nests too deeply",
            })
        })?;
        let raw: RawTable = serde_json::from_value(value)
            .map_err(|_| PriceError::Malformed("it is not the expected JSON"))?;
        if raw.unit != UNIT {
            return Err(PriceError::Malformed(
                "the unit is not micro-dollars per million tokens",
            ));
        }
        if raw.models.is_empty() {
            return Err(PriceError::Malformed("it names no model"));
        }
        let mut models = BTreeMap::new();
        for (model, price) in raw.models {
            if model.is_empty() {
                return Err(PriceError::Malformed("a model id is empty"));
            }
            if !PROVIDERS.contains(&price.provider.as_str()) {
                return Err(PriceError::Malformed("a model names an unknown provider"));
            }
            if price.long_prompt.is_some_and(|long| long.above_tokens == 0) {
                return Err(PriceError::Malformed("a long-prompt threshold is zero"));
            }
            let rates_all =
                std::iter::once(price.standard).chain(price.long_prompt.map(|long| long.rates));
            if rates_all.into_iter().any(|rates| {
                [
                    rates.input,
                    rates.output,
                    rates.cache_write,
                    rates.cache_read,
                ]
                .contains(&0)
            }) {
                return Err(PriceError::Malformed("a rate is zero"));
            }
            models.insert(
                model,
                Price {
                    provider: price.provider,
                    source: price.source.unwrap_or_else(|| raw.source.clone()),
                    effective_date: price
                        .effective_date
                        .unwrap_or_else(|| raw.effective_date.clone()),
                    standard: price.standard,
                    long_prompt: price.long_prompt,
                    cache_confirmed: price.cache_confirmed,
                    zero_status_confirmed: price.zero_status_confirmed,
                    accepted_model_ids: price.accepted_model_ids,
                },
            );
        }
        Ok(Self {
            effective_date: raw.effective_date,
            source: raw.source,
            models,
        })
    }

    /// The date the prices took effect, as recorded in the table.
    pub fn effective_date(&self) -> &str {
        &self.effective_date
    }

    /// Where the prices came from, as recorded in the table.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The price of `model`. An unknown model is an error.
    pub fn price(&self, model: &str) -> Result<&Price, PriceError> {
        self.models
            .get(model)
            .ok_or_else(|| PriceError::UnknownModel(model.to_owned()))
    }

    /// The provider `model` belongs to, or `None` when the table has no price for it.
    pub fn provider(&self, model: &str) -> Option<&str> {
        self.models.get(model).map(Price::provider)
    }

    /// The model ids the table prices, in sorted order.
    pub fn model_ids(&self) -> impl Iterator<Item = &str> {
        self.models.keys().map(String::as_str)
    }
}
