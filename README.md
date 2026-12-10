# Mentat

The development checkout is adding session-scoped, agent-operated specification,
verification, and improvement loops as a headless assurance engine. An independent
Duke owns presentation; Mentat exposes a [versioned bridge](docs/specifications/duke-bridge-v2.md). See the
[autonomous workflow](docs/autonomy.md), [versioned product vision](docs/vision.md),
and [implementation readiness gate](docs/implementation-plan.md). Formal results
retain their stated assumptions and implementation boundaries; unsupported and
unproved requirements remain visible.

Mentat verifies a Git commit against a contract you review and approve. Define what should hold, check the model with Lean or Z3, and run behavior checks against the committed implementation. Use the evidence to review a change or hand a reproducible failure to your coding agent.

## Repository

This repository holds Mentat at the root and Duke, the presentation app, in [`duke/`](duke/README.md). Duke is a separate pnpm workspace with its own [AGENTS.md](duke/AGENTS.md). In a source checkout, Duke runs against the Mentat built from this checkout; there is no committed Mentat pin. A release records the Mentat identity in its manifest.

- `make duke`: start Duke from this checkout and open it in your browser, signed in (`make duke-stop` stops it).
- `scripts/verify-fast`: Mentat lint and claims check, then Duke typecheck and unit tests.
- `scripts/verify`: Mentat lint, claims check and test suite, then `duke/scripts/verify` (Duke typecheck, tests, build and Playwright).
- `scripts/verify-docker`: Mentat's Docker-runner tests, then Duke's Docker integration test (`DUKE_DOCKER_TESTS=1`).

## Install

On Apple Silicon macOS 13 or newer, with the Xcode Command Line Tools installed,
run this from a clean checkout of this repository.

```sh
scripts/install
```

The installer fetches the pinned tools and builds Mentat and Duke from this
commit. It adds **Duke** to `~/Applications` and the Dock. Click it to open the
workspace. The installed files live under `~/Library/Application Support/Hypertrial`.

Where `<root>` is that directory and `<sha>` is the `pairSha` in `<root>/config.json`,
the `mentat` command is `<root>/env/<sha>/src/.venv/bin/mentat`. The commands
below run `mentat`, so use that path in its place. Pass
`--state <root>/data/assurance` to read the evidence Duke shows. The walkthroughs
set their own `--state`.

The v0.1.2 release checks target Linux x86-64 and Apple Silicon macOS. Docker is
the only behavior-check runner, so start it with `mentat runner start` first. The
clamp quickstart also needs Git and a POSIX shell. Lean checks run in the
same runner. Use trusted code and see the [runner setup](docs/contracts.md#runners).

## Try it on a Git repo

From the tagged clone, create a separate example repository with a buggy shell
command and a fixed revision. The Z3 check covers the clamp model. The executable
check verifies the candidate command on the declared inputs.

```sh
DEMO="$(mktemp -d)/clamp"
./examples/quickstart/create.sh "$DEMO"
STATE=$(dirname "$DEMO")/state
BASE=$(git -C "$DEMO" rev-parse mentat-demo-base)
FIXED=$(git -C "$DEMO" rev-parse mentat-demo-fixed)

mentat --state "$STATE" doctor --repo "$DEMO" --base "$BASE"
mentat --state "$STATE" spec check --repo "$DEMO" --base "$BASE"
```

Review the files in `"$DEMO/.mentat"`. Copy the displayed contract digest and approve it at the terminal.

```sh
DIGEST='paste the contract digest'
mentat --state "$STATE" spec approve "$DIGEST" --repo "$DEMO" --base "$BASE"
mentat --state "$STATE" verify --repo "$DEMO" --base "$BASE" --rev "$BASE" --json
```

The Z3 model passes. The behavior check returns exit `1` because the buggy CLI prints `-1` for a negative input. Copy its run ID to export the counterexample and reproduction command.

```sh
FAILED_RUN='paste the failing run ID'
mentat --state "$STATE" evidence export "$FAILED_RUN" --out "$DEMO/../evidence"
mentat --state "$STATE" verify --repo "$DEMO" --base "$BASE" --rev "$FIXED" --json

PASSING_RUN='paste the passing run ID'
mentat --state "$STATE" accept "$PASSING_RUN" --repo "$DEMO" --base "$BASE"
```

Development checkouts use machine-readable evidence and the [Duke bridge contract](docs/specifications/duke-bridge-v2.md). The former HTML/UI/report commands have been removed; historical evidence stays intact. These development interfaces are not part of the v0.1.2 tag used above.

Duke uses the separate [project verification bridge v2](docs/specifications/duke-bridge-v2.md) for approved contracts, Git candidate verification, evidence and operator decisions. Duke starts the in-tree Mentat by default, and the bridge refuses any Mentat whose identity differs from that build. The bridge runs as `mentat --state PATH bridge --stdio` over a private subprocess connection.

Operator decisions are recorded in one append-only journal. List and verify it with `mentat decisions list` and `mentat decisions verify`; reject, defer or resume a run's review with `mentat review reject|defer|resume RUN_ID --reason TEXT`.

Development checkouts support [approved Lean proof campaigns](docs/proofs.md) in
the Docker runner's pinned Lean image, plus explicit claim assurance and source-mutation
qualification. Proofs establish model properties; implementation checks remain
separate evidence.

## Try approved pytest checks on a src-layout project

This example requires pytest in the `python3` environment on `PATH`. It creates a fresh Git repository with a working base and a bad candidate that also weakens its own test. The contract runs the base's approved tests and fixture against the candidate's `src` directory.

```sh
DEMO="$(mktemp -d)/python-src"
./examples/python-src/create.sh "$DEMO"
BASE=$(git -C "$DEMO" rev-parse mentat-demo-base)
BAD=$(git -C "$DEMO" rev-parse mentat-demo-bad)
mentat doctor --repo "$DEMO" --base "$BASE"
mentat spec check --repo "$DEMO" --base "$BASE"
```

Review the contract and selected base files, then approve the displayed digest. The bad revision returns exit `1`; the base returns exit `0`.

```sh
DIGEST='paste the contract digest'
mentat spec approve "$DIGEST" --repo "$DEMO" --base "$BASE"
mentat verify --repo "$DEMO" --base "$BASE" --rev "$BAD" --json
mentat verify --repo "$DEMO" --base "$BASE" --rev "$BASE" --json
```

See [approved base files and selectors](docs/contracts.md#approved-base-files-and-selectors) for the launcher and evidence reproduction details.

## Replay a real bug

Follow the [Iceberg-Go compaction walkthrough](docs/iceberg-go.md) to check whether
a historical compaction preserves all twelve rows after each committed batch.
Run the same approved native probe against the original revision and upstream
fix, inspect the separate Lean and Z3 model results, and export the recorded
failure and passing comparison.

The [Nano ID walkthrough](docs/nanoid.md) remains available for a smaller CLI
validation example with approved native tests and a negative control.

## Use Mentat on your project

Every claim needs a behavior check, and at least one claim also needs a formal
check. A passing model establishes a result under its stated assumptions.
Behavior evidence covers the approved commands and recorded environment.

- [Project contracts and CLI](docs/contracts.md) covers writing claims, selecting runners, and interpreting results.
- [Mentat Claims Spec](.mentat/claims.md) links Mentat's own numbered requirements to executable checks.
- [Nemo example](docs/nemo.md) catches a silent arithmetic error and exports a standalone replay.
- [Apache Polaris showcase](docs/polaris.md) replays a real namespace round-trip bug and exports a native regression test.

See the [release notes](CHANGELOG.md), [contribution guide](CONTRIBUTING.md), and
[security policy](SECURITY.md). Mentat is available under the [MIT license](LICENSE).
