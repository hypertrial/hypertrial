//! The run manifest: what a run was made with. It is written once per run, as canonical JSON, and its fields are
//! the design's: the engine commit, the harness and image, the models, the price table, the cap and the mode.

use super::manifest::{
    array_field, canonical, cost_of, digest_of, expect_keys, parse_canonical, revision_of,
    str_field, text_of,
};
use hypertrial_contracts::{Cost, Digest, Revision, Text};
use serde_json::{Value, json};

/// The format string every run manifest carries.
pub const RUN_FORMAT: &str = "hypertrial-run/1";

const RUN_KEYS: [&str; 9] = [
    "format",
    "engine_commit",
    "harness_sha256",
    "image_id",
    "models",
    "price_table",
    "price_effective",
    "cap",
    "mode",
];

/// Whether a run may call models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// Models are called.
    Live,
    /// Only recorded replies are used. A miss is an error.
    Replay,
}

impl RunMode {
    fn wire(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Replay => "replay",
        }
    }

    fn from_wire(text: &str) -> Option<Self> {
        match text {
            "live" => Some(Self::Live),
            "replay" => Some(Self::Replay),
            _ => None,
        }
    }
}

/// The facts a run was made with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunManifest {
    /// The engine commit that ran.
    pub engine_commit: Revision,
    /// The SHA-256 of the pinned harness source.
    pub harness_sha256: Digest,
    /// The identifier of the container image.
    pub image_id: String,
    /// The models the run may call, by identifier.
    pub models: Vec<Text>,
    /// The digest of the price table in force.
    pub price_table: Digest,
    /// The date the price table took effect, as `YYYY-MM-DD`.
    pub price_effective: String,
    /// The spend cap of the run.
    pub cap: Cost,
    /// Live or replay.
    pub mode: RunMode,
}

impl RunManifest {
    /// The canonical bytes. Refuses an empty image identifier or a malformed date.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, crate::Error> {
        self.check()
            .map_err(|reason| crate::Error::Encode { reason })?;
        let models: Vec<&str> = self.models.iter().map(Text::as_str).collect();
        let cap = serde_json::to_value(self.cap).map_err(|source| crate::Error::Encode {
            reason: source.to_string(),
        })?;
        let value = json!({
            "format": RUN_FORMAT,
            "engine_commit": self.engine_commit.as_str(),
            "harness_sha256": self.harness_sha256.to_string(),
            "image_id": self.image_id,
            "models": models,
            "price_table": self.price_table.to_string(),
            "price_effective": self.price_effective,
            "cap": cap,
            "mode": self.mode.wire(),
        });
        canonical(&value).map_err(|reason| crate::Error::Encode { reason })
    }

    /// Parses run manifest bytes. Refuses anything that is not the canonical form of a valid manifest.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let object = parse_canonical(bytes, "a run manifest")?;
        expect_keys(&object, &RUN_KEYS)?;
        if str_field(&object, "format")? != RUN_FORMAT {
            return Err(format!("format is not {RUN_FORMAT}"));
        }
        let models = array_field(&object, "models")?
            .iter()
            .map(|value| match value {
                Value::String(text) => text_of(text),
                _ => Err("a model is not a string".to_owned()),
            })
            .collect::<Result<Vec<_>, String>>()?;
        let cap_text = match object.get("cap") {
            Some(Value::String(text)) => text.as_str(),
            _ => return Err("cap is not a string".to_owned()),
        };
        let mode = RunMode::from_wire(str_field(&object, "mode")?)
            .ok_or_else(|| "mode is neither live nor replay".to_owned())?;
        let manifest = Self {
            engine_commit: revision_of(str_field(&object, "engine_commit")?)?,
            harness_sha256: digest_of(str_field(&object, "harness_sha256")?)?,
            image_id: str_field(&object, "image_id")?.to_owned(),
            models,
            price_table: digest_of(str_field(&object, "price_table")?)?,
            price_effective: str_field(&object, "price_effective")?.to_owned(),
            cap: cost_of(cap_text)?,
            mode,
        };
        manifest.check()?;
        Ok(manifest)
    }

    fn check(&self) -> Result<(), String> {
        if self.image_id.is_empty() {
            return Err("image_id is empty".to_owned());
        }
        let date = self.price_effective.as_bytes();
        let shaped = date.len() == 10
            && date[4] == b'-'
            && date[7] == b'-'
            && [0, 1, 2, 3, 5, 6, 8, 9]
                .iter()
                .all(|&i| date[i].is_ascii_digit());
        if !shaped {
            return Err("price_effective is not YYYY-MM-DD".to_owned());
        }
        Ok(())
    }
}
