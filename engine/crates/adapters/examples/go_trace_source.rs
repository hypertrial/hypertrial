//! Emit one of the three synthetic queue inputs.
#[path = "support/queue.rs"]
mod queue;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mode = std::env::args()
        .nth(1)
        .ok_or("expected body, witness or control")?;
    let fixture = tempfile::tempdir()?;
    std::fs::write(
        fixture.path().join("go.mod"),
        include_bytes!("../go/fixture/go.mod"),
    )?;
    std::fs::write(
        fixture.path().join("queue.go"),
        include_bytes!("../go/fixture/queue.go"),
    )?;
    print!("{}", queue::render(&mode, fixture.path())?);
    Ok(())
}
