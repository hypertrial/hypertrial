# hypertrial (v2 CLI)

The `hypertrial` binary. It runs the orchestration loops (build, check, revise) and `verify` against the real ports:
the Git repository, the Docker check runner, the model gateway, the system clock and operating system randomness, and
the store. The library `hypertrial_cli` holds the argument parser, the port adapters and the output shapes. `src/main.rs`
only calls it.

## Commands

| Command | Purpose |
| --- | --- |
| `hypertrial version` | Prints `{"name":"hypertrial","version":"..."}`. `hypertrial --version --json` prints the same. Exit 0. |
| `verify` | Checks the store's objects, logs, networks, revisions and runs. Read only. |
| `build` | Runs stages S0 to S6 for one revision and package, in a new run or in the run named by `--resume`. |
| `revise` | Applies a change to a base revision that has a network, and runs every check at the changed revision. |
| `check` | Runs every check of the network at one revision, against that revision's own snapshot. |
| `report` | Reserved. Exits 2 with "report is not built yet". |

### Flags

`verify --state <dir> --target <name>`

`build --repo <dir> --revision <sha> --package <name> --state <dir> --target <name> --image <id> --model <id> --max-dollars <usd> [--model-mode live|replay] [--resume <run>] [--no-search]`

`revise --repo <dir> --package <name> --image <id> --state <dir> --target <name> --base <sha> (--change-dir <dir> | --change-commit <sha>)`

`check --repo <dir> --package <name> --image <id> --state <dir> --target <name> --revision <sha>`

- Flags beyond the spec's section 7 list: `--target` on `build`, and `--repo`, `--package` and `--image` on `check` and
  `revise`. The store needs a target name, and the check runner needs the package and the image.
- Each flag takes exactly one value, and may appear once. An unknown flag is a usage error.
- `--target` is one name of letters, digits, `_`, `.` or `-`, starting with a letter or digit, at most 63 bytes. Any
  other name is a usage error, so a target cannot name a path.
- `--max-dollars` is the budget for `build`, in US dollars: `5`, `0.5` or `0.012345`, at most six fractional digits,
  above zero. `revise` and `check` make no model call and take no budget.
- `--model-mode` is `replay` (the default) or `live`.
- `--resume <run>` names a run such as `run-0001`. The run must exist in the target.
- `--no-search` is recorded in the `no_search` output field. Search is not built, so the flag changes nothing else.
- `revise` takes exactly one of `--change-dir` and `--change-commit`. `--grow` is refused with a usage error: claims for
  added symbols need orphan matching, which is not built.
- `--change-dir` must be an existing directory. It must not be, contain, or lie inside the state directory or the
  target's scratch directory. Those checks run on resolved paths, before anything is cleared.

## Order of operations

Every command reads its arguments and the repository first (target name, revision, base, change). Only then does it ask
the runner whether it is available. Only after that does it touch the model's key, the transfer log, the store or the
scratch directory. A refused command therefore writes nothing: no store skeleton, no export, no log.

For `build`, `revise` and `check`, an unavailable runner is exit 4, and it is reported before any write.

## Outputs and exit codes

| Exit | Meaning | stdout | stderr |
| --- | --- | --- | --- |
| 0 | The command finished. | One JSON object. | Fault lines for `revise` and `check`; notice lines for `verify`. |
| 1 | The command cannot run: a repository, store, key, log or I/O error, or a `--resume` run that does not exist. | Nothing. | One `error: <message>` line. |
| 2 | Usage error: a bad or missing argument, a refused target name, a `--change-dir` that overlaps the state, `--grow`, or `report`. | Nothing. | One `error: <message>` line. |
| 3 | A build stopped and can be resumed: the budget, or a call that was refused or failed. | One JSON object with `"stopped"` set. | One line: `stopped <stage>: <reason>; resume with --resume <run>`. |
| 4 | The Docker runner is unavailable. | Nothing. | One `error: runner unavailable: <reason>` line. |
| 5 | `verify` found a fault in the store. | One JSON object with `"ok": false`. | `fault verify ...` lines, then `notice verify ...` lines. |

A stop with exit 3 names its kind in the reason: "the budget stopped a call before it was sent", "a call was refused
before it was sent", "call <id> was refused by the model", or "call <id> failed".

Known gap: if the runner becomes unavailable during a build, the command exits 4 after the loop, with nothing on stdout.
The work the loop committed before then stays in the store, and whether that run can be resumed is not verified. The
orchestration port change that makes this a resumable stop is not made here.

### Output fields

Each object carries `"format": "hypertrial-cli/1"` and `"command"`, except `version`, which carries only `name` and
`version`.

- `build`: `run`, `revision`, `network` (a digest, or `null` when stopped), `stopped` (`null`, or an object with
  `stage`, `reason` and `spent_usd`), `spent_usd`, `calls`, `claims`, `obligations`, `checks`, `rejected`, `held`,
  `sources_disagree`, `limits`, `no_search`.
- `revise`: `base`, `revision`, `network`, `already_applied`, `spent_usd` (always `0.000000`: revise makes no model
  call), `check_runs`, `check_errors`, `identity`, `findings`, `gaps`, `downgraded`, `missing_sources`, `faults`.
- `check`: `revision`, `network`, `spent_usd` (always `0.000000`), `check_runs`, `check_errors`, `corroborated`,
  `downgraded`, `gaps`, `missing_sources`, `faults`.
- `verify`: `ok`, `faults`, `notices`. Each fault and notice is `{"path", "reason"}`.

`faults` lists the places a revision or check could not read, and the checks that did not run (`check did not run:
<reason>`). A fault line is `fault revise <path>: <reason>` or `fault check <path>: <reason>`. Faults do not change the
exit code of `revise` or `check`, which is 0 when the loop finishes. `build` has no `faults` or `notices` field, because
nothing reports into them. `revise` and `check` have no `notices` field for the same reason. The spec's `suspected`,
`search` and `error` fields are not emitted.

### Scratch

Exports of revisions and check work directories live in `<state>/scratch/<target>`. Each command removes the target's
scratch when it ends, success or failure, and removes `<state>/scratch` too when the command created it. No output field
reports this.

## Model modes and live-mode safeguards

- `replay` (the default) makes no model call. It refuses every call before it is sent, so a build finishes only when
  every model stage is restored from a reply already in the store. A fresh build stops with exit 3 at its first
  unanswered model stage.
- `live` sends calls to the provider over the network. It needs `--model-mode live`, `--model`, and `--max-dollars`
  above zero. The key is read only through the model crate's Keychain source (`SecretSource::anthropic_keychain()`), and
  the CLI passes no other source. The key is read before the store is created, so a missing key leaves nothing behind.
- The budget is the cap on the spend recorded in the target's transfer log, `<state>/transfer-logs/<target>.jsonl`, so
  the spend a target has already recorded counts against `--max-dollars` on every run. The log sits outside the store,
  because `verify` faults any entry in a target's directory it does not know.
- A live build refuses to start a new store while the target's transfer log exists, with exit 1 and nothing written.
  The log charges call identifiers, so a new store cannot reuse them. To start a target over, remove its log.
- The CLI does not print the key or any request body. It prints the error messages that the model crate returns.
- The price table is `PriceTable::builtin()` from the model crate.
- The allow rule sends only files matching `**/*.md`, `**/*.rst` and `**/*.py`, and record ids with a known kind prefix.
  It checks the form of a record id, not whether the store holds it.

## Offline behaviour

A normal build can run these with no network, no Docker and no key:

- `version`, `verify`, every usage error (exit 2), and `report` (exit 2).
- A `build`, `revise` or `check` with the runner unavailable: exit 4, before any write.

These need Docker, so they exit 4 without it:

- `build`, `revise` and `check`. Every `build` needs the runner, including a replay build, because the runner is checked
  before anything is written. A replay build finishes only from replies already in the store.

These need the key and the network, and nothing offline exercises them:

- `build --model-mode live`.

## Test seam

There is no seam in the binary. The shipped `hypertrial` reads no environment variable that replaces a port. The
library's end-to-end tests (`tests/e2e.rs`) call `execute_with` with their own `Environment`: a scripted model from the
orchestration crate's `fake` feature, and a check runner that runs the fixture's guard instead of a container. The
binary's `main` never calls either, and no environment variable selects them.

To check that no build profile of the binary contains a seam:

```
cargo build --release -p hypertrial-cli
cargo test --release -p hypertrial-cli
strings target/release/hypertrial | grep -c HYPERTRIAL_TEST_SCRIPT   # 0
```

The end-to-end tests cover: a build that stops at the budget and resumes; `check`; a no-op `revise`, which writes nothing;
a `revise` with a seeded defect, from a directory and from a commit, which reports `behavior_changed` findings and
downgraded claims; checks that do not run, as fault lines; a check whose control passes, which corroborates nothing; an
unavailable runner at the gate, which exits 4 and writes nothing; invalid targets and unknown runs, which write nothing;
a `--change-dir` that overlaps the state, which is refused and clears nothing; a live build over an earlier transfer log,
which is refused; a tampered store, which exits 5. The binary tests cover `version`, the usage errors, and the live
refusals for a missing or zero budget or a missing model.

## What is not built

- `report` (exit 2).
- `--grow` (exit 2): orphan matching for added symbols.
- Search. `--no-search` is recorded and nothing else.
- Build stages beyond S6.
- Adapter checks that carry claim subjects. See the port gap below.

## Port gap

The check port (`CheckInputs`) carries no claim subjects and no package. `check` and `revise` therefore pass an empty
subject list to the adapter, which is marked `TODO(orchestration port)` in `src/checks.rs`. The adapter counts a failing
control only when a mismatch enters a subject, so with no subjects no failing control can count. A Docker-backed check is
not a complete comparison until the port carries the subjects and the package. The change belongs in the orchestration
port and is not made here.

## Needs one supervised live call

Before live mode is used, one supervised call must confirm each of these. None of them is verified offline.

- The structured-output field name in the Anthropic request and reply, as the model crate sends and reads it.
- The request-id response header name, as the model crate reads it.
- The model ids, and that `--model` accepts each one.
- The prices in `PriceTable::builtin()`.
- Which provider statuses are unbilled. The CLI charges a refused or failed call whatever the gateway records for it, so
  a status wrongly taken as billed or unbilled changes the recorded spend.
