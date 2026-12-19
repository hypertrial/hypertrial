//! Id counters: one per kind of identifier, persisted in `ids.json` and never reused for the same target.
//!
//! Allocation writes the new counter before it returns the id, so an id is on disk before any record can use it. A
//! crash after the write leaves a gap in the counter, never a reused id. The counter file is replaced atomically.
//! Every kind in [`IdKind::ALL`] has a counter, including results and runs. Edge ids are derived from the nodes they
//! join and have no counter.

use super::manifest::{canonical, expect_keys, parse_canonical, str_field};
use super::{IDS_FILE, MAX_IDS_BYTES, Store, corrupt, io_error};
use crate::Error;
use crate::ports::{IdKind, IdSource};
use hypertrial_contracts::RecordId;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// The format string of the counter file.
const IDS_FORMAT: &str = "hypertrial-ids/1";

/// The fewest digits a counter-style identifier has.
const MIN_DIGITS: usize = 4;

impl Store {
    /// Allocates the next identifier of `kind`. The counter is persisted before the id is returned. Requires the
    /// exclusive lock.
    pub fn allocate_id(&self, kind: IdKind) -> Result<RecordId, Error> {
        self.require_exclusive()?;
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
        let bytes = match self.read_capped(&path, MAX_IDS_BYTES) {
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
        let prefixes: Vec<&str> = IdKind::ALL.iter().map(|kind| kind.prefix()).collect();
        expect_keys(counts, &prefixes).map_err(fail)?;
        let mut out = BTreeMap::new();
        for kind in IdKind::ALL {
            let value = counts
                .get(kind.prefix())
                .and_then(Value::as_u64)
                .ok_or_else(|| corrupt(&path, format!("{} is not a counter", kind.prefix())))?;
            out.insert(kind.prefix(), value);
        }
        Ok(out)
    }

    /// Writes zero counters when `ids.json` is absent. Requires the exclusive lock.
    pub(super) fn ensure_counters(&self) -> Result<(), Error> {
        let path = self.root().join(IDS_FILE);
        match fs::symlink_metadata(&path) {
            Ok(_) => Ok(()),
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                self.require_exclusive()?;
                self.write_atomic(&path, &counters_bytes(&zero_counters())?)
            }
            Err(source) => Err(super::io_error(&path, source)),
        }
    }
}

impl Store {
    /// Refuses a counter below an identifier already issued, so that opening for writing cannot hand that identifier
    /// out again. The issued identifiers are those of the network manifests and the run directory names. A manifest
    /// that cannot be read is an error, because its identifiers are then unknown. Objects are not read here.
    pub(super) fn refuse_behind_issued(&self) -> Result<(), Error> {
        let issued = self.issued_ids()?;
        if issued.is_empty() {
            return Ok(());
        }
        let counters = self.read_counters()?;
        let mut highest: BTreeMap<&'static str, (u64, &RecordId)> = BTreeMap::new();
        for id in &issued {
            if let Some((prefix, number)) = counter_of(id.as_str()) {
                let slot = highest.entry(prefix).or_insert((0, id));
                if number > slot.0 {
                    *slot = (number, id);
                }
            }
        }
        let path = self.root().join(IDS_FILE);
        for (prefix, (number, id)) in highest {
            let counter = counters.get(prefix).copied().unwrap_or(0);
            if counter < number {
                return Err(corrupt(
                    &path,
                    format!(
                        "the {prefix} counter is {counter}, below the issued id {id}: opening for writing could hand it out again"
                    ),
                ));
            }
        }
        Ok(())
    }

    /// The identifiers named by the network manifests and by the run directory names.
    fn issued_ids(&self) -> Result<Vec<RecordId>, Error> {
        let mut ids = Vec::new();
        for (_, manifest) in self.stored_manifests()? {
            ids.extend(manifest.records.into_iter().map(|record| record.id));
        }
        let runs = self.root().join("runs");
        self.check_path(&runs)?;
        for entry in listing(&runs)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let (Some(("run", _)), Ok(id)) = (counter_of(&name), RecordId::new(&name)) {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}

/// The entries of a directory. A missing directory has none.
pub(super) fn listing(dir: &Path) -> Result<Vec<fs::DirEntry>, Error> {
    match fs::read_dir(dir) {
        Ok(listing) => Ok(listing.flatten().collect()),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(io_error(dir, source)),
    }
}

impl IdSource for Store {
    fn allocate(&self, kind: IdKind) -> Result<RecordId, Error> {
        self.allocate_id(kind)
    }
}

/// The counter an identifier belongs to and its number, when the identifier has the counter form `<prefix>-<digits>`
/// with a known prefix and at least four digits. Any other identifier, such as an edge's, returns `None`.
pub(super) fn counter_of(id: &str) -> Option<(&'static str, u64)> {
    let (prefix, digits) = id.split_once('-')?;
    let kind = IdKind::ALL.iter().find(|kind| kind.prefix() == prefix)?;
    let well_formed = digits.len() >= MIN_DIGITS && digits.bytes().all(|b| b.is_ascii_digit());
    if !well_formed {
        return None;
    }
    let number = digits.parse::<u64>().ok()?;
    Some((kind.prefix(), number))
}

/// Every counter at zero.
fn zero_counters() -> BTreeMap<&'static str, u64> {
    IdKind::ALL.iter().map(|kind| (kind.prefix(), 0)).collect()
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
