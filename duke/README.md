# Hypertrial Cockpit

A local browser workbench for taking an engineering goal through Codex execution, a captured Git candidate, independent Mentat verification, and explicit human acceptance.

Cockpit v0.1 runs locally on macOS. Use a desktop browser for the full workspace. The project control panel also adapts to narrow browser windows. It keeps the original checkout intact, gives each coding task its own worktree, and preserves candidate commits and verification evidence locally.

For a private source prerelease, use the [release packet and evaluation runbook](docs/private-release.md). For source-derived requirements on a disposable checkout, use the separate [local Titanic trial](docs/titanic-local-trial.md).

## Private RC2 launcher

For an isolated private RC2 checkout and its verified release assets, the launcher installs the pinned pair and opens a selected Git checkout with a committed HEAD. It requires the exact Node, pnpm, Python and Codex versions in the manifest, plus Git and uv. Install the pinned Python version before setup.

```sh
node scripts/cockpit-local.mjs setup --manifest /absolute/path/release-pair.json --wheel /absolute/path/mentat.whl --mentat-source /absolute/path/mentat --repo /absolute/path/project
node scripts/cockpit-local.mjs up
```

Use the manifest's exact wheel filename. `setup` accepts `--profile /absolute/private/path`, `--docker-context NAME` (default `colima-mentat`), and `--port PORT` (default `4310`). Pass the same `--profile` to `up`. The default profile is `~/Library/Application Support/Hypertrial Cockpit RC2`, with separate state for each release manifest. `up` opens the registered project's Contract in your browser. If the browser command fails, open the single-use link printed in the terminal. Keep the terminal running and press Ctrl+C to stop Cockpit. Follow the runbook to prepare Docker and record the first baseline verdict. [Private release runbook](docs/private-release.md)

## Open an installed profile

On macOS, run `pnpm cockpit` from this checkout. This opens the existing service or launches the selected installation in Terminal. The command looks for `../.live/current/Open Cockpit.command` by default. Set `COCKPIT_INSTALL_DIR` to the absolute installation directory to use another copy with the same layout.

The installation's `Open Cockpit.command` starts its bundled Cockpit from the `cockpit/` subdirectory and serves it at `http://127.0.0.1:<port>`. The port is `COCKPIT_PORT`, default `4310`. Set `COCKPIT_PORT` only for an installation built to listen on that port; the launcher does not read `profile.json`. The launcher checks that port's listeners before opening the browser. Profiles created by `cockpit-local.mjs` have no `Open Cockpit.command`, so start those with `node scripts/cockpit-local.mjs up --profile <path>` instead. Keep its Terminal window open during use. If the browser session expires, finish any active work, stop Cockpit in that Terminal, and launch it again for a fresh sign-in link.

## Source setup

Prerequisites:

- Node.js 24 or newer, pnpm 10, Git, and Python/uv for Mentat.
- **Codex CLI 0.159.0**, installed and signed in with `codex login`. This first integration deliberately checks the inspected native protocol version and sandbox capabilities before allowing tasks to start.
- The Mentat wheel pinned by source revision and SHA-256 in the RC2 release manifest. Cockpit requires scoped evidence and durable review decisions at startup.
- A running Docker engine for the default verification runner. Host verification is available through explicit consent for each exact candidate revision.

From the Mentat source checkout identified in the [RC2 release packet](docs/private-release.md), set `MENTAT_WHEEL` and `MENTAT_ENV` to absolute paths. Set `MENTAT_WHEEL_SHA256` to `mentat.wheelSha256` from `release-pair.json`.

```sh
printf '%s  %s\n' "$MENTAT_WHEEL_SHA256" "$MENTAT_WHEEL" | shasum -a 256 -c &&
  UV_PROJECT_ENVIRONMENT="$MENTAT_ENV" uv sync --locked --no-dev --no-install-project --python 3.12 &&
  uv pip install --python "$MENTAT_ENV/bin/python" --no-deps "$MENTAT_WHEEL" &&
  export MENTAT_BIN="$MENTAT_ENV/bin/mentat"
```

From the Cockpit checkout, install and start the application with that executable selected.

```sh
pnpm install --frozen-lockfile
pnpm build
pnpm start
```

Open the **launch link printed in the terminal**, including its `#token=…` fragment. The link is single use and expires after two minutes. The browser removes the fragment before exchanging it for a local session. If the connection fails, use **Try Again** in the same tab. Restarting the service creates a new link. Use `127.0.0.1`, as printed; `localhost` is a different origin.

Before the guided demo, prepare its pinned image in Mentat’s Docker context. On macOS, Mentat defaults to the dedicated `colima-mentat` context. If you use another dedicated context, export `MENTAT_DOCKER_CONTEXT` before running this command and starting Cockpit.

```sh
docker --context "${MENTAT_DOCKER_CONTEXT:-colima-mentat}" pull alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
```

For development, use the same `MENTAT_BIN` setting with `pnpm dev`. Vite serves the browser on port 5173 and proxies the API to the backend port from `PORT`, which defaults to 4310. Environment variables are read from the shell; `.env.example` is documentation, not an automatically loaded file.

## First workflow

1. Choose **Create Demo Project**. This creates a disposable Git repository with a small clamp defect and a verification contract. Creating it makes no model request.
2. Open **Contract**. Expand a claim to inspect **Given**, **Expect**, and **Checks**. Choose **Review Contract** for the exact committed inputs, runner and approval scope. In the demo, choose **Verify Baseline** to see the recorded violation.
3. Choose **New Task**, select a Codex model and effort, and describe the repair. **Operations** shows the task, native requests, and direction controls. The execution log is a disclosure. Cockpit captures the result as a committed candidate and starts verification when the contract and runner permit it.
4. Open **Changes** for the exact base-to-candidate diff and **Assurance** for independent results, provenance and acceptance. **Review Acceptance** opens an explicit review of the eligible revision. **Export** saves its evidence locally.

In **Execution Log**, **Load Older Messages** holds the current view in place while you page back. **Resume Live Log** returns to the latest output.

The project header keeps the base, candidate, contract and observation context in sight. **Requirements** shows recorded provenance, linked claims and gaps. **Attention** links to the scope that needs inspection. **History** keeps the runs and decisions observed for the selected task. Returning to Cockpit opens your last project in **Operations**. **Overview** still opens the workspace board, and old project and task links still work.

In development, open **/design-preview** for the 16 synthetic states and **Design System**. The preview uses the project panel components and does not connect to the local service.

Use **Add Repository** to work on your own Git repository. A committed `.mentat` contract can be inspected and adopted. A repository without a contract can still run coding tasks; Cockpit clearly shows that independent assurance is unavailable.

Connections start at committed `HEAD` and automatically follow fast-forward commits on the registered local branch. A new scope requires its own Mentat approval. Existing tasks keep the base they started from, and follow-up turns continue from their preserved workspace and captured candidates. Uncommitted edits stay in the original checkout.

## Execution and recovery

- Up to four tasks can execute or verify at once. Excess work queues. Each coding task retains its chosen model and effort for follow-up turns.
- Codex runs through its official app-server and a checked native permissions profile. Unsupported confinement blocks launch. Requests that would widen the sandbox are displayed but cannot be approved in v0.1.
- Docker is the default behavior runner. Changing the runner requires contract adoption again. Host execution requires a separate confirmation showing the full candidate SHA; there is no silent fallback.
- Closing the browser leaves the local service running. Keep its terminal process alive. Stopping or crashing the service marks unfinished work interrupted on restart. Inspect previous processes and the preserved workspace before confirming recovery; Cockpit never replays uncertain actions or approvals.
- Restart and cancellation discard queued verification requests, including host consent. Canceling a queued check returns the task to its prior review or accepted state with its captured candidate. Recovery can restore a proven committed Cockpit checkpoint without committing partial workspace edits or rerunning checks. An unproven workspace HEAD requires manual Git inspection; older captures interrupted before their durable ref was created may need this inspection too.
- Settled tasks can be archived. You may explicitly remove an archived, clean task worktree. Changed, untracked or ignored files block removal. Captured candidate refs and evidence remain available afterward.
- A data directory belongs to one running Cockpit process. Stop that process before starting another against the same directory.

The default private state directory is `~/Library/Application Support/Hypertrial Cockpit`. It contains the SQLite task store, task worktrees, Mentat evidence and exports. Back up the directory together with connected repositories if you need to retain the work. Candidate refs live in the connected repository under `refs/cockpit/tasks/`.

## Configuration

| Variable | Purpose |
| --- | --- |
| `MENTAT_BIN` | Bridge-enabled Mentat executable; defaults to `mentat` on `PATH`. |
| `MENTAT_DOCKER_CONTEXT` | Optional Docker context passed explicitly to Mentat; does not change your default context. |
| `COCKPIT_DATA_DIR` | Private local state directory. |
| `PORT` | Loopback service port; defaults to `4310`. |
| `COCKPIT_ORIGIN` | Exact browser origin; normally inferred from `PORT`, or set to `http://127.0.0.1:5173` by the development script. |

## Checks

Run `make help` for the Makefile targets that wrap these commands.

```sh
pnpm typecheck
pnpm test
pnpm exec playwright install chromium
pnpm test:e2e
pnpm build
```

`sh scripts/verify` runs the complete Cockpit gate. Browser tests use controlled protocol fixtures. Set `COCKPIT_TEST_PORT` to a free port when the development server is already running. Browser tests do not spend model credits. Real integration checks are separate:

```sh
pnpm smoke
# Uses the signed-in Codex account and spends model credits; requires Terra availability.
pnpm smoke:live
# Check the default Docker runner after preparing the pinned image.
pnpm exec tsx scripts/smoke.mts --docker
```

The smoke uses a disposable repository. By default it explicitly consents to host verification; `--docker` uses Docker. It preserves its state path in the output for inspection. `--resume-data <directory>` reuses a preserved coding candidate and verifies it with the selected runner before acceptance, without another model request. Mentat has its own `scripts/verify` gate and a separate protected Linux proof-checker gate, `scripts/verify-worker`.

## v0.1 boundaries

This is a source-installed, single-user local MVP. It supports Codex and existing committed verification contracts. It does not author specifications, discover unrelated native sessions, publish to GitHub, merge changes, or provide remote/mobile access. Evidence, eligibility, freshness and acceptance are separate states; an old acceptance remains historical when verification authority changes.

See [the product contract](docs/v0.1.md), [UI copy rules](docs/v0.1.md#ui-copy), and [the protocol/interface contract](docs/interfaces.md) for product behavior, text conventions, and authority boundaries.

### Optional Mentat session monitoring

To observe a saved session, start its Mentat integration server from the pinned
environment. Set `REPO` to the absolute repository path and `SESSION_ID` to its
saved session ID.

```sh
MENTAT_CONNECTION_DIR=$(mktemp -d /private/tmp/mentat-cockpit-XXXXXXXX)
printf '%s\n' "$MENTAT_CONNECTION_DIR/session.json"
"$MENTAT_BIN" integration serve --repo "$REPO" --session "$SESSION_ID" \
  --connection-file "$MENTAT_CONNECTION_DIR/session.json"
```

In the Cockpit terminal, set `COCKPIT_MENTAT_SESSION_FILE` to the printed absolute
path before running `pnpm start`, then open **Mentat Session**. See the
[interface guide](docs/interfaces.md#mentat-session-monitoring) for file permissions
and snapshot behavior.
