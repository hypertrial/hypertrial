# Try the local Python preview

Follow one behavior from a working commit through a regression and a repair. In the example the existing test passes all three times. It checks for an exception. The extra check also inspects the queue after the exception.

This is a local evaluation build for one cooperative Python checkout on Apple Silicon macOS. The source prerelease is experimental. The genuine maintainer session and independent developer walkthrough are pending. The [preview checklist](python-preview-acceptance.md) and [full v2 release requirements](v2-acceptance.md) are separate.

## Start without the VM

On an Apple Silicon Mac with Xcode Command Line Tools and rustup, check out the source tag and launch from the repository root.

```sh
git clone --branch v2.0.0-alpha.1 --depth 1 https://github.com/hypertrial/hypertrial.git
cd hypertrial
```

Run this command there to start the preview.

```sh
make preview
```

The v2 browser UI opens on **Prerecorded synthetic queue**. The graph opens at C with the repaired behavior and the earlier mismatch visible. Select **Change** in **Observation history** to see B. Select **Current** and then **Evidence** in the inspector to see the check and result at C. This reads a [bundled recording](../engine/examples/python-queue/review.json) of the three UI responses from the same example as `hypertrial demo`. The [claim explorer](claim-explorer.md) adds the display name, recorded sizes and validated relationships. Use the example selector for a separate illustrative network. Its seven claims are unapproved and have never run. It never reads your project or runs tests. You need no VM, model credentials or `make setup`.

The first build can take a few minutes and may download Rust and locked crates. Cargo reuses the CLI build in `engine/target/`. Keep the terminal open. If the browser does not open, follow the private `127.0.0.1` link it prints. The port is automatic. Stop with Ctrl-C or let the session expire after one hour.

Use **⌘K** to search by behavior or symbol. Click a node or press Enter to inspect it. **Focus** shows the selected claim and its immediate neighbors. **Show all** restores the overview. Esc returns to the previous focus. Expand either side with its count button. Use the trackpad or focus the graph and use arrow keys to pan, + and − to zoom, and **Fit** to restore the view. **List** shows the same relationships in text. On narrow windows, use **Inspect** to open the drawer. **Refresh** reloads the pinned review and discards previously loaded details.

## Build the CLI for live reviews or JSON output

Use a clean checkout of the exact source tag. Install Git, Xcode Command Line Tools and Rust via rustup. The [toolchain file](../engine/rust-toolchain.toml) selects Rust 1.100.1. From the Hypertrial checkout run the following in one shell.

```sh
export HT_SOURCE="$(pwd -P)"
rustup run --install 1.100.1 rustc --version
export PATH="$(dirname "$(rustup which --toolchain 1.100.1 cargo)"):$PATH"
(cd engine && cargo build --release --locked -p hypertrial-cli --bin hypertrial)
export PATH="$HT_SOURCE/engine/target/release:$PATH"
hypertrial demo
```

The build may download the toolchain and locked crates. The binary includes the browser UI. This path needs no v1 environment, frontend build or model key. Use the same binary in subsequent shells and agent sessions.

`demo` prints a prerecorded synthetic history, including revision and evidence digests. It never opens your repository, reads your evidence or starts a runner. Look at `history` in the output.

| Commit | Existing test | Draft check | Size after QueueFull |
| --- | --- | --- | --- |
| A | Passed | Passed | 1 |
| B | Passed | Failed | 2 instead of 1 |
| C | Passed | Passed again | 1 |

**Observation from an unapproved draft** means that the recorded check describes what happened under those inputs. The developer still needs to decide whether that behavior is intended. This example makes no comparative performance claim.

## Run the same case locally

Install the Docker CLI with Buildx and Colima. Run `hypertrial doctor` first. If execution prerequisites are ready, skip to the example. For a missing profile or image, follow [runner setup](#runner-setup) below. No target runs during installation.

```sh
trial="$(mktemp -d)"
sh "$HT_SOURCE/engine/examples/python-queue/create.sh" "$trial/queue"
cd "$trial/queue"
hypertrial init --draft behavior.json --unittest test_queue.QueueTests.test_rejects_full_queue
hypertrial review > "$trial/A.json"
git switch --detach example~1
hypertrial review > "$trial/B.json"
git switch --detach example
hypertrial review > "$trial/C.json"
hypertrial open
```

Stop at any command failure. The example creates a **new disposable Git checkout**. Only run these switch commands there. No Python runs on the host. A review may take a little while. A zero exit means a review was returned, even if a check failed.

Follow the private localhost link printed by `open`. The current result on C should say **repaired**. Select **Change** to inspect B and the expected and observed size. The earlier entry has its own evidence identifiers. The graph stays at C. Choose **Current** to return to C. Use **Claim** and **Evidence** in the inspector to switch between the behavior and its support. The stored project reads its own receipts and has no illustration switcher. The review stays on hold because intent and source support are unreviewed. A failed negative control is expected. An absent witness or invalid control cannot establish a repair. Stop the local server with Control-C. The link expires after one hour. Reopen after switching commits.

Start a fresh coding-agent session in this same checkout with the same binary and application directory. Try this request without giving it the earlier conversation.

> Run `hypertrial review --stored`. Which behavior changed, what did the existing test miss, what happened next, and what remains uncertain? Cite the relevant commits and evidence.

The agent can read `data.observation_history` in chronological order. Each entry identifies the draft, test results, snapshot, network and trace log. The stored test outcomes are receipts. Raw existing-test output is not retained. If `observation_history_held` is set or an outcome is incomplete, investigate before drawing conclusions. A read cannot grant approval, enter the signed inbox, share a finding or block a change.

## Use your own repository

Use a local Git checkout with the reviewed commits available and a Python package importable from the repository root in the pinned image. There is no dependency download during execution. Ask the agent to adapt [behavior.json](../engine/examples/python-queue/behavior.json) to a small behavior in your project. Supply the package, qualified subject, condition, guarantee, trace, deliberately failing control and separate witness. Keep private drafts outside version control. The agent can pass a file directly. Hypertrial stores the draft at initialization and computes its digest.

Run `hypertrial init --draft FILE --unittest module.Class.test_case` or `hypertrial init --draft FILE --pytest tests/test_module.py::test_case` with real IDs. Use one framework and 1–128 named cases. Named selections use the ordinary pytest image and exclude parameterized IDs. For full collection including parameterized cases, build the extended image below and run `hypertrial init --draft FILE --image "$HYPERTRIAL_PYTEST_IMAGE" --pytest @all`. It collects from the committed snapshot with pytest defaults, the Hypothesis plugin and the pinned solver dependency. It ignores repository pytest configuration and other auto-loaded plugins. Compare the collected IDs to the expected inventory before claiming complete coverage. Collection errors, skipped cases, expected failures and missing phases prevent a complete run. The upper bound is 4,096 cases and the output limit can bind sooner.

For several behaviors use a JSON file with `format` set to `hypertrial-drafts/1` and an ordered `claims` array of 2 to 16 entries. Give each entry a unique short `title`, its sampling `limits`, a complete `draft` like the example above and 1 to 8 `sources`. Each source specifies a snapshot-relative `path`, a `role` of `code`, `test` or `doc`, and inclusive one-based `start` and `end` lines valid at each revision. The file must fit in 256 KiB. Check each excerpt when source lines change. The links are agent selections. They do not validate the meaning of a requirement.

The native test suite runs once per revision. Each claim has its own trace, negative control, witness and entry in `data.observation_histories`. Graph opens with all claims, including those without dependencies. The totals describe the current revision even when you inspect older evidence. Select a claim to see its history. Choose **Focus** to isolate its immediate neighbors, **Show all** to restore the overview, or **List** to browse the same claims as rows. No claim dependency is inferred from shared tests. To open the private link automatically on macOS, use `HYPERTRIAL_OPEN_BROWSER=1 hypertrial open`.

**Incomparable** means the two revisions cannot be compared reliably. Graph and List still show whether the current check passed, failed or was incomplete.

In **Evidence**, select a citation to read the excerpt or choose **List** to compare full file paths. For more than 12 recorded tests, expand the test summary and search by part of a test ID. Enter `passed`, `failed` or `incomplete` to filter by the recorded outcome. The totals stay fixed. Press Esc in the field to clear the filter.

Run `hypertrial review` on a baseline, then each successive commit in first-parent order. **Only committed source is tested.** Uncommitted edits are excluded. Repeating a review reopens the existing evidence. History is held if observations are missing or the projection exceeds 256 revisions, 65,536 displayed test rows or 16 MiB of test records. Each claim contributes its own displayed rows. Use `review --stored` or `open` to read without execution. A fresh checkout has its own state.

## Runner setup

Keep the dedicated profile with no host shares and a single running job. If it is absent or stopped, use the approved command. Do not start a second job or change the resource limits to work around an error.

```sh
colima start hypertrial-runner --runtime docker --vm-type vz --arch aarch64 \
  --cpu 8 --memory 16 --disk 60 --mount none --port-forwarder none --activate=false
```

For missing images, use the pinned build inputs from the same source revision. These steps require authorized downloads from the Debian, GitHub and Python package sources in the [runner recipes](../engine/crates/runner/images). Use a new local tag for each build. Keep the variables in this shell through initialization. Once initialized, the stored ID is pinned.

```sh
build="$(mktemp -d)"
tag="hypertrial-preview-$(date +%s)"
docker --context colima-hypertrial-runner build --platform linux/arm64 \
  --provenance=false --sbom=false --iidfile "$build/python.id" -t "$tag:python" \
  "$HT_SOURCE/engine/crates/runner/images/python"
export HYPERTRIAL_PYTHON_IMAGE="$(cat "$build/python.id")"
hypertrial doctor
```

Only for pytest, continue in the same shell after that build succeeds.

```sh
test "$(docker --context colima-hypertrial-runner image inspect -f '{{.Id}}' "$tag:python")" = "$HYPERTRIAL_PYTHON_IMAGE" &&
docker --context colima-hypertrial-runner build --platform linux/arm64 \
  --provenance=false --sbom=false --build-arg "BASE=$tag:python" \
  --iidfile "$build/pytest.id" -t "$tag:pytest" "$HT_SOURCE/engine/crates/runner/images/pytest"
export HYPERTRIAL_PYTEST_IMAGE="$(cat "$build/pytest.id")"
hypertrial doctor --pytest
```

Only for full pytest collection, extend the new pytest image in the same shell. Keep the base ID check and stop on errors.

```sh
test "$(docker --context colima-hypertrial-runner image inspect -f '{{.Id}}' "$tag:pytest")" = "$HYPERTRIAL_PYTEST_IMAGE" &&
docker --context colima-hypertrial-runner build --platform linux/arm64 \
  --provenance=false --sbom=false --build-arg "BASE=$tag:pytest" \
  --iidfile "$build/suite.id" -t "$tag:suite" "$HT_SOURCE/engine/crates/runner/images/pytest-suite"
export HYPERTRIAL_PYTEST_IMAGE="$(cat "$build/suite.id")"
hypertrial doctor --pytest
```

If the runner is occupied, wait and retry. A missing pinned image requires restoration of that image or explicit initialization of a new history. Never substitute a mutable tag. See [runner limits](../engine/crates/runner/README.md).

## Privacy and recovery

- The runner executes committed code and tests offline in isolation. Python code shares a process with its harness. A hostile target can mislead it. Use only cooperative repositories. The preview makes no model calls, sends no telemetry and schedules no background work. Your coding agent has its own data-sharing settings.
- The checkout path selects a private directory under `~/Library/Application Support/Hypertrial/projects`. Initialization prints the state path. To isolate a trial, set `HYPERTRIAL_PREVIEW_HOME` to an absolute private application directory outside the checkout **before** initialization and keep it for later sessions. Preserve the entire project directory including draft, configuration, logs and evidence. Treat output files, browser links and logs as private.
- After an interruption, stop other work and try `review --stored`. If nothing was committed, retry `review`. If evidence is damaged or incomplete, preserve the directory. Restore a known good backup or repeat the original init command with `--abandon` immediately after `init`. This archives the old project and starts a separate history. It cannot turn a gap into a pass.
- For rollback, stop the server, save the project directory and use the matching earlier binary, image and backup together. Keep the checkout at its original path. For removal, stop the server and remove only the preview build, disposable checkout, outputs and specific project or archive you intend to discard. Keep any shared runner and unrelated Hypertrial data. Never share private evidence in an issue.
