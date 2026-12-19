# hypertrial-orchestration

The build, check and revision loops of the v2 engine, and the on-disk store they write to. The design is in
[`docs/v2-orchestration.md`](../../../docs/v2-orchestration.md). This README says what exists in the crate now.

## What exists

- **Ports** (`src/ports.rs`). The traits the loops depend on, and the plain data they exchange. The crate owns them.
  Adapters and model implement them in their own crates, so orchestration never depends on those crates and never
  mints a verdict.
- **Store** (`src/store/`). Records, logs, network manifests, heads and id counters for one target, under a state
  directory. It can create, open, write, load and verify a target.
- **Fakes** (`src/fake.rs`, feature `fake`). One fake per port, for tests here and in other crates.
- **`verify`** through the `hypertrial` binary (`engine/crates/cli`).

## What does not exist yet

- The build loop (stages S0 to S9), the check and revision loop, the budget, resume, and the report.
- The run directory (`runs/`), the transfer log, the search results (`search/`) and the rejected-output log
  (`rejected/`). The run manifest type exists, and nothing writes it yet.
- The `build`, `revise`, `check` and `report` commands.
- Any use of `hypertrial-runner` or `hypertrial-decision`. They are declared in the workspace for later slices.

## Ports

| Port | Method | Notes |
| --- | --- | --- |
| `Clock` | `now() -> Timestamp` | `Timestamp` is `YYYY-MM-DDTHH:MM:SSZ`, validated here, because contracts has no timestamp type. |
| `NonceSource` | `next_nonce() -> String` | Never derived from the target. |
| `IdSource` | `allocate(IdKind) -> Result<RecordId, Error>` | `Store` implements it. |
| `CheckRunner` | `environment() -> RunEnvironment`, `run_check(&Snapshot, &Check, &CheckInputs) -> Result<CheckOutcome, CheckRunError>` | An error means the check did not run. `CheckOutcome.log_matches_result()` checks the log digest rule. |
| `ModelCalls` | `call(&ModelRequest) -> Result<ModelReply, ModelCallError>` | `ModelCallError` is `BudgetStop { spent }`, `Refused { charged }` or `Failed { charged }`. |

The data types are `RunEnvironment`, `CheckInputs`, `CheckOutcome`, `CheckRunError`, `Part`, `ModelRequest`,
`ModelReply` and `IdKind`.

## On-disk layout

Below `<state>/targets/<target>/`:

```
objects/<aa>/<sha256>.json   one record, RFC 8785 bytes; the name is SHA-256 of those bytes
logs/<aa>/<sha256>.log       one log, verbatim; the name is SHA-256 of those bytes
networks/<sha256>.json       one network manifest (hypertrial-network/1); the name is SHA-256 of its bytes
revisions/<revision>/HEAD    the network digest heading the revision, 64 hex, no newline
ids.json                     id counters (hypertrial-ids/1)
.lock                        exclusive advisory lock, held by an open Store
```

## Guarantees

- A record is accepted only if its bytes hash to its name, parse strictly and are canonical.
- A network loads only if its manifest is canonical and strictly parsed, its records and logs exist and match their
  names, the records form a valid network at the manifest's revision, and every reused result is a result of it.
- A write never overwrites an object with different bytes. It fails with a conflict.
- A commit is the manifest, then HEAD. A crash before HEAD leaves the previous head in force.
- Ids are never reused for a target. An id is persisted before it is returned.
- A second `Store::open` of a held target fails with `Locked`.
- Symbolic links are refused at and below the target directory.
- `verify` returns every fault, and lists temp files left by an interrupted write as ignored, not as faults.

## Limits

- The store does not check that a result's `log_digest` names the bytes the runner produced. That is the adapters
  crate's rule (see `CheckOutcome::log_matches_result`).
- The store does not check claims against the code. That is the repository crate.
- A `Journal` is a standalone file type. Nothing in this slice writes one, and the store does not manage it.

## Verification

From `engine/`:

```
cargo test --locked -p hypertrial-orchestration
cargo test --locked -p hypertrial-cli
```

The tests are offline. They use no network, no model and no container.
