//! Go toolchain feasibility on a fixed, dependency-free development fixture.
//! This cannot execute arbitrary targets or produce a claim or approval.
#[path = "support/queue.rs"]
mod queue;
use hypertrial_contracts::Digest;
use hypertrial_runner::{DockerRunner, ImageRef, Limits, Outcome, RunRequest, Runner, log_digest};
use std::{fs, time::Duration};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let image = std::env::args()
        .nth(1)
        .ok_or("provide a trusted local image ID")?;
    if !matches!(ImageRef::parse(&image)?, ImageRef::Id(_)) {
        return Err("local image ID required".into());
    }
    match std::env::args().nth(2).as_deref() {
        Some("--generated") => {
            for mode in ["witness", "body", "control"] {
                run(
                    &image,
                    Some(mode),
                    &[],
                    include_bytes!("../go/overlay/generated.sh"),
                )?;
            }
            Ok(())
        }
        None => run(
            &image,
            None,
            include_bytes!("../go/overlay/trace_test.go"),
            include_bytes!("../go/overlay/trial.sh"),
        ),
        _ => Err("unexpected trial mode".into()),
    }
}

fn run(
    image: &str,
    mode: Option<&str>,
    source: &[u8],
    script: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let base = root.path();
    let mut pins = std::collections::BTreeMap::new();
    for dir in ["fixture", "overlay"] {
        fs::create_dir(base.join(dir))?;
    }
    for (name, bytes) in [
        (
            "fixture/go.mod",
            include_bytes!("../go/fixture/go.mod").as_slice(),
        ),
        (
            "fixture/queue.go",
            include_bytes!("../go/fixture/queue.go").as_slice(),
        ),
        (
            "overlay/overlay.json",
            include_bytes!("../go/overlay/overlay.json").as_slice(),
        ),
        ("overlay/trial.sh", script),
    ] {
        fs::write(base.join(name), bytes)?;
        pins.insert(name, Digest::of_bytes(bytes));
    }
    let staged = hypertrial_adapters::snapshot_digest(&base.join("fixture"))?;
    let rendered = mode
        .map(|kind| queue::render(kind, &base.join("fixture")))
        .transpose()?;
    let source = rendered.as_deref().map(str::as_bytes).unwrap_or(source);
    fs::write(base.join("overlay/trace_test.go"), source)?;
    pins.insert("overlay/trace_test.go", Digest::of_bytes(source));
    let mut args = vec!["/bin/sh".into(), "/inputs/trial.sh".into()];
    if let Some(mode) = mode {
        args.push(mode.into());
    }
    let request = RunRequest::new(image, args, base.join("fixture"))?
        .with_inputs(base.join("overlay"))?
        .with_limits(Limits::new(
            Duration::from_secs(300),
            3072,
            2,
            128,
            1536,
            1024 * 1024,
        )?);
    if hypertrial_adapters::snapshot_digest(&base.join("fixture"))? != staged {
        return Err("staged snapshot changed".into());
    }
    let output = DockerRunner::new().run(&request)?;
    if output.image_id != image
        || output.stdout_truncated
        || output.stderr_truncated
        || output.log_digest != log_digest(&output.stdout, false, &output.stderr, false)
        || output.outcome != (Outcome::Exited { code: 0 })
    {
        return Err(format!(
            "Go fixture incomplete: {:?}, diagnostics {:?}",
            output.outcome,
            String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(1024)])
        )
        .into());
    }
    if hypertrial_adapters::snapshot_digest(&base.join("fixture"))? != staged {
        return Err("snapshot changed during execution".into());
    }
    let mut lines = std::str::from_utf8(&output.stdout)?.lines();
    let mut fields = serde_json::json!({"format":"hypertrial-go-trial/1","fixture":"synthetic","snapshot":staged,"inputs":pins,"image":image,"log":output.log_digest});
    if mode.is_none() {
        for field in ["cold_ms", "warm_ms", "memory_peak_bytes", "scratch_kib"] {
            let text = lines
                .next()
                .and_then(|l| l.strip_prefix(&format!("{field}=")))
                .ok_or("missing measurement")?;
            fields[field] = serde_json::json!(text.parse::<u64>()?);
        }
    }
    let hash = lines
        .next()
        .and_then(|l| l.strip_prefix("binary="))
        .ok_or("missing binary digest")?;
    fields["binary"] = serde_json::json!(Digest::from_hex(hash)?);
    let expected = mode.unwrap_or("trace_witness_and_control_verified");
    fields["result"] = serde_json::json!(expected);
    if lines.next().and_then(|s| s.strip_prefix("result=")) != Some(expected)
        || lines.next().is_some()
    {
        return Err("invalid trial report".into());
    }
    println!("{fields}");
    Ok(())
}
