//! Explicit, model-only access to the fixed queue proof trial.
use hypertrial_adapters::{
    checker::{Checker, Job, NativeEvidence, QueueProof},
    lean,
};
use hypertrial_contracts::Digest;
use hypertrial_runner::{DockerRunner, ImageRef, Runner};
use serde_json::{Value, json};
use std::{ffi::OsString, process::ExitCode};

const FORMAT: &str = "hypertrial-queue-proof/1";
const MODEL: &[u8] = include_bytes!("../../adapters/src/lean/Queue.lean");
const PARSER: &[u8] = include_bytes!("../../adapters/src/lean/Parser.lean");
const AUDIT: &[u8] = include_bytes!("../../adapters/src/lean/Audit.lean");
const EXPORTER: &[u8] = include_bytes!("../../adapters/src/lean/Exporter.lean");
const CHECKER: &[u8] = include_bytes!("../../adapters/src/lean/mod.rs");
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn describe() -> Value {
    let challenge = lean::challenge();
    json!({
        "format":FORMAT, "status":"description", "artifact":"model",
        "model_source":std::str::from_utf8(MODEL).expect("embedded UTF-8"),
        "model_sha256":Digest::of_bytes(MODEL),
        "challenge":challenge, "challenge_sha256":Digest::of_bytes(challenge.as_bytes()),
        "proof_script":lean::CAPACITY_PROOF,
        "proof_sha256":Digest::of_bytes(lean::CAPACITY_PROOF.as_bytes()),
        "tool_sha256":{
            "parser":Digest::of_bytes(PARSER), "audit":Digest::of_bytes(AUDIT),
            "exporter":Digest::of_bytes(EXPORTER), "checker":Digest::of_bytes(CHECKER)
        },
        "image":"operator-selected local image ID", "owner_accepted":false,
        "implementation_verified":false, "permitted_to_block":false,
        "permitted_to_publish":false, "model_calls":0
    })
}

struct Input<'a> {
    challenge: Digest,
    image: &'a str,
    capacity: u32,
    sizes: Vec<u32>,
}

fn parse<'a>(args: &'a [OsString]) -> Result<Input<'a>> {
    let [
        _,
        action,
        model_flag,
        model,
        challenge_flag,
        challenge,
        proof_flag,
        proof,
        image_flag,
        image,
        capacity_flag,
        capacity,
        sizes_flag,
        sizes,
    ] = args
    else {
        return Err("expected queue-proof check with model, challenge, proof, image, capacity and sizes pins".into());
    };
    if action != "check"
        || model_flag != "--model"
        || challenge_flag != "--challenge"
        || proof_flag != "--proof"
        || image_flag != "--image"
        || capacity_flag != "--capacity"
        || sizes_flag != "--sizes"
    {
        return Err("invalid queue proof arguments".into());
    }
    let text = |s: &'a OsString| s.to_str().ok_or("invalid text argument");
    let model = Digest::from_hex(text(model)?)?;
    let challenge = Digest::from_hex(text(challenge)?)?;
    let proof = Digest::from_hex(text(proof)?)?;
    if model != Digest::of_bytes(MODEL)
        || challenge != Digest::of_bytes(lean::challenge().as_bytes())
        || proof != Digest::of_bytes(lean::CAPACITY_PROOF.as_bytes())
    {
        return Err("model, challenge or proof pin mismatch".into());
    }
    let image = text(image)?;
    if !matches!(ImageRef::parse(image)?, ImageRef::Id(_)) {
        return Err("local image ID required".into());
    }
    let capacity = text(capacity)?.parse::<u32>()?;
    let raw_sizes = text(sizes)?;
    if raw_sizes.len() > 1407 {
        return Err("trace too large".into());
    }
    let sizes: Vec<u32> = raw_sizes
        .split(',')
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()?;
    if sizes.is_empty() || sizes.len() > 128 {
        return Err("trace must contain 1 to 128 sizes".into());
    }
    Ok(Input {
        challenge,
        image,
        capacity,
        sizes,
    })
}

fn check(args: &[OsString], runner: &dyn Runner) -> Result<Value> {
    let input = parse(args)?;
    let runner_digest = runner.configuration_digest().ok_or("unidentified runner")?;
    let observation = Job::Queue(QueueProof {
        image: input.image,
        challenge: input.challenge,
        script: lean::CAPACITY_PROOF,
        capacity: input.capacity,
        sizes: &input.sizes,
    })
    .execute(runner)?;
    let receipt = observation.receipt().clone();
    let NativeEvidence::Queue(evidence) = observation.into_evidence() else {
        return Err("unexpected checker evidence".into());
    };
    Ok(
        json!({"format":FORMAT,"status":"observed","artifact":"model",
        "receipt":receipt,"evidence":evidence,"runner_configuration":runner_digest,
        "owner_accepted":false,"implementation_verified":false,"permitted_to_block":false,
        "permitted_to_publish":false,"model_calls":0}),
    )
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let result = if args.len() == 2 && args[1] == "describe" {
        Ok(describe())
    } else {
        check(args, &DockerRunner::new())
    };
    match result {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "{}",
                json!({"format":FORMAT,"status":"incomplete","error":error.to_string(),
                "owner_accepted":false,"implementation_verified":false,"permitted_to_block":false,
                "permitted_to_publish":false,"model_calls":0})
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct TrapRunner;
    impl Runner for TrapRunner {
        fn configuration_digest(&self) -> Option<Digest> {
            panic!("unexpected runner access")
        }
        fn availability(&self) -> std::result::Result<(), hypertrial_runner::Unavailable> {
            panic!("unexpected runner access")
        }
        fn image_present(
            &self,
            _: &ImageRef,
        ) -> std::result::Result<bool, hypertrial_runner::RunError> {
            panic!("unexpected runner access")
        }
        fn run(
            &self,
            _: &hypertrial_runner::RunRequest,
        ) -> std::result::Result<hypertrial_runner::RunResult, hypertrial_runner::RunError>
        {
            panic!("unexpected runner access")
        }
    }
    fn args() -> Vec<OsString> {
        [
            "queue-proof".to_string(),
            "check".into(),
            "--model".into(),
            Digest::of_bytes(MODEL).to_string(),
            "--challenge".into(),
            Digest::of_bytes(lean::challenge().as_bytes()).to_string(),
            "--proof".into(),
            Digest::of_bytes(lean::CAPACITY_PROOF.as_bytes()).to_string(),
            "--image".into(),
            format!("sha256:{}", "a".repeat(64)),
            "--capacity".into(),
            "2".into(),
            "--sizes".into(),
            "1,2,2".into(),
        ]
        .into_iter()
        .map(Into::into)
        .collect()
    }
    #[test]
    fn description_matches_the_fixed_inputs() {
        let d = describe();
        assert_eq!(d["model_source"], std::str::from_utf8(MODEL).unwrap());
        assert_eq!(d["model_sha256"], Digest::of_bytes(MODEL).to_string());
        assert_eq!(
            d["challenge_sha256"],
            Digest::of_bytes(lean::challenge().as_bytes()).to_string()
        );
        assert_eq!(
            d["proof_sha256"],
            Digest::of_bytes(lean::CAPACITY_PROOF.as_bytes()).to_string()
        );
        assert_eq!(
            d["tool_sha256"]["parser"],
            Digest::of_bytes(PARSER).to_string()
        );
        assert_eq!(d["owner_accepted"], false);
        assert_eq!(d["implementation_verified"], false);
    }
    #[test]
    fn pins_image_and_bounded_trace_are_required_before_execution() {
        let good = args();
        let input = parse(&good).unwrap();
        assert_eq!(input.capacity, 2);
        assert_eq!(input.sizes, [1, 2, 2]);
        let runner = TrapRunner;
        for (index, value) in [
            (3, "0".repeat(64)),
            (5, "1".repeat(64)),
            (7, "2".repeat(64)),
            (9, "latest".into()),
            (11, "-1".into()),
            (13, "".into()),
            (13, "1,x".into()),
            (13, vec!["0"; 129].join(",")),
        ] {
            let mut bad = good.clone();
            bad[index] = value.into();
            assert!(check(&bad, &runner).is_err());
        }
        assert!(check(&good[..13], &runner).is_err());
        let mut extra = good.clone();
        extra.push("--extra".into());
        assert!(check(&extra, &runner).is_err());
    }
}
