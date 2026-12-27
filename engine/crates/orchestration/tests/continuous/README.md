# Synthetic continuous review

The test builds a local queue fixture, reviews seven sequential Git commits with scripted model and check ports, stops twice on the seventh change, and explicitly resumes its original run. The scripted failing result is a control for the workflow. It is not a detection benchmark. The recorded model names and costs are synthetic. No provider, target runner or credentials are used.

Run the test from the repository root with the pinned Rust toolchain and locked dependencies.

```sh
cargo test --offline --locked --manifest-path engine/Cargo.toml -p hypertrial-orchestration --test end_to_end synthetic_commit_history_survives_two_outages_and_resumes
```

To retain a fresh fixture for CLI and API integration, set `DEMO_OUT` to a path that does not exist. Its parent must exist. The test refuses an existing output path. The output contains `state/`, one source snapshot per revision under `trees/`, `revisions.json` in chronological order and `summary.json` for the seven completed reviews. Treat the output as synthetic data, with no owner approvals or blocking authority.
