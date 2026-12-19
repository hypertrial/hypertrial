# hypertrial (v2 CLI)

The `hypertrial` binary. It wires the orchestration loops (build, check, revise) to real ports: the repository,
the Docker runner, the model gateway, the operating system's clock and randomness, and the store. The library
(`hypertrial_cli`) holds the argument parser, the port adapters and the output shapes; `src/main.rs` only calls it.

Every command's output is a JSON object. Those of `build`, `revise`, `check` and `verify` carry `"format": "hypertrial-cli/1"` and a `"command"` field.

## Commands

| Command | Purpose |
| --- | --- |
| `hypertrial --version --json` | Prints `{"name":"hypertrial","version":"..."}`. Exit 0. |
| `verify` | Checks the store's objects, journals and runs. Read only. |
| `build` | Runs the build loop for a repository revision, or resumes a stopped run. |
| `revise` | Applies a change to a built target and runs the checks that the change requires. |
| `check` | Runs every check of the current network at one revision. |
| `report` | Reserved. Exits 2 with "report is not built yet". |

### Flags

`verify --state <dir> --target <name>`

`build --repo <dir> --revision <sha> --package <name> --state <dir> --target <name> --image <id> --model <id> --max-dollars <usd> [--model-mode live|replay] [--resume <run>] [--no-search]`

`revise --repo <dir> --package <name> --image <id> --state <dir> --target <name> --base <sha> (--change-dir <dir> | --change-commit <sha>) --max-dollars <usd>`

`check --repo <dir> --package <name> --image <id> --state <dir> --target <name> --revision <sha>`

Notes on the flags:

- Flags beyond the spec's section 7 list: `--target` on `build`, and `--repo`, `--package` and `--image` on `check`
  and `revise`. The store needs a target name, and the check runner needs the package and the image.
- `--max-dollars` is a budget in US dollars, as `5`, `0.5` or `0.012345` (at most six fractional digits). It must be
  above zero.
- `--model-mode` defaults to `replay`. Each flag takes exactly one value, and a flag may appear only once.
- `--resume <run>` names a run to continue, such as `run-0001`.
- `--no-search` is recorded in the `no_search` output field. Search is not built, so the flag changes nothing else.
- `revise` takes exactly one of `--change-dir` and `--change-commit`. `--grow` is refused with a usage error
  (exit 2): claims for added symbols need orphan matching, which is not built.

## Outputs and exit codes

| Exit | Meaning | stdout | stderr |
| --- | --- | --- | --- |
| 0 | The command finished. | One JSON object. | Fault lines, if any (`revise`, `check`, `verify`). |
| 1 | The command cannot run (an I/O, repository, store or key error). | Nothing. | One `error: <message>` line. |
| 2 | Usage error: a bad or missing flag, `--grow`, neither or both of `--change-dir` and `--change-commit`, or `report`. | Nothing. | One `error: <message>` line. |
| 3 | A build stopped before it finished: the budget ran out, a call was refused or failed, or replay had no reply. The run can be resumed. | One JSON object with `"stopped"` set. | One line: `stopped <stage> <reason>; resume with --resume <run>`. |
| 4 | The Docker runner is unavailable. | Nothing. | One `error: runner unavailable: <reason>` line. |
| 5 | `verify` found a fault in the store. | One JSON object with `"ok": false`. | `fault verify ...` lines, then `notice verify ...` lines. |

`build`, `revise` and `check` check that the runner is available before they write anything, so exit 4 with an
unavailable runner leaves the store as it was. If the runner becomes unavailable during a build, the command still
exits 4 with nothing on stdout, but the work the loop committed before then stays in the store. Whether that run
can be resumed is not verified.

Faults and notices of `revise` and `check` are reported in their `faults` and `notices` fields and as
`fault revise ...` or `fault check ...` lines. They do not change the exit code, which stays 0 when the loop finishes.

### Output fields

- `build`: `format`, `command`, `run`, `revision`, `network` (a digest, or `null` when stopped), `stopped` (`null`, or
  an object with `stage`, `reason` and `spent_usd`), `spent_usd`, `calls`, `claims`, `obligations`, `checks`,
  `rejected`, `held`, `sources_disagree`, `limits`, `no_search`, `faults`, `notices`.
- `revise`: `format`, `command`, `base`, `revision`, `network`, `already_applied`, `spent_usd`, `check_runs`,
  `check_errors`, `identity`, `findings`, `gaps`, `downgraded`, `missing_sources`, `faults`, `notices`.
- `check`: `format`, `command`, `revision`, `network`, `spent_usd` (always `0.000000`), `check_runs`, `check_errors`,
  `corroborated`, `downgraded`, `gaps`, `missing_sources`, `faults`, `notices`.
- `verify`: `format`, `command`, `ok`, `faults`, `notices`. Each fault and notice is `{"path", "reason"}`.

`build` has no `identity`, `findings` or `gaps` fields. The spec's `suspected`, `search` and `error` fields are not
emitted. `stopped` replaces `error`.

## Model modes and live-mode safeguards

- `replay` (the default) makes no model call. It refuses every call before it is sent, so a build finishes only when
  every model stage is restored from a reply already in the store. A fresh build stops with exit 3 at its first
  unanswered model stage.
- `live` sends calls to the provider over the network. It needs an explicit `--model-mode live`, a `--model` flag,
  and a `--max-dollars` above zero. The key is read only through the model crate's Keychain path
  (`SecretSource::anthropic_keychain()`). The CLI passes only that source.
- The budget is cumulative per target. Its transfer log is `<state>/transfer-logs/<target>.jsonl`, outside the
  target's store, and the spend already recorded there counts against `--max-dollars` on every run.
- The CLI does not print the key or any request body. It prints the error messages that the model crate returns.
- The price table is `PriceTable::builtin()` from the model crate.
- The allow rule sends only files matching `**/*.md`, `**/*.rst` and `**/*.py`, and record ids with a known kind
  prefix. It checks the form of a record id, not whether the store holds it.

## Offline behaviour

A normal build can run offline:

- `version`, `verify`, all usage errors (exit 2), and `report` (exit 2) need no network, no Docker and no key.
- `build`, `revise` and `check` need Docker: without it they exit 4 before writing. Under the test seam they need
  no Docker.
- `build --model-mode replay` makes no call and needs no key. It finishes only from replies already in the store.
  Every `build` still needs Docker, because the runner is checked before anything is written.
- `build --model-mode live` needs the Keychain key and the network. Nothing offline exercises it.

## Test seam

The `test-fakes` feature compiles a test seam into the binary. It is off in a normal build. The tests enable it
through the crate's own dev-dependency. With the seam compiled in and `HYPERTRIAL_TEST_SCRIPT` set to a JSON script,
the model port and the check runner are scripted fakes, and the Docker and Keychain code is not reached. The
script format is in `src/seam.rs`. A normal build does not read `HYPERTRIAL_TEST_SCRIPT`.

The tests in `tests/e2e.rs` run the binary with the seam on a fixture target committed to a temporary Git
repository. They cover build, a budget stop and its resume, verify, check, a revision with no change, a
revision with a seeded defect (from a directory and from a commit), a tampered store, and the usage and
exit codes. None of them reaches a model provider, the Keychain, Docker or the network.

## What is not built

- `report` (exit 2).
- `--grow` (exit 2): orphan matching for added symbols.
- Search. `--no-search` is recorded and nothing else.
- Build stages beyond S6.
- Adapter checks that carry claim subjects. See the port gap below.

## Port gap

The check port (`CheckInputs`) carries no claim subjects and no package. `check` and `revise` therefore pass an
empty subject list to the adapter. The adapter counts a failing control only when a mismatch enters a subject, so
with no subjects no failing control can count. A Docker-backed check is not a complete comparison until the port
carries the subjects and the package. This change belongs in the orchestration port and is not made here.

## Needs one supervised live call

Before live mode is used, one supervised call must confirm each of these. None of them is verified offline.

- The structured-output field name in the Anthropic request and reply, as the model crate sends and reads it.
- The request-id response header name, as the model crate reads it.
- The model ids, and that `--model` accepts each one.
- The prices in `PriceTable::builtin()`.
- Which provider statuses are unbilled. The CLI charges a refused or failed call whatever the gateway records for
  it, so a status wrongly taken as billed or unbilled changes the recorded spend.
