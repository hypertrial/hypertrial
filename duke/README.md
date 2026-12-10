# Hypertrial Duke

A local browser workbench for taking an engineering goal through Codex execution, a captured Git candidate, independent Mentat verification, and explicit human acceptance.

Duke v0.1 runs locally on macOS. Use a desktop browser for the full workspace. The project control panel also adapts to narrow browser windows. It keeps the original checkout intact, gives each coding task its own worktree, and preserves candidate commits and verification evidence locally.

## Install and open

On Apple Silicon macOS 13 or newer, with the Xcode Command Line Tools installed, run this from a clean checkout of the repository:

```sh
scripts/install
```

The installer fetches the pinned tools and builds Mentat and Duke from this commit. It writes `Duke.app` to `~/Applications` and adds it to the Dock. The installed files live under `~/Library/Application Support/Hypertrial`. The installer does not create the Colima VM or sign in to Codex; the Setup view does both.

Click **Duke** in the Dock to open it. The launcher starts the service if it is not running and signs the browser in. Duke runs at `127.0.0.1`; `localhost` is a different origin and is refused.

Where `<root>` is `~/Library/Application Support/Hypertrial` and `<sha>` is the `pairSha` in `<root>/config.json`, the Mentat CLI that matches the installed Duke is `<root>/env/<sha>/src/.venv/bin/mentat`. Run it with `--state <root>/data/assurance` to read the same evidence Duke shows.

## Development

Prerequisites:

- Node.js 24 or newer, pnpm 10, Git, and Python/uv for Mentat.
- **Codex CLI** at the version the Mentat build reports as `codex` (`.venv/bin/mentat --version --json` at the repository root), installed and signed in with `codex login`. Duke checks the inspected native protocol version and sandbox capabilities before allowing tasks to start.
- A running Docker engine for the verification runner. **Setup** starts the runner and builds each project's image.

From the repository root, create the Mentat environment that Duke runs and pairs with. Duke and Mentat share this commit, so no separate Mentat checkout or wheel is needed for development.

```sh
uv sync --locked
```

To use Duke, run this from the repository root. It installs what Duke needs, starts Duke if it is not running, and opens your browser signed in. Run it again to reopen Duke; `make duke-stop` stops it.

```sh
make duke
```

Duke keeps its data under `duke/.dev/` (gitignored); its Mentat state is `duke/.dev/data/assurance`. `make duke DUKE_ROOT=<dir> PORT=<n>` uses another private folder instead, so a second Duke can run beside the first; a folder keeps the port it was first opened on.

To work on Duke itself, install dependencies and start the development server from `duke/`.

```sh
cd duke
pnpm install --frozen-lockfile
pnpm dev
```

`pnpm dev` runs [`scripts/dev.mts`](scripts/dev.mts). It writes its private config and data under `duke/.dev/` (gitignored), runs the server from the checkout's HEAD with the in-tree Mentat build, and starts Vite on port 5173, which proxies the API to port 4310. It then opens the browser signed in.

Duke refuses any bridge that does not report the identity of the in-tree build; see [pairing](docs/mentat-pairing.md#current-pin).

Before the guided demo, prepare its pinned image in Mentat’s dedicated `colima-mentat-runner` Docker context.

```sh
docker --context colima-mentat-runner pull alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
```

## First workflow

1. Choose **Create Demo Project**. This creates a disposable Git repository with a small clamp defect and a verification contract. Creating it makes no model request.
2. Open **Project Rules**. Expand a rule to inspect **Given**, **Expect**, and **Checks**. Choose **Approve Project Rules** to review the rules, then open **Details** for the exact committed inputs and approval scope. In the demo, open **Details** and choose **Verify Baseline** to see the recorded violation.
3. Choose **New Task**, select a Codex model and effort, and describe the repair. The task page shows its status and next action, any native request, and the direction controls. Its execution log is a disclosure. Duke captures the result as a committed candidate and starts verification when the contract and runner permit it.
4. On the task page, **Show Changes** opens the exact base-to-candidate diff. **Checks** holds the independent results, and its **Details** holds provenance, run selection and **Export Evidence**, which saves the evidence locally. **Accept** opens an explicit review of the eligible revision.

In **Execution Log**, **Load Older Messages** holds the current view in place while you page back. **Resume Live Log** returns to the latest output.

The project header keeps the base, rules and observation context in sight. The task page's **Details** holds its **History** of runs and decisions, and the project rules' **Details** lists the **Recorded Requirements** with their provenance, linked claims and gaps. **Attention** links to the scope that needs inspection. Returning to Duke opens your last project. **Overview** still opens the workspace board. Links to the retired Contract, Operations, Assurance, Changes, History and Requirements views open the project page instead.

In development, open **/design-preview** for the 16 synthetic states and **Design System**. The preview uses the project panel components and does not connect to the local service.

Use **Add Repository** to work on your own Git repository. A committed `.mentat` contract can be inspected and adopted. A repository without a contract can still run coding tasks; Duke clearly shows that independent assurance is unavailable.

Connections start at committed `HEAD` and automatically follow fast-forward commits on the registered local branch. A new scope requires its own Mentat approval. Existing tasks keep the base they started from, and follow-up turns continue from their preserved workspace and captured candidates. Uncommitted edits stay in the original checkout.

## Execution and recovery

- **Setup** checks Codex against the pinned version, starts, stops or recreates the Docker runner, and builds each project’s verifier image. Recreating the runner deletes its VM and all its images. Each state names its next action.
- Up to four tasks can execute or verify at once. Excess work queues. Each coding task retains its chosen model and effort for follow-up turns.
- Codex runs through its official app-server and a checked native permissions profile. Unsupported confinement blocks launch. Requests that would widen the sandbox are displayed but cannot be approved in v0.1.
- Verification always runs in the Docker runner. Duke has no host runner and no fallback to host execution.
- Closing the browser leaves the local service running. Stopping or crashing the service marks unfinished work interrupted on restart. Inspect previous processes and the preserved workspace before confirming recovery; Duke never replays uncertain actions or approvals.
- Restart and cancellation discard queued verification requests. Canceling a queued check returns the task to its prior review or accepted state with its captured candidate. Recovery can restore a proven committed Duke checkpoint without committing partial workspace edits or rerunning checks. An unproven workspace HEAD requires manual Git inspection; older captures interrupted before their durable ref was created may need this inspection too.
- Settled tasks can be archived. You may explicitly remove an archived, clean task worktree. Changed, untracked or ignored files block removal. Captured candidate refs and evidence remain available afterward.
- A data directory belongs to one running Duke process. Stop that process before starting another against the same directory.

The private state directory is `~/Library/Application Support/Hypertrial/data` when installed, and `duke/.dev/data` in development. It contains the SQLite task store, task worktrees, Mentat evidence and exports. Back up the directory together with connected repositories if you need to retain the work. Candidate refs live in the connected repository under `refs/duke/tasks/`.

## Configuration

An installed pair reads one settings file, `~/Library/Application Support/Hypertrial/config.json`, which must be a regular file owned by you with no group or other access. It has exactly these keys:

| Key | Purpose |
| --- | --- |
| `schemaVersion` | Must be `1`. |
| `pairSha` | The installed commit; Duke runs from `env/<pairSha>`. |
| `port` | Loopback service port; `4310` by default. |

Duke reads the file when the server starts, so a change takes effect after the server stops at logout.

## Checks

Run `make help` for the Makefile targets that wrap these commands.

```sh
pnpm typecheck
pnpm test
pnpm exec playwright install chromium
pnpm test:e2e
pnpm build
```

`sh scripts/verify` runs the complete Duke gate. Browser tests use controlled protocol fixtures. Set `DUKE_TEST_PORT` to a free port when the development server is already running. Browser tests do not spend model credits. Real integration checks are separate:

```sh
pnpm smoke
# Uses the signed-in Codex account and spends model credits; requires Terra availability.
pnpm smoke:live
```

The Docker integration test (`tests/unit/mentat-integration.test.ts`) runs only with `DUKE_DOCKER_TESTS=1`, as root `scripts/verify-docker` sets it.

The smoke uses a disposable repository. It preserves its state path in the output for inspection. `--resume-data <directory>` reuses a preserved coding candidate and verifies it with the selected runner before acceptance, without another model request. Mentat's own gates are root `scripts/verify` and `scripts/verify-docker`; Lean proof checks run in the Docker runner and are covered by `scripts/verify-docker`.

## v0.1 boundaries

This is a source-installed, single-user local MVP. It supports Codex and existing committed verification contracts. It does not author specifications, discover unrelated native sessions, or provide remote/mobile access. Autonomy sessions can publish pull requests and merge them, only under the merge policy pinned when the repository is initialized. Evidence, eligibility, freshness and acceptance are separate states; an old acceptance remains historical when verification authority changes.

See [the product contract](docs/v0.1.md), [UI copy rules](docs/v0.1.md#ui-copy), and [the protocol/interface contract](docs/interfaces.md) for product behavior, text conventions, and authority boundaries.

### Autonomy sessions

**Autonomy** runs an autonomous session on a connected repository, with its SCL, IVL and IIL loops, and each job in the Docker runner. Choose **Initialize Autonomy** once per repository. Duke pins the checks, runner image, limits and merge policy, and writes `.mentat/workspace.json`. Commit that file in the repository, outside Duke, then choose **Start Session**. Agents work on branches in the repository and publish pull requests under the pinned merge policy.

**Stop Session** pauses the session. **Resume Session** continues it on the same source and policy. A blocked session names what blocks it: send feedback, then resume, or start a new session. A run keeps going if Duke closes. Reopening Duke reattaches to it, with its log and jobs.

The session's records are read from Mentat, 25 per page, and the view shows the revision it read. Autonomy is driven through the bridge, not through a separately launched Mentat server. See the [interface guide](docs/interfaces.md#autonomy-sessions-m9).
