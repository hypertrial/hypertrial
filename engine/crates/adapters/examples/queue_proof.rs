//! Offline development trial against an explicitly pinned local Lean image.
use hypertrial_adapters::lean::{CAPACITY_PROOF, challenge, check_queue};
use hypertrial_contracts::Digest;
use hypertrial_runner::DockerRunner;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let image = std::env::args()
        .nth(1)
        .ok_or("supply the local Lean image ID")?;
    let approved = Digest::of_bytes(challenge().as_bytes());
    let runner = DockerRunner::new();
    let proof = check_queue(&runner, &image, approved, CAPACITY_PROOF, 2, &[1, 2, 2])?;
    println!("{proof}");
    Ok(())
}
