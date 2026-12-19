# hypertrial-orchestration

The build, check and revision loops of the v2 engine, and the on-disk store they write to. The design is in
[`docs/v2-orchestration.md`](../../../docs/v2-orchestration.md). This README says what exists in the crate now.

## What exists

- **Ports** (`src/ports.rs`). The traits the loops depend on, and the plain data they exchange. The crate owns them.
  Adapters and model implement them in their own crates, so orchestration never depends on those crates and never
  mints a verdict.
- **Store** (`src/store/`). Records, logs, network manifests, heads, id counters and a journal for one target, under a
  state directory. A writer opens it exclusively. A read-only open takes a shared lock and writes nothing.
- **Check and revision loops** (`src/revise/`). `check` runs a network's checks against its own snapshot and commits the
  network. `revise` applies a change to a revision's snapshot, runs every check at the changed revision, carries the
  claims over, and commits the network. Both take the store, a `CheckRunner`, a `NonceSource` and the languages as ports.
  Every verdict, status, finding and gap comes from `hypertrial-decision` and `hypertrial-evidence`; the module arranges
  their inputs. The steps, the held-claim rule and the symbol states are in section 3 of the spec. A change applied to
  a revision that already has its head from the same base runs nothing and is reported as `already_applied`.
- **Fakes** (`src/fake.rs`, feature `fake`). One fake per port, for tests here and in other crates.
- **`verify`** through the `hypertrial` binary (`engine/crates/cli`), which opens the store read-only.

## What does not exist yet

- The build loop (stages S0 to S9), the budget, resume, and the report.
- The run directory (`runs/`), the search results (`search/`) and the rejected-output log (`rejected/`). The run manifest
  type and the journal exist. Nothing in the store writes a run directory yet.
- The `build` and `report` commands.
- Any use of `hypertrial-runner` in the crate itself. It is a test-only dependency, used to show that the runner's digest
  is not a result's log digest. `hypertrial-decision` and `hypertrial-evidence` are used by the revise module.

## Ports

| Port | Method | Notes |
| --- | --- | --- |
| `Clock` | `now() -> Timestamp` | `Timestamp` is `YYYY-MM-DDTHH:MM:SSZ`, validated here, because contracts has no timestamp type. |
| `NonceSource` | `next_nonce() -> String` | Never derived from the target. |
| `IdSource` | `allocate(IdKind) -> Result<RecordId, Error>` | `Store` implements it. `IdKind` covers every record kind, `res` and `run`. |
| `CheckRunner` | `environment() -> RunEnvironment`, `run_check(&Snapshot, &Check, &CheckInputs) -> Result<CheckOutcome, CheckRunError>` | An error means the check did not run. |
| `ModelCalls` | `call(&ModelRequest) -> Result<ModelReply, ModelCallError>` | `ModelCallError` is `BudgetStop { spent }`, `Refused { charged }` or `Failed { charged }`. Orchestration does not estimate cost. |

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
