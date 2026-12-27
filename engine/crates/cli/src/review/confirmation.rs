//! The browser secret grants access to the session. Each personal mutation
//! additionally needs an independent affirmative response from macOS.
use super::{Digest, Request, Result, Scope, Value, json};

pub(super) fn require(
    scope: &Scope,
    req: &Request,
    statement: &Value,
    actor: &str,
) -> Result<Digest> {
    let body = serde_json_canonicalizer::to_vec(&json!({
        "operation":req.operation,"target":scope.target,"claim":req.claim,"statement":statement,
        "scope":super::journal::decision_scope(req.operation),
        "actor":actor,"reason":req.reason.as_deref().map(str::trim),
        "revision":scope.revision,"network":scope.network,"expected_log":req.expected_log
    }))?;
    let digest = Digest::of_bytes(&body);
    authenticate(&format!("{digest}\n{}", std::str::from_utf8(&body)?))?;
    Ok(digest)
}

pub(super) fn attest(value: &Value) -> Result<()> {
    let bytes = serde_json_canonicalizer::to_vec(value)?;
    authenticate(&format!(
        "{}\n{}",
        Digest::of_bytes(&bytes),
        std::str::from_utf8(&bytes)?
    ))
}

#[cfg(all(not(test), not(target_os = "macos")))]
fn authenticate(_: &str) -> Result<()> {
    Err("personal confirmation requires macOS".into())
}

#[cfg(all(not(test), target_os = "macos"))]
fn authenticate(reason: &str) -> Result<()> {
    use std::{
        io::Write,
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    let mut child = Command::new("/usr/bin/swift")
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-e", include_str!("confirm.swift")])
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    let written = child
        .stdin
        .take()
        .is_some_and(|mut stdin| writeln!(stdin, "{reason}").is_ok());
    while written && start.elapsed() < Duration::from_secs(180) {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err("personal confirmation unavailable or declined".into()),
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("personal confirmation incomplete".into())
}

// Unit tests cannot invoke a real owner prompt. Permit only the test thread's
// two fixed synthetic actions against a temporary copy of the development state.
#[cfg(test)]
thread_local! {
    pub(super) static SYNTHETIC_PIN:std::cell::Cell<Option<Digest>>=const {std::cell::Cell::new(None)};
}
#[cfg(test)]
fn authenticate(reason: &str) -> Result<()> {
    let (_, body) = reason.split_once('\n').ok_or("missing test body")?;
    let v: Value = serde_json::from_str(body)?;
    let expected = SYNTHETIC_PIN.get().ok_or("no test fixture")?;
    if v["network"] == expected.to_string()
        && v["target"] == "waiting-queue"
        && ((v["operation"] == "approve"
            && v["actor"] == "owner/synthetic-fixture"
            && v["reason"] == "Synthetic base requirement")
            || ((v["operation"] == "fix" || v["operation"] == "not_useful")
                && v["owner"] == "owner/synthetic-fixture"
                && v["reason"] == "Synthetic capacity repair"
                && v["seconds"] == 42))
    {
        Ok(())
    } else {
        Err("not a synthetic decision".into())
    }
}
