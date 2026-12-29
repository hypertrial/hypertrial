//! A bounded, offline draft observation on a pinned repository revision.
use crate::ports::OsNonce;
use hypertrial_adapters::{
    RunInputs,
    checker::{Checker, PythonTrace},
    existing_tests::{ExistingTestsRequest, run_existing_pytests, run_existing_tests},
    snapshot_digest,
};
use hypertrial_contracts::{Digest, Purpose, Record, RecordId, Revision, Symbol, Text};
use hypertrial_orchestration::ports::NonceSource;
use hypertrial_repository::Repository;
use hypertrial_runner::{DockerRunner, ImageRef, Runner};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, Read},
    path::Path,
    process::ExitCode,
};

mod bundle;
mod persistent;

const FORMAT: &str = "hypertrial-onboarding/1";
const LIMIT: u64 = 256 * 1024;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    format: String,
    package: String,
    subject: String,
    condition: String,
    guarantee: String,
    body: Value,
    failing_control: Value,
    witness: Value,
}

fn read_draft(
    mut source: impl Read,
    expected: Digest,
    revision: &Revision,
) -> Result<(Draft, hypertrial_contracts::Check)> {
    let mut bytes = Vec::new();
    source.by_ref().take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT || Digest::of_bytes(&bytes) != expected {
        return Err("draft digest mismatch or draft too large".into());
    }
    let mut deserializer = serde_json::Deserializer::from_slice(&bytes);
    serde::de::DeserializeSeed::deserialize(UniqueJson, &mut deserializer)?;
    deserializer.end()?;
    let draft: Draft = serde_json::from_slice(&bytes)?;
    if draft.format != "hypertrial-agent-draft/1"
        || !hypertrial_adapters::is_package_name(&draft.package)
    {
        return Err("invalid draft format or package".into());
    }
    let subject = Symbol::new(&draft.subject)?;
    if !subject.as_str().starts_with(&format!("{}.", draft.package)) {
        return Err("subject outside package".into());
    }
    Text::new(&draft.condition)?;
    Text::new(&draft.guarantee)?;
    let record = json!({"type":"check", "id":"draft-check", "revision":revision,
        "provenance":"agent_draft", "method":"trace", "body":draft.body,
        "failing_control":draft.failing_control, "witness":draft.witness});
    let Record::Check(check) = Record::from_value(&record)? else {
        return Err("invalid check".into());
    };
    Ok((draft, check))
}

pub(super) fn validate_draft(bytes: &[u8], revision: &Revision) -> Result<()> {
    bundle::plans(bytes, Digest::of_bytes(bytes), revision)?;
    Ok(())
}

// Reject duplicate names, including nested trace values, before typed parsing.
struct UniqueJson;
impl<'de> serde::de::DeserializeSeed<'de> for UniqueJson {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_any(self)
    }
}
impl<'de> serde::de::Visitor<'de> for UniqueJson {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON without duplicate keys")
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut seq: A,
    ) -> std::result::Result<(), A::Error> {
        while seq.next_element_seed(UniqueJson)?.is_some() {}
        Ok(())
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<(), A::Error> {
        let mut keys = std::collections::BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(serde::de::Error::custom("duplicate JSON key"));
            }
            map.next_value_seed(UniqueJson)?;
        }
        Ok(())
    }
}

pub(super) fn execute(args: &[OsString], source: impl Read, runner: &dyn Runner) -> Result<Value> {
    let [
        _,
        repo_flag,
        repo,
        rev_flag,
        rev,
        image_flag,
        image,
        hash_flag,
        hash,
        rest @ ..,
    ] = args
    else {
        return Err("expected onboard --repo PATH --revision COMMIT --image ID --input-sha256 DIGEST [--state DIR --target NAME [--previous REV NETWORK]] --pytest|--unittest TEST_ID...".into());
    };
    if repo_flag != "--repo"
        || rev_flag != "--revision"
        || image_flag != "--image"
        || hash_flag != "--input-sha256"
    {
        return Err("invalid onboarding arguments".into());
    }
    let (storage, remaining) = persistent::arguments(rest)?;
    let [framework, ids @ ..] = remaining else {
        return Err("test framework and IDs required".into());
    };
    if (framework != "--pytest" && framework != "--unittest") || ids.is_empty() {
        return Err("invalid test framework or IDs".into());
    }
    let image = image.to_str().ok_or("invalid image")?;
    if !matches!(ImageRef::parse(image)?, ImageRef::Id(_)) {
        return Err("local image ID required".into());
    }
    let revision = Revision::new(rev.to_str().ok_or("invalid revision")?)?;
    let input = Digest::from_hex(hash.to_str().ok_or("invalid draft digest")?)?;
    let plans = bundle::plans(source, input, &revision)?;
    let repo = Repository::open(Path::new(repo))?;
    let revision = repo.pin(revision.as_str())?;
    let temp = tempfile::tempdir()?;
    let snapshot = repo.export(&revision, &temp.path().join("tree"))?;
    let citations = plans
        .iter()
        .map(|plan| plan.citations(&snapshot, &revision))
        .collect::<Result<Vec<_>>>()?;
    let ids = ids
        .iter()
        .map(|s| s.to_str().map(str::to_owned).ok_or("invalid test ID"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let tests = ExistingTestsRequest {
        snapshot: snapshot.root(),
        snapshot_digest: snapshot_digest(snapshot.root())?,
        image_id: image,
        runner_digest: runner.configuration_digest().ok_or("unidentified runner")?,
        test_ids: &ids,
    };
    let tests = if framework == "--pytest" {
        run_existing_pytests(&tests, runner)?
    } else {
        run_existing_tests(&tests, runner)?
    };
    let mut results = Vec::new();
    let mut details = Vec::new();
    for (plan, sources) in plans.iter().zip(citations) {
        let draft = &plan.draft;
        let check = &plan.check;
        let subject = Symbol::new(&draft.subject)?;
        let nonce = OsNonce::new()?.next_nonce();
        let id = RecordId::new(&format!("{}-result", plan.prefix))?;
        let subjects = [subject];
        let work = temp.path().join(&plan.prefix);
        std::fs::create_dir(&work)?;
        let observation = PythonTrace {
            image,
            snapshot: snapshot.root(),
            work: &work,
            check,
            inputs: RunInputs {
                purpose: Purpose::Base,
                result_id: &id,
                revision: &revision,
                package: &draft.package,
                nonce: &nonce,
                subjects: &subjects,
            },
        }
        .execute(runner)?;

        let mut metadata = plan.metadata.clone();
        metadata["receipt"] = serde_json::to_value(observation.receipt())?;
        details.push(metadata);
        results.push((sources, observation.into_evidence()));
    }
    let tests = serde_json::to_value(tests)?;
    let mut onboarding = json!({"draft_sha256":input,"existing_tests":tests});
    if framework == "--pytest" && ids == ["@all"] {
        onboarding["collection"] = json!(
            "Default pytest discovery on the snapshot with Hypothesis. Project pytest configuration and automatic plugins are disabled. Check case IDs against the expected suite."
        );
    }
    if plans.len() == 1 {
        onboarding["receipt"] = details[0]["receipt"].clone();
    } else {
        let mut claims = serde_json::Map::new();
        for (plan, item) in plans.iter().zip(details) {
            claims.insert(format!("{}-claim", plan.prefix), item);
        }
        onboarding["claims"] = Value::Object(claims);
    }
    let mut observations = Vec::new();
    for (plan, (sources, run)) in plans.iter().zip(&results) {
        observations.push(persistent::Observed {
            prefix: &plan.prefix,
            draft: &plan.draft,
            check: &plan.check,
            run,
            sources,
        });
    }
    let saved = storage
        .map(|config| {
            persistent::save_all(
                config,
                &repo,
                &revision,
                &snapshot,
                &observations,
                &onboarding,
                image,
            )
        })
        .transpose()?;
    let mut out = json!({"format":FORMAT,"status":"observed","revision":revision,"snapshot":snapshot.digest(),"draft_sha256":input,
        "stored":saved,"existing_tests":tests,
        "corroborates_claim":false,"personal_approval":false,"permitted_to_block":false,"permitted_to_publish":false,
        "limits":"Unapproved drafts and selected tests on a cooperative target. Persistent drafts stay on hold pending source and intent review."});
    if plans.len() == 1 {
        let draft = &plans[0].draft;
        let native = &results[0].1;
        out["draft"] = json!({"subject":draft.subject,"condition":draft.condition,"guarantee":draft.guarantee,"authority":"unreviewed_agent_draft"});
        out["receipt"] = onboarding["receipt"].clone();
        out["result"] = serde_json::to_value(&native.result)?;
        out["log"] = serde_json::from_slice(&native.log)?;
    } else {
        out["claims"] = onboarding["claims"].clone();
    }
    Ok(out)
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match execute(args, io::stdin().lock(), &DockerRunner::new()) {
        Ok(v) => {
            println!("{v}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!(
                "{}",
                json!({"format":FORMAT,"status":"incomplete","error":e.to_string(),"corroborates_claim":false,"permitted_to_block":false})
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> Value {
        let step = json!({"call":{"operation":"queue.Queue.enqueue","args":[1]},"expect":{"returns":null},"observations":[]});
        json!({"format":"hypertrial-agent-draft/1","package":"queue","subject":"queue.Queue.enqueue","condition":"an item is added","guarantee":"the item is retained","body":{"steps":[step]},"failing_control":{"steps":[step]},"witness":{"steps":[step]}})
    }
    fn parse(v: &Value) -> Result<(Draft, hypertrial_contracts::Check)> {
        let bytes = serde_json::to_vec(v)?;
        read_draft(
            bytes.as_slice(),
            Digest::of_bytes(&bytes),
            &Revision::new(&"a".repeat(40))?,
        )
    }
    #[test]
    fn draft_refuses_authority_paths_extra_fields_and_invalid_traces() {
        assert!(parse(&input()).is_ok());
        for (key, value) in [
            ("authority", json!("approved")),
            ("path", json!("/etc/passwd")),
            ("subject", json!("other.run")),
            ("body", json!({"steps":[]})),
        ] {
            let mut draft = input();
            draft[key] = value;
            assert!(parse(&draft).is_err(), "{key}");
        }
    }
    #[test]
    fn draft_requires_exact_bytes_and_unique_nested_keys() {
        let text = br#"{"format":"hypertrial-agent-draft/1","package":"queue","subject":"queue.Queue.enqueue","condition":"c","guarantee":"g","body":{"steps":[],"steps":[]},"failing_control":{},"witness":{}}"#;
        let revision = Revision::new(&"a".repeat(40)).unwrap();
        assert!(read_draft(text.as_slice(), Digest::of_bytes(text), &revision).is_err());
        let bytes = serde_json::to_vec(&input()).unwrap();
        assert!(read_draft(bytes.as_slice(), Digest::of_bytes(b"other"), &revision).is_err());
    }
}
