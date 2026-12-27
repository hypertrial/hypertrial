//! Offline development trial against an explicitly pinned local Lean image.
use hypertrial_adapters::{
    checker::{Checker, Job, NativeEvidence, QueueProof},
    lean::{CAPACITY_PROOF, challenge},
};
use hypertrial_contracts::Digest;
use hypertrial_runner::DockerRunner;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let image = std::env::args()
        .nth(1)
        .ok_or("supply the local Lean image ID")?;
    let approved = Digest::of_bytes(challenge().as_bytes());
    let runner = DockerRunner::new();
    let run = Job::Queue(QueueProof {
        image: &image,
        challenge: approved,
        script: CAPACITY_PROOF,
        capacity: 2,
        sizes: &[1, 2, 2],
    })
    .execute(&runner)?;
    eprintln!("{}", serde_json::to_string(run.receipt())?);
    let NativeEvidence::Queue(proof) = run.evidence() else {
        return Err("wrong backend".into());
    };
    println!("{proof}");
    Ok(())
}
