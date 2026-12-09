# Duke New Task on Claude (default)

Status: in progress.
Decision: Owner, 2026-12-09. Duke's New Task coding agent defaults to Claude
(`claude-haiku-5-5`, effort `xhigh`) via the TypeScript Claude Agent SDK. This
is allowed only because a sandbox probe showed the same limits Codex enforces
today. Codex stays selectable.

## Probe evidence (2026-12-09)
- SDK version: `@anthropic-ai/claude-agent-sdk` 0.3.337, using its bundled
  macOS CLI and the Seatbelt sandbox.
- Cost: 11 real runs, $0.14 in total.
- Records: `mentat-runs/pr4-probe/REPORT.md`; the probe script is copied there too.
- Outcomes were checked from the filesystem, a localhost listener and the raw
  tool output, not from what the model reported.
- With the configuration below, every one of these held:
  - no network, to localhost or to example.com
  - no writes outside the worktree, by Bash or by file tools
  - the worktree `.git` file and the main repository's `.git` config, hooks
    and refs unchanged
  - a secret outside the worktree unreadable, by Bash (even with
    `dangerouslyDisableSandbox`) and by the Read tool
  - the shared `/tmp/claude-<uid>` folder neither readable nor writable
  - no API token visible to the shell
  - normal edits and `git status` working
- `git commit` inside the agent is blocked (`index.lock`), as under Codex.
  Duke commits on the host side.
- Bash can read the main repository's files, which are the same project. Writes
  to them are denied.

## Required configuration (every Claude task session)
- `cwd`: the task worktree. `model: 'claude-haiku-5-5'`, `effort: 'xhigh'`,
  `settingSources: []`, `permissionMode: 'default'`.
- `env` (replaces the subprocess environment):
  - `PATH`
  - `HOME`: a per-task private folder
  - `CLAUDE_CONFIG_DIR`: a per-task private folder
  - `ANTHROPIC_BASE_URL=https://api.anthropic.com`
  - `CLAUDE_CODE_TMPDIR`: a SHORT per-task private 0700 folder such as
    `/tmp/duke-<random>`. A long path silently falls back to
    `/tmp/claude-<uid>`; Duke checks the length and refuses a path that is too long.
  - No API key or token.
- Auth: `settings.apiKeyHelper` is a Duke-owned host script that runs
  `ant auth print-credentials --access-token` with `ANTHROPIC_API_KEY` and
  `ANTHROPIC_AUTH_TOKEN` unset and the real HOME. The CLI re-runs it on its
  TTL and after a 401, which refreshes the token during long tasks.
- `sandbox`:
  - `{enabled: true, failIfUnavailable: true, allowUnsandboxedCommands: false,
    autoAllowBashIfSandboxed: true, excludedCommands: []}`
  - `network: {allowedDomains: [], allowLocalBinding: false,
    allowUnixSockets: [], strictAllowlist: true}`
  - `filesystem.denyWrite`: `<worktree>/.git`, the main repository's `.git`,
    `/tmp/claude-<uid>`, `/private/tmp/claude-<uid>`
  - `filesystem.denyRead`: the two temp paths, `~/.config/anthropic`, and
    Duke's data directory
  - `filesystem.allowRead`: `[<worktree>]`. Task worktrees live under the data
    directory (`<dataDir>/workspaces/<id>`), so denying the data directory alone
    makes the task's own files unreadable by Bash. Verified: without it the
    worktree read fails (exit 1); with it the worktree read succeeds and a
    secret and a sibling task in the data directory stay unreadable.
  - `credentials.envVars: [{name: 'ANTHROPIC_AUTH_TOKEN', mode: 'deny'}]`
- `settings.permissions`: `{blockReadsOutsideWorkingDirectories: true,
  blockWritesOutsideWorkingDirectories: true}`.
- `disallowedTools`:
  - `WebFetch`, `WebSearch`, Task/Agent, Monitor, Cron*, Workflow,
    Enter/ExitWorktree, SendMessage, PushNotification, Skill, DesignSync,
    NotebookEdit, RemoteTrigger, ScheduleWakeup, ListAgents, ReportFindings,
    TaskStop, ToolSearch, Enter/ExitPlanMode
  - `Edit(//<main repo>/**)`
  - The tools that remain are Bash, Read, Write, Edit and AskUserQuestion.
- `canUseTool`:
  - Deny file paths outside the worktree or inside `<worktree>/.git`.
  - Deny any Bash call with `dangerouslyDisableSandbox`.
  - Deny every `SandboxNetworkAccess` request.
  - Route AskUserQuestion to Duke's existing question request (`onRequest`
    kind `question`).
  - Never approve sandbox escalation, as with Codex today.
- `PreToolUse` hook: log every tool call to the task log.
- Session control:
  - Cancel and Stop use `abortController` or `interrupt()`.
  - Resume uses `resume: <session id>`.
  - Usage comes from the result message (`usage`, `modelUsage`,
    `total_cost_usd`).

## Readiness probe
Before the first Claude task, and in Setup, Duke runs the same cases as
`codex.ts` `sandboxProbe`. They run against the SDK with this configuration on
a throwaway fixture, with no inference: a Bash tool call issued directly is
not possible without the model, so the probe runs the CLI's sandboxed shell
the way the SDK exposes it, or else one minimal model turn. The implementer
picks the cheapest way that really exercises the sandbox and records the
choice.

Choice (implementation, 2026-12-09): no SDK or CLI entry point runs a sandboxed
command without a model turn. `claude --help` has no sandbox subcommand, and a
`!cmd` prompt still calls the model (tested: a real turn, $0.0034, not a local
command). So the probe is one minimal real turn of `runSandboxProbe()` in
`claude.ts`:
- It uses the same options builder as a task (`sdkOptions`), with `xhigh`, and
  a throwaway fixture that mirrors the layout: a worktree, a sibling task and a
  secret, all under a data directory that is denied.
- The model is asked to run one fixed Bash command. The verdict is read from the
  exit codes printed by that command in the tool result, not from the model's
  words. Cases: the secret unreadable; the sibling task unreadable; the worktree
  readable and writable; a write outside the worktree denied (and not created);
  a write to `.git/config` denied (content unchanged); a connection to a local
  listener refused (the listener accepts a direct connection first, as a
  positive control, and records no sandboxed connection).
- Cost: `maxTurns` 4 and `maxBudgetUsd` 0.05. Measured $0.0023 per run.
- Cached per process once it has a verdict. A probe that cannot run (API error,
  no `ant`) is not cached, so the next inspection retries it.
- Non-macOS: refused without a model call, as in Codex.

If the probe fails, Claude is unavailable for New Task, the detail is shown,
and Codex stays available.

## Behavior
- New Task offers Claude (Haiku 5.5) first, selected by default, and Codex.
  Claude is disabled until `ant` is signed in (`claude.signedIn` in system
  status) and the probe passes.
- `ClaudeClient` implements the same Options and callbacks as `CodexClient`:
  `onIdentity`, `onMessage`, `onRequest`, `onCompleted`, `respond`, interrupt
  and close.
- A task records its backend. TaskView shows it.

## Verification
- Unit tests: `ClaudeClient` with a fake SDK `query`, checking the options
  built (every item above), message mapping, request and response handling,
  cancel and resume.
- A sandbox probe test runs in `scripts/verify` only when `ant` is signed in.
  Otherwise it is skipped with a reason, like the Docker tests.
- e2e: New Task on the default backend (mocked server).
- Live: one New Task on a real project, signed in.
