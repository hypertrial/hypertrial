//! Id counters: one per kind of record, persisted in `ids.json` and never reused for the same target.
//!
//! Allocation writes the new counter before it returns the id, so an id is on disk before any record can use it. A
//! crash after the write leaves a gap in the counter, never a reused id. The counter file is replaced atomically.

use super::IDS_FILE;
use super::Store;
use super::manifest::{canonical, expect_keys, parse_canonical, str_field};
use super::objects::corrupt;
use crate::Error;
use crate::ports::{IdKind, IdSource};
use hypertrial_contracts::RecordId;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The format string of the counter file.
const IDS_FORMAT: &str = "hypertrial-ids/1";

/// Every kind, in the order the counters are listed.
const KINDS: [IdKind; 5] = [
    IdKind::Claim,
    IdKind::Assumption,
    IdKind::Source,
    IdKind::Obligation,
    IdKind::Check,
];

impl Store {
    /// Allocates the next identifier of `kind`. The counter is persisted before the id is returned.
    pub fn allocate_id(&self, kind: IdKind) -> Result<RecordId, Error> {
        let path = self.root().join(IDS_FILE);
        let prefix = kind.prefix();
        let mut counters = self.read_counters()?;
        let next = counters
            .get(prefix)
            .and_then(|value| value.checked_add(1))
            .ok_or_else(|| corrupt(&path, format!("the {prefix} counter is exhausted")))?;
        counters.insert(prefix, next);
        let bytes = counters_bytes(&counters)?;
        self.write_atomic(&path, &bytes)?;
        RecordId::new(&format!("{prefix}-{next:04}"))
            .map_err(|source| corrupt(&path, source.to_string()))
    }

    /// The counters, one per kind. A missing file means every counter is zero.
    pub(super) fn read_counters(&self) -> Result<BTreeMap<&'static str, u64>, Error> {
        let path = self.root().join(IDS_FILE);
        let bytes = match self.read_file(&path) {
            Ok(bytes) => bytes,
            Err(Error::Missing { .. }) => return Ok(zero_counters()),
            Err(error) => return Err(error),
        };
        let object = parse_canonical(&bytes, IDS_FILE).map_err(|reason| corrupt(&path, reason))?;
        let fail = |reason: String| corrupt(&path, reason);
        expect_keys(&object, &["format", "counters"]).map_err(fail)?;
        if str_field(&object, "format").map_err(fail)? != IDS_FORMAT {
            return Err(corrupt(&path, format!("format is not {IDS_FORMAT}")));
        }
        let Some(Value::Object(counts)) = object.get("counters") else {
            return Err(corrupt(&path, "counters is not an object"));
        };
        let prefixes: Vec<&str> = KINDS.iter().map(|kind| kind.prefix()).collect();
        expect_keys(counts, &prefixes).map_err(fail)?;
        let mut out = BTreeMap::new();
        for kind in KINDS {
            let value = counts
                .get(kind.prefix())
                .and_then(Value::as_u64)
                .ok_or_else(|| corrupt(&path, format!("{} is not a counter", kind.prefix())))?;
            out.insert(kind.prefix(), value);
        }
        Ok(out)
    }
}

impl IdSource for Store {
    fn allocate(&self, kind: IdKind) -> Result<RecordId, Error> {
        self.allocate_id(kind)
    }
}

/// Every counter at zero.
fn zero_counters() -> BTreeMap<&'static str, u64> {
    KINDS.iter().map(|kind| (kind.prefix(), 0)).collect()
}

/// The canonical bytes of the counter file.
fn counters_bytes(counters: &BTreeMap<&'static str, u64>) -> Result<Vec<u8>, Error> {
    let counts: Map<String, Value> = counters
        .iter()
        .map(|(prefix, value)| ((*prefix).to_owned(), json!(value)))
        .collect();
    let value = json!({"format": IDS_FORMAT, "counters": counts});
    canonical(&value).map_err(|reason| Error::Encode { reason })
}
