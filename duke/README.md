# Hypertrial Cockpit

A local browser workbench for taking an engineering goal through Codex execution, a captured Git candidate, independent Mentat verification, and explicit human acceptance.

Cockpit v0.1 runs on macOS in a desktop browser (1100px or wider). It keeps the original checkout intact, gives each coding task its own worktree, and preserves candidate commits and verification evidence locally.

## Source setup

Prerequisites:

- Node.js 24 or newer, pnpm 10, Git, and Python/uv for Mentat.
- **Codex CLI 0.153.4**, installed and signed in with `codex login`. This first integration deliberately checks the inspected native protocol version and sandbox capabilities before allowing tasks to start.
- The bridge-enabled Mentat wheel pinned by source revision and SHA-256 for this pairing. The package version alone is insufficient to identify the wheel.
- A running Docker engine for the default verification runner. Host verification is available through explicit consent for each exact candidate revision.

From the pinned Mentat checkout, set `MENTAT_WHEEL` and `MENTAT_ENV` to absolute paths and use the wheel's SHA-256 from the [pairing record](docs/mentat-pairing.md) as `MENTAT_WHEEL_SHA256`.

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

Open the **launch link printed in the terminal**, including its `#token=…` fragment. The link is single use and expires after two minutes. The browser exchanges it for a local session and removes the fragment. Restarting the service creates a new link. Use `127.0.0.1`, as printed; `localhost` is a different origin.

For the guided demo with Docker, prepare its pinned image first. Mentat does not pull images during verification:

```sh
docker pull alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
```

If using `MENTAT_DOCKER_CONTEXT`, pass the same context to `docker --context <name> pull …`.

For development, use the same `MENTAT_BIN` setting with `pnpm dev`. Vite serves the browser on port 5173 and proxies the API to port 4310. Environment variables are read from the shell; `.env.example` is documentation, not an automatically loaded file.

## First workflow

1. Choose **Create Demo Project**. This creates a disposable Git repository with a small clamp defect and an existing verification contract. Creating it makes no model request.
2. In the project, scan the contract approval signal and expand a numbered claim to see its conditions, planned checks, and expected behavior. Condition numbers include the claim number, such as **Condition 2.1**. Choose **Review Contract** to review the execution scope. Expand **Verification Inputs** for the committed files and **Exact Scope** for the full revision and contract digest. After approval, run baseline verification to see the recorded violation.
3. Choose **New Task**, select a Codex model and effort, and describe the repair. Cockpit captures the result as a committed candidate and starts verification when the contract and runner permit it.
4. Open the task from the board. Use **Controls** for pending requests and task actions, **Changes** for the candidate diff, **Evidence** for verification and acceptance, and **Log** for the conversation. **Review Acceptance** opens a scoped review of an eligible revision. **Export** saves its evidence locally.

The board shows execution phase, verification, and the next action for each task. Filter by project or by **Needs Attention**, **Active**, or **Settled**. At desktop widths of 1440px and up, the board stays beside the selected task. At narrower supported widths, use **Back to Board** to return to the same view. Open a readiness check in the top bar to see its details when it needs attention.

Use **Add Repository** to work on your own Git repository. A committed `.mentat` contract can be inspected and adopted. A repository without a contract can still run coding tasks; Cockpit clearly shows that independent assurance is unavailable.

Connections start at committed `HEAD` and automatically follow fast-forward commits on the registered local branch. A new scope requires its own Mentat approval. Existing tasks keep the base they started from, and follow-up turns continue from their preserved workspace and captured candidates. Uncommitted edits stay in the original checkout.

## Execution and recovery

- Up to four tasks can execute or verify at once. Excess work queues. Each coding task retains its chosen model and effort for follow-up turns.
- Codex runs through its official app-server and a checked native permissions profile. Unsupported confinement blocks launch. Requests that would widen the sandbox are displayed but cannot be approved in v0.1.
- Docker is the default behavior runner. Changing the runner requires contract adoption again. Host execution requires a separate confirmation showing the full candidate SHA; there is no silent fallback.
- Closing the browser leaves the local service running. Keep its terminal process alive. Stopping or crashing the service marks unfinished work interrupted on restart. Inspect previous processes and the preserved workspace before confirming recovery; Cockpit never replays uncertain actions or approvals.
- Restart and cancellation discard queued verification requests, including host consent. Recovery can restore a proven committed Cockpit checkpoint without committing partial workspace edits or rerunning checks. An unproven workspace HEAD requires manual Git inspection; older captures interrupted before their durable ref was created may need this inspection too.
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

```sh
pnpm typecheck
pnpm test
pnpm exec playwright install chromium
pnpm test:e2e
pnpm build
```

`sh scripts/verify` runs the complete Cockpit gate. Browser tests use controlled protocol fixtures; they do not spend model credits. Real integration checks are separate:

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
