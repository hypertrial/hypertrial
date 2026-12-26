# Local report preparation

This crate prepares an upstream report for a confirmed code failure and records it in an owner-controlled local directory. It never sends the report. `prepare` checks the candidate, requires the exact minimized evidence packet, attaches a fixed AI disclosure and returns a canonical report and digest. Use `Prepared::canonical_bytes` to show the complete report to the person making the decision.

The calling application must establish that the candidate and review identities came from validated evidence. It must implement `OwnerVerifier` using fresh personal verification of the reproducer and explicit consent to the exact report digest. A name, agent statement, fixture or boolean is not personal authorization. The current crate provides no production authentication adapter. The owner must protect the local sink and keep it outside the target checkout.

`record` holds a directory lock, validates the previous ledger, enforces the configured rate limit, calls the verifier and atomically writes the report and its receipt together. A repeated candidate is refused. The receipt establishes only a local record. If an I/O error occurs after the replacement, inspect the local ledger before retrying. The source of time is the local system clock, and a backwards jump holds recording.

Run `cargo test --offline --locked -p hypertrial-publication` and `cargo clippy --offline --locked --all-targets -p hypertrial-publication -- -D warnings` from `engine/`.
