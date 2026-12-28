//! Local baseline observations for a maintainer without a claim network.
use hypertrial_adapters::{
    existing_tests::{ExistingTestsRequest, run_existing_pytests, run_existing_tests},
    snapshot_digest,
};
use hypertrial_repository::Repository;
use hypertrial_runner::{DockerRunner, ImageRef, Runner};
use serde_json::{Value, json};
use std::{ffi::OsString, path::Path, process::ExitCode};

const FORMAT: &str = "hypertrial-existing-tests/1";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Input<'a> {
    path: &'a Path,
    revision: &'a str,
    image: &'a str,
    cases: Vec<String>,
}
fn parse(args: &[OsString]) -> Result<Input<'_>> {
    let [
        _,
        repo_flag,
        path,
        rev_flag,
        rev,
        image_flag,
        image,
        ids @ ..,
    ] = args
    else {
        return Err(
            "expected observe-tests --repo PATH --revision COMMIT --image IMAGE_ID TEST_ID ..."
                .into(),
        );
    };
    if repo_flag != "--repo"
        || rev_flag != "--revision"
        || image_flag != "--image"
        || ids.is_empty()
        || ids.len() > 128
    {
        return Err(
            "expected a repository, a full revision, a local image ID and 1 to 128 tests".into(),
        );
    }
    let image = image.to_str().ok_or("invalid image")?;
    if !matches!(ImageRef::parse(image)?, ImageRef::Id(_)) {
        return Err("local image ID required".into());
    }
    let revision = rev.to_str().ok_or("invalid revision")?;
    hypertrial_contracts::Revision::new(revision)?;
    let cases = ids
        .iter()
        .map(|s| s.to_str().map(str::to_owned).ok_or("invalid test ID"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(Input {
        path: Path::new(path),
        revision,
        image,
        cases,
    })
}

fn execute(args: &[OsString]) -> Result<Value> {
    let input = parse(args)?;
    let repo = Repository::open(input.path)?;
    let revision = repo.pin(input.revision)?;
    let temp = tempfile::tempdir()?;
    let snapshot = repo.export(&revision, &temp.path().join("tree"))?;
    let runner = DockerRunner::new();
    let request = ExistingTestsRequest {
        snapshot: snapshot.root(),
        snapshot_digest: snapshot_digest(snapshot.root())?,
        runner_digest: runner.configuration_digest().ok_or("unidentified runner")?,
        image_id: input.image,
        test_ids: &input.cases,
    };
    let evidence = if args[0] == "observe-pytest" {
        run_existing_pytests(&request, &runner)?
    } else {
        run_existing_tests(&request, &runner)?
    };
    Ok(
        json!({"format":FORMAT,"revision":revision,"snapshot":snapshot.digest(),
        "status":"observed","evidence":evidence,"controls":"absent","witness":"absent",
        "corroborates_claim":false,"permitted_to_block":false,"permitted_to_publish":false}),
    )
}
pub(super) fn run(args: &[OsString]) -> ExitCode {
    match execute(args) {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "{}",
                json!({"format":FORMAT,"status":"incomplete","error":error.to_string(),
            "corroborates_claim":false,"permitted_to_block":false,"permitted_to_publish":false})
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_implicit_revision_image_or_test_discovery() {
        let mut args: Vec<OsString> = [
            "observe-tests",
            "--repo",
            "local repo",
            "--revision",
            &"a".repeat(40),
            "--image",
            &format!("sha256:{}", "c".repeat(64)),
            "test_queue.QueueTest.test_capacity",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let input = parse(&args).unwrap();
        assert_eq!(input.path, Path::new("local repo"));
        assert_eq!(input.cases.len(), 1);
        assert!(parse(&args[..7]).is_err());
        args[4] = "HEAD".into();
        assert!(parse(&args).is_err());
        args[4] = "a".repeat(40).into();
        args[6] = "python:latest".into();
        assert!(parse(&args).is_err());
    }
}
