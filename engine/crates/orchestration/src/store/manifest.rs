//! The network manifest, `hypertrial-network/1`: which records make one network at one revision, by id and digest.
//!
//! The manifest is canonical JSON (RFC 8785). Its file name is the SHA-256 of its bytes. Parsing is strict: every field
//! is required, no other field is accepted, and the bytes must be the canonical form of what they parse to.

use hypertrial_contracts::{Cost, Digest, RecordId, Revision, Text};
use serde_json::{Map, Value, json};

/// The format string every network manifest carries.
pub const NETWORK_FORMAT: &str = "hypertrial-network/1";

const NETWORK_KEYS: [&str; 7] = [
    "format",
    "revision",
    "origin",
    "snapshot_digest",
    "previous",
    "records",
    "reused_results",
];

/// Where a network's snapshot came from. A commit names a revision; a directory change's revision is its snapshot
/// digest, because a directory has no commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkOrigin {
    /// A commit of the target repository.
    Commit,
    /// A changed directory, whose revision is its snapshot digest.
    Directory,
}

impl NetworkOrigin {
    fn wire(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Directory => "directory",
        }
    }

    fn from_wire(text: &str) -> Option<Self> {
        match text {
            "commit" => Some(Self::Commit),
            "directory" => Some(Self::Directory),
            _ => None,
        }
    }
}

/// The network a new network was built from, at the previous revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Previous {
    /// The previous revision.
    pub revision: Revision,
    /// The digest of the previous revision's network manifest.
    pub network: Digest,
}

/// One record of the network: its identifier and the digest of its object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRef {
    /// The record's identifier.
    pub id: RecordId,
    /// The digest of the record's canonical bytes.
    pub digest: Digest,
}

/// A network manifest. Its records are sorted by id and unique, and its reused results are sorted, unique and among
/// the records. [`NetworkManifest::check`] enforces this, and the canonical bytes refuse anything that breaks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkManifest {
    /// The revision the network is at.
    pub revision: Revision,
    /// Where the snapshot came from.
    pub origin: NetworkOrigin,
    /// The digest of the snapshot tree the network was checked against.
    pub snapshot_digest: Digest,
    /// The network this one was built from, or `None` for the first.
    pub previous: Option<Previous>,
    /// The records, sorted by id.
    pub records: Vec<RecordRef>,
    /// The results this network reuses from the previous one, sorted by id.
    pub reused_results: Vec<RecordId>,
}

impl NetworkManifest {
    /// Checks what the wire form cannot say: records and reused results are strictly increasing by id, and every
    /// reused result is one of the records.
    pub fn check(&self) -> Result<(), String> {
        if !self.records.windows(2).all(|pair| pair[0].id < pair[1].id) {
            return Err("records are not sorted by id with no id repeated".to_owned());
        }
        if !self.reused_results.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err("reused_results are not sorted by id with no id repeated".to_owned());
        }
        for id in &self.reused_results {
            if !self.records.iter().any(|record| &record.id == id) {
                return Err(format!("reused result {id} is not one of the records"));
            }
        }
        Ok(())
    }

    /// The canonical bytes of the manifest. Refuses a manifest that fails [`NetworkManifest::check`].
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, crate::Error> {
        self.check()
            .map_err(|reason| crate::Error::Encode { reason })?;
        canonical(&self.to_value()).map_err(|reason| crate::Error::Encode { reason })
    }

    /// Parses manifest bytes. Refuses anything that is not the canonical form of a valid manifest. The error is the
    /// reason, in words.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let object = parse_canonical(bytes, "a network manifest")?;
        expect_keys(&object, &NETWORK_KEYS)?;
        if str_field(&object, "format")? != NETWORK_FORMAT {
            return Err(format!("format is not {NETWORK_FORMAT}"));
        }
        let previous = match object.get("previous") {
            Some(Value::Null) => None,
            Some(Value::Object(previous)) => {
                expect_keys(previous, &["revision", "network"])?;
                Some(Previous {
                    revision: revision_of(str_field(previous, "revision")?)?,
                    network: digest_of(str_field(previous, "network")?)?,
                })
            }
            _ => return Err("previous is neither null nor an object".to_owned()),
        };
        let records = array_field(&object, "records")?
            .iter()
            .map(|value| {
                let Value::Object(item) = value else {
                    return Err("a record reference is not an object".to_owned());
                };
                expect_keys(item, &["id", "digest"])?;
                Ok(RecordRef {
                    id: id_of(str_field(item, "id")?)?,
                    digest: digest_of(str_field(item, "digest")?)?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let reused_results = array_field(&object, "reused_results")?
            .iter()
            .map(|value| match value {
                Value::String(text) => id_of(text),
                _ => Err("a reused result id is not a string".to_owned()),
            })
            .collect::<Result<Vec<_>, String>>()?;
        let origin = NetworkOrigin::from_wire(str_field(&object, "origin")?)
            .ok_or_else(|| "origin is neither commit nor directory".to_owned())?;
        let manifest = Self {
            revision: revision_of(str_field(&object, "revision")?)?,
            origin,
            snapshot_digest: digest_of(str_field(&object, "snapshot_digest")?)?,
            previous,
            records,
            reused_results,
        };
        manifest.check()?;
        Ok(manifest)
    }

    fn to_value(&self) -> Value {
        json!({
            "format": NETWORK_FORMAT,
            "revision": self.revision.as_str(),
            "origin": self.origin.wire(),
            "snapshot_digest": self.snapshot_digest.to_string(),
            "previous": self.previous.as_ref().map(|previous| json!({
                "revision": previous.revision.as_str(),
                "network": previous.network.to_string(),
            })),
            "records": self
                .records
                .iter()
                .map(|record| json!({"id": record.id.as_str(), "digest": record.digest.to_string()}))
                .collect::<Vec<_>>(),
            "reused_results": self
                .reused_results
                .iter()
                .map(RecordId::as_str)
                .collect::<Vec<_>>(),
        })
    }
}

/// The RFC 8785 bytes of a JSON value.
pub(crate) fn canonical(value: &Value) -> Result<Vec<u8>, String> {
    serde_json_canonicalizer::to_vec(value).map_err(|source| source.to_string())
}

/// Parses `bytes` as one canonical JSON object. Duplicate keys and any spelling other than the canonical one are
/// refused, because the canonical form of the parsed value would then differ from the bytes.
pub(crate) fn parse_canonical(bytes: &[u8], what: &str) -> Result<Map<String, Value>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| format!("{what} is not UTF-8"))?;
    let value: Value =
        serde_json::from_str(text).map_err(|source| format!("{what} is not JSON: {source}"))?;
    if canonical(&value)? != bytes {
        return Err(format!("{what} is not canonical RFC 8785 bytes"));
    }
    match value {
        Value::Object(object) => Ok(object),
        _ => Err(format!("{what} is not a JSON object")),
    }
}

/// Refuses a JSON object whose keys are not exactly `keys`.
pub(crate) fn expect_keys(object: &Map<String, Value>, keys: &[&str]) -> Result<(), String> {
    if object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key)) {
        Ok(())
    } else {
        Err(format!("the fields are not exactly {keys:?}"))
    }
}

/// A string field of an object.
pub(crate) fn str_field<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} is not a string"))
}

/// An array field of an object.
pub(crate) fn array_field<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a Vec<Value>, String> {
    object
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{key} is not an array"))
}

/// A digest from its 64 hex digits.
pub(crate) fn digest_of(text: &str) -> Result<Digest, String> {
    Digest::from_hex(text).map_err(|source| source.to_string())
}

/// A revision from its hex text.
pub(crate) fn revision_of(text: &str) -> Result<Revision, String> {
    Revision::new(text).map_err(|source| source.to_string())
}

/// A record identifier from its text.
pub(crate) fn id_of(text: &str) -> Result<RecordId, String> {
    RecordId::new(text).map_err(|source| source.to_string())
}

/// A free-text value from its text.
pub(crate) fn text_of(text: &str) -> Result<Text, String> {
    Text::new(text).map_err(|source| source.to_string())
}

/// A cost from its six-decimal text.
pub(crate) fn cost_of(text: &str) -> Result<Cost, String> {
    Cost::parse(text).map_err(|source| source.to_string())
}
