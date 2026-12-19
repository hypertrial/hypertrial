# hypertrial-orchestration

The build, check and revision loops of the v2 engine, and the on-disk store they write to. The design is in
[`docs/v2-orchestration.md`](../../../docs/v2-orchestration.md). This README says what exists in the crate now.

## What exists

- **Build** (`src/build/`). Stages S0 to S6 of the build loop, offline against the ports, with a stage journal that
  resumes a stopped build. Its tests are in `tests/build.rs`, with a fixture package in `tests/fixtures/build/`.
- **Validation and prompts** (`src/validate/`, `src/prompt/`). Subjects, citations and traces, and one prompt per stage
  with its version, schema and instruction.
- **Ports** (`src/ports.rs`). The traits the loops depend on, and the plain data they exchange. The crate owns them.
  Adapters and model implement them in their own crates, so orchestration never depends on those crates and never
  mints a verdict.
- **Store** (`src/store/`). Records, logs, network manifests, heads, id counters and a journal for one target, under a
  state directory. A writer opens it exclusively. A read-only open takes a shared lock and writes nothing.
- **Fakes** (`src/fake.rs`, feature `fake`). One fake per port, for tests here and in other crates.
- **`verify`** through the `hypertrial` binary (`engine/crates/cli`), which opens the store read-only.

## What does not exist yet

- The check and revision loop (stages S7 to S9 of the build are not built either).
- The search results (`search/`) and the rejected-output log (`rejected/`).
- The run manifest is not written. The build's run directory (`runs/`) holds the typed journal and an index instead.
- The `build`, `revise`, `check` and `report` commands.
- Any use of `hypertrial-runner` or `hypertrial-decision` in the crate itself. The runner is a test-only dependency, used
  to show that the runner's digest is not a result's log digest.

## Ports

| Port | Method | Notes |
| --- | --- | --- |
| `Clock` | `now() -> Timestamp` | `Timestamp` is `YYYY-MM-DDTHH:MM:SSZ`, validated here, because contracts has no timestamp type. |
| `NonceSource` | `next_nonce() -> String` | Never derived from the target. |
| `IdSource` | `allocate(IdKind) -> Result<RecordId, Error>` | `Store` implements it. `IdKind` covers every record kind, `res` and `run`. |
| `CheckRunner` | `environment() -> RunEnvironment`, `run_check(&Snapshot, &Check, &CheckInputs) -> Result<CheckOutcome, CheckRunError>` | An error means the check did not run. |
| `ModelCalls` | `call(&ModelRequest) -> Result<ModelReply, ModelCallError>` | `ModelCallError` is `BudgetStop { spent }`, `Refused { charged }` or `Failed { charged }`. Orchestration does not estimate cost. The reply must name the call identifier that orchestration minted, which the request does not carry yet (open decision O16). |

The data types are `RunEnvironment`, `CheckInputs`, `CheckOutcome`, `CheckRunError`, `Part` (with `Included`, which
carries the digest of the bytes it sends), `ModelRequest`, `ModelReply` and `IdKind`.

Two checks must be made by the caller:

- `CheckOutcome::validate_against(&CheckInputs)` refuses an outcome whose result is another identifier or revision, or
  whose log does not hash to `result.log_digest`.
- A result's `log_digest` is `Digest::of_bytes` of the stored log bytes. The runner's `log_digest` is a digest of a framed
  encoding of the streams, written inside the log, and never a result's digest.

## On-disk layout

Below `<state>/targets/<target>/`:

```
objects/<aa>/<sha256>.json   one record, RFC 8785 bytes; the name is SHA-256 of those bytes
logs/<aa>/<sha256>.log       one log, verbatim; the name is SHA-256 of those bytes
networks/<sha256>.json       one network manifest (hypertrial-network/1); the name is SHA-256 of its bytes
revisions/<revision>/HEAD    the network digest heading the revision, 64 hex, no newline
ids.json                     id counters (hypertrial-ids/1), one per kind
.lock                        advisory lock: exclusive for an open writer, shared for a read-only verify
```

`Store::create` makes the directories and writes zero counters. `Store::open` takes the exclusive lock, refuses a target
that holds records but no `ids.json`, and sweeps the temp files of interrupted writes. `Store::open_read_only` takes the
shared lock and changes nothing.

## Guarantees

- A record is accepted only if its bytes hash to its name, parse strictly and are canonical.
- A network loads only if its manifest is canonical and strictly parsed, its records and logs exist and match their
  names, the records form a valid network at the manifest's revision, and `previous`, when present, is a stored network
  at `previous.revision`. The manifest has no reuse field.
- A write never overwrites an object with different bytes. It fails with a conflict.
- A write needs the exclusive lock. A read-only store fails with `ReadOnly`.
- A commit is the manifest, then HEAD. A crash before HEAD leaves the previous head in force.
- Ids are never reused for a target. An id is persisted before it is returned. A counter below an id already issued is a
  fault.
- A file over its size limit is refused before it is read. The limits are listed in the design.
- A second `Store::open` of a held target fails with `Locked`, and so does a read-only open while a writer holds it.
- Symbolic links are refused at and below the target directory.
- `verify` returns every fault, and never writes. Temp files, objects and logs that no network names, a revision with no
  HEAD, and a missing lock file are notices, not faults.
- The journal refuses a torn last line on read. An append removes it and returns a notice. A `\r` in a line is refused.

## Limits

- The store does not check claims against the code. That is the repository crate.
- A journal is a standalone file type. The store does not manage a journal, and nothing in this slice writes one.
- Durability of directory creation is by syncing the parent. No test can observe a missing sync without injecting a
  filesystem fault, so this is covered by review only.

## Verification

From `engine/`:

```
cargo test --locked -p hypertrial-orchestration
cargo test --locked -p hypertrial-cli
```

The tests are offline. They use no network, no model and no container.
