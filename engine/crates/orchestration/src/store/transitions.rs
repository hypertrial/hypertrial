//! Proof of reported heads replaced by a direct check at the same revision.

use super::network::HeadEntry;
use super::objects::check_name;
use super::{Store, StoreReport, Walk, corrupt, digest_from_name};
use crate::Error;
use hypertrial_contracts::{Digest, Revision};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const LIMIT: u64 = 512;

#[derive(Clone, Copy)]
struct Transition {
    old_network: Digest,
    old_report: Digest,
    new_network: Digest,
    new_report: Digest,
}

impl Transition {
    fn bytes(self) -> Vec<u8> {
        format!(
            "{} {} {} {}",
            self.old_network, self.old_report, self.new_network, self.new_report
        )
        .into_bytes()
    }

    fn parse(path: &Path, bytes: &[u8]) -> Result<Self, Error> {
        let text = std::str::from_utf8(bytes).map_err(|_| corrupt(path, "invalid transition"))?;
        let parts = text
            .split(' ')
            .map(Digest::from_hex)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| corrupt(path, "invalid transition digest"))?;
        let [old_network, old_report, new_network, new_report] = parts.as_slice() else {
            return Err(corrupt(path, "invalid transition fields"));
        };
        let entry = Self {
            old_network: *old_network,
            old_report: *old_report,
            new_network: *new_network,
            new_report: *new_report,
        };
        if entry.bytes() != bytes {
            return Err(corrupt(path, "noncanonical transition"));
        }
        Ok(entry)
    }
}

impl Store {
    /// Writes before HEAD changes. A record is effective only if HEAD reaches its successor.
    pub(super) fn write_transition(
        &self,
        revision: &Revision,
        old_network: Digest,
        old_report: Digest,
        new_network: Digest,
        new_report: Digest,
    ) -> Result<(), Error> {
        self.read_report_for(&old_report, &old_network, revision)?;
        let entry = Transition {
            old_network,
            old_report,
            new_network,
            new_report,
        };
        let bytes = entry.bytes();
        let directory = self.ensure_dirs(&["revisions", revision.as_str(), "history"])?;
        let path = directory.join(format!("{}.transition", Digest::of_bytes(&bytes)));
        self.write_once(&path, &bytes, LIMIT)
    }

    pub(super) fn verify_transitions(
        &self,
        revision: &Revision,
        directory: &Path,
        head: Option<HeadEntry>,
        report: &mut StoreReport,
        walk: &mut Walk,
    ) {
        let mut entries = BTreeMap::new();
        for file in self.entries(directory, report) {
            let Some(name) =
                digest_from_name(&file.name, "transition").filter(|_| file.kind.is_file())
            else {
                report.fault(self.rel(&file.path), "unexpected transition entry");
                continue;
            };
            let read = || -> Result<Transition, Error> {
                let bytes = self.read_capped(&file.path, LIMIT)?;
                check_name(&file.path, &name, &bytes)?;
                let entry = Transition::parse(&file.path, &bytes)?;
                self.read_report_for(&entry.old_report, &entry.old_network, revision)?;
                self.read_report_for(&entry.new_report, &entry.new_network, revision)?;
                let old = walk
                    .ancestry
                    .get(&entry.old_network)
                    .ok_or_else(|| corrupt(&file.path, "missing verified predecessor"))?;
                let new = walk
                    .ancestry
                    .get(&entry.new_network)
                    .ok_or_else(|| corrupt(&file.path, "missing verified successor"))?;
                if old.0 != *revision
                    || new.0 != *revision
                    || entry.old_network == entry.new_network
                    || !new.1.as_ref().is_some_and(|previous| {
                        previous.revision == *revision && previous.network == entry.old_network
                    })
                {
                    return Err(corrupt(
                        &file.path,
                        "transition has a mismatched predecessor",
                    ));
                }
                Ok(entry)
            };
            match read() {
                Ok(entry) => {
                    let key = (entry.new_network, entry.new_report);
                    if entries.insert(key, (entry, file.path.clone())).is_some() {
                        report.fault(self.rel(&file.path), "ambiguous transition successor");
                    }
                }
                Err(error) => report.push_error(self.root(), &error),
            }
        }

        let mut reached = BTreeSet::new();
        let mut cursor = head.and_then(|(network, report)| report.map(|digest| (network, digest)));
        while let Some(current) = cursor {
            let Some((entry, path)) = entries.get(&current) else {
                break;
            };
            if !reached.insert(current) {
                report.fault(self.rel(path), "cycle in transition history");
                break;
            }
            walk.head_reports.insert(entry.old_report);
            cursor = Some((entry.old_network, entry.old_report));
        }
        for (key, (_, path)) in entries {
            if !reached.contains(&key) {
                report.notice(
                    self.rel(&path),
                    "transition not reached by HEAD: an interrupted head change may have left it",
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "transition_tests.rs"]
mod tests;
