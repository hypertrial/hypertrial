use super::*;
use std::process::Stdio;

fn review(s: &Sandbox, network: &str, request: &Value) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hypertrial"))
        .args([
            "api",
            path(&s.state),
            TARGET,
            &s.revision,
            network,
            "--repo",
            path(&s.repo),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn success(out: Output) -> Value {
    assert!(out.status.success(), "{:?}", stderr_lines(&out));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn api_pins_evidence_rejects_forgery_and_serializes_proposals() {
    let s = Sandbox::new();
    let report = stdout_of(&call(&s.build_args(&[]), &Fakes::complete_run()))["report"].clone();
    let network = report["network"].as_str().unwrap();
    let query = json!({"format":"hypertrial-review/1","operation":"get_guarantees"});
    let initial = success(review(&s, network, &query));
    assert_eq!(initial["network"], network);
    assert_eq!(initial["permitted_to_block"], false);
    let claim = initial["data"]["claims"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap();
    let evidence = success(review(
        &s,
        network,
        &json!({"format":"hypertrial-review/1","operation":"get_evidence","claim":claim}),
    ));
    assert!(
        !evidence["data"]["cited_text"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(
        evidence["data"]["records"]
            .as_object()
            .unwrap()
            .contains_key(claim)
    );
    assert!(!review(&s, &"0".repeat(64), &query).status.success());
    let mut request = json!({"format":"hypertrial-review/1","operation":"approve","claim":claim,
        "expected_log":initial["log"],"reason":"Please confirm the edge case"});
    assert!(!review(&s, network, &request).status.success());
    request["operation"] = json!("request_ruling");
    request["actor"] = json!("owner");
    assert!(!review(&s, network, &request).status.success());
    request.as_object_mut().unwrap().remove("actor");
    let recorded = success(review(&s, network, &request));
    assert_ne!(initial["log"], recorded["log"]);
    assert_eq!(recorded["ledger"][0]["actor"], "agent");
    assert!(!review(&s, network, &request).status.success());
    assert_eq!(
        success(review(&s, network, &query))["ledger"],
        recorded["ledger"]
    );
    let checked = call(
        &s.args("check", &["--revision", &s.revision]),
        &Fakes::resumed_run(),
    );
    let next = stdout_of(&checked)["report"]["network"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(next, network);
    assert!(!review(&s, network, &query).status.success());
    assert_eq!(success(review(&s, &next, &query))["ledger"], json!([]));
}
