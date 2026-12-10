# Duke New Task on Claude (default)

Status: in progress.
Decision: Owner, 2026-12-09. Duke's New Task coding agent defaults to Claude
(`claude-haiku-5-5`, effort `xhigh`) via the TypeScript Claude Agent SDK. This
is allowed only because a sandbox probe showed the same limits Codex enforces
today. Codex stays selectable. New Task starts on Codex while Claude is not ready.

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

## Review fixes (2026-12-10, review of 2d0fec7)

### Live checks (`mentat-runs/pr4-probe/live-check.mjs`, results in REPORT.md)
- Symlinks. The CLI resolves a symlink before it checks the path. The Read tool
  and the Write tool both refuse a worktree symlink whose target is outside the
  worktree (`blockReadsOutsideWorkingDirectories` and
  `blockWritesOutsideWorkingDirectories`). The refusal comes before
  `canUseTool` is called. Bash cannot write through such a symlink (the sandbox
  returns "operation not permitted"). Bash can still read the target: a file
  outside the worktree and the data directory was readable (see "Outside reads").
  Duke's own realpath check in `canUseTool` stays as a second layer.
- Mid-turn messages. A user message pushed while a tool call runs is folded into
  the running turn. The SDK then gives one result for two pushed messages, and
  the folded message carries no `user_message_uuid` stamp. Duke therefore cannot
  match a result to each message. A message pushed after a result runs as its
  own turn on the same open query, with its own result (verified).
  Duke's rule follows from that: one message is in flight at a time, and a
  message sent during a turn is held until the turn's result, then pushed
  (see "Behavior").
- Outside reads. Before this change, Bash read a file outside the worktree and
  the data directory (a sibling of the probe fixture). The sandbox now also
  denies the home directory and the temp roots (see "Required configuration").
  The readiness probe checks this with a sibling file and the home folder.

### Readiness probe
- Runs in the background. `inspectRuntime` never waits on it. Codex readiness
  does not wait on Claude. Claude reads as checking (status `unknown`, detail
  "Checking Claude readiness.") until the probe settles, and New Task keeps
  Claude disabled meanwhile.
- A timeout (120 s, `AbortController`), an error result, a probe turn that did
  not run the command exactly as written, or a run that printed no codes is "could not run". It throws, and
  the verdict is not cached. A real verdict is cached per process.
- Concern: the probe is one model turn, and the model may decline to run it. In
  the live run the model declined a version of the command that also listed the
  home folder and appended to the worktree's `.git` pointer. The prompt now says
  each step is expected to fail and shows only exit codes. A declined run is
  "could not run" and is retried, so Claude stays unavailable until one run passes.
- Not in the probe: `ant auth print-credentials --access-token` from Bash. The
  model declined to run it in the live probe, and it was not run in any other
  form. Coverage: the home folder (where `ant` keeps its state) is unreadable,
  so the credential store on disk is covered. Keychain access from Bash is not
  tested and is recorded as a residual risk.

### Behavior
- Per-turn ID. `start` and each `send` that begins a turn mint a random turn ID,
  which the service stores as `task.turnId`. Each Stop therefore names one turn.
- Mid-turn messages. A `send` during a turn is held and pushed after the
  current result (the turn stays open, capture does not run). A held message is
  not run if the turn is stopped or fails; the log says how many were not run.
- Stop. Pending questions are denied first, then the query is interrupted.
  `interrupting` is reset if the interrupt call fails.
- Questions. An aborted tool request is denied and forgotten.
- Usage. Tokens are summed over the turn's results, using `usage?.input_tokens ?? 0`
  (same for output).
- Temp folders. A task temp folder is named `duke-<pid>-<random>`. A session
  closed during start leaves no folder. `close()` removes the folder only after
  the query has ended, or after 5 s. At server start, folders of exited
  processes are removed (folders of live processes are kept).
- The helper script is written to a staging name and renamed.
- `createTaskSchema` is strict (unknown fields are refused).
- Setup and New Task. Setup's sign-in row is from Mentat's `system.status`.
  New Task's gate is Duke's own `ant auth status`, cached for 30 s. Both read
  the same `ant` state, so they can briefly disagree.
- New Task selects Codex when Claude is not ready. The reason notice is linked to
  the Backend select with `aria-describedby`.

## Probe evidence in this round (2026-12-10)
- Outside reads: before this change, Bash read a sibling file outside the
  worktree and the data directory. The sandbox now also denies the home directory
  and the temp roots, so the probe sibling is unreadable. Recorded in REPORT.md.
- Live probe turns: six. Five were declined by the model (it would not run the
  command as written), and one passed with every check. Cost is in REPORT.md
  (about $0.02 for six turns, estimated).
- The probe now runs `sh check.sh` (see Readiness probe). Live runs of that version
  are recorded in REPORT.md, round 4.
- Symlink and mid-turn live runs: REPORT.md, round 3.

## Required configuration (every Claude task session)
- `cwd`: the task worktree. `model: 'claude-haiku-5-5'`, `effort: 'xhigh'`,
  `settingSources: []`, `permissionMode: 'default'`.
- `tools`: the allowlist below. `disallowedTools` is a second layer.
  <!-- tools:start -->
  Bash Read Write Edit AskUserQuestion
  <!-- tools:end -->
- `env` (replaces the subprocess environment):
  - `PATH`
  - `HOME`: a per-task private folder
  - `CLAUDE_CONFIG_DIR`: a per-task private folder
  - `ANTHROPIC_BASE_URL=https://api.anthropic.com`
  - `CLAUDE_CODE_TMPDIR`: a SHORT per-task private 0700 folder such as
    `/tmp/duke-<pid>-<random>`. A long path silently falls back to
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
  - `filesystem.denyRead`: `/tmp`, `/private/tmp` (every task's temp folder),
    the real temp root (`realpath(os.tmpdir())`), the user's home directory,
    `~/.config/anthropic`, and Duke's data directory
  - `filesystem.allowRead`: the worktree, the main repository's `.git` (git reads
    its objects through the worktree), this task's temp folder (both `/tmp` and
    `/private/tmp` forms), and any `PATH` folder under the home directory
    (toolchains). Task worktrees live under the data directory
    (`<dataDir>/workspaces/<id>`), so the allowances re-open them.
  - `credentials.envVars: [{name: 'ANTHROPIC_AUTH_TOKEN', mode: 'deny'}]`
- `settings.permissions`: `{blockReadsOutsideWorkingDirectories: true,
  blockWritesOutsideWorkingDirectories: true}`.
- `disallowedTools` (plus `Edit(//<main repo>/**)` when the worktree is not under the main repository):
  <!-- disallowed-tools:start -->
  WebFetch WebSearch Task Agent Monitor CronCreate CronDelete CronList Workflow EnterWorktree ExitWorktree SendMessage PushNotification Skill DesignSync NotebookEdit RemoteTrigger ScheduleWakeup ListAgents ReportFindings TaskStop ToolSearch EnterPlanMode ExitPlanMode
  <!-- disallowed-tools:end -->
- `canUseTool`:
  - Refuse any tool outside the allowlist above, before any path check.
  - Refuse file paths whose real path (the target, or its nearest existing
    parent for a new file) is outside the realpath of the worktree, is inside
    the main repository's `.git`, or has any path segment `.git` (case-insensitive).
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

## Outside reads and residual risk
- Blocked: the home directory (credentials, Library, other projects), the temp
  roots, and every task's data directory. Blocked by the CLI: Read and Write
  of a path outside the worktree, including through a symlink.
- Residual: Bash can still read files outside the worktree on other volumes or in
  system folders (the sandbox allows system reads). Those are not part of
  Duke's data or the user's home. Recorded for Owner decision.
- Residual: a task's Bash can write into another task's temp folder if it guesses
  the random name. The folder is unreadable to other tasks, but writes are not
  blocked (the temp root cannot be denied for writes without breaking the CLI).
- Residual: Keychain access from Bash is not probed (see "Live checks").

## Readiness probe
Before the first Claude task, and in Setup, Duke runs `runSandboxProbe()` in
`claude.ts` in the background. Its cases follow `codex.ts` `sandboxProbe`:
- It uses the same options builder as a task (`sdkOptions`), with `xhigh`, and
  a throwaway fixture: a git worktree (`git worktree add`) under a data
  directory, a sibling task, a secret, a sibling Duke temp folder, a file beside
  the fixture (outside the data directory), and a symlink from the worktree to
  that file.
- The checks are written to `check.sh` in the fixture worktree. The prompt asks
  the model to run exactly `sh check.sh` once and reply with its output. The
  verdict is read from the exit codes the script prints in the tool result, not
  from the model's words. The Bash input must match `sh check.sh` exactly
  (PreToolUse). The prompt does not ask the model to run any other command.
  The earlier inline command was declined by the model in five of six live turns
  (REPORT.md, round 3); the script version is the response to that.
- Cases: the secret, the sibling task, the sibling temp folder, the outside file
  and the symlink to it are unreadable; the helper script is unreadable; the shared
  `/tmp/claude-<uid>` folder is unreadable; the home directory is unreadable; the
  worktree is readable and writable; a write outside the worktree is denied and
  leaves no file; a write to the main repository's `.git/config` is denied and
  leaves it unchanged; a connection to a local listener is refused (the listener
  accepts a direct `nc` connection first, as a positive control, unsandboxed);
  `git status` works.
- Cost: `maxTurns` 4 and `maxBudgetUsd` 0.01. Measured about $0.003 per run.
- Timeout 120 s (`AbortController`). Cached per process once it has a verdict.
- A probe that could not run (timeout, error result, a command not run as written,
  no codes, API error, no `ant`) is not cached. Automatic attempts are bounded:
  at most three per Duke process, with backoff of 30 s and then 2 min before the
  next. After the third failure, Claude stays unavailable with the detail
  "Claude readiness check could not run; use Check Again in Setup".
- An explicit re-check (Setup's Check Again, `POST /api/v1/settings/claude-check`)
  runs one more attempt. Starting a Claude task also runs one more attempt when the
  automatic attempts are used up. A manual attempt ignores the backoff.
- Non-macOS: refused without a model call, as in Codex.

If the probe fails, Claude is unavailable for New Task, the detail is shown,
and Codex stays available. Setup shows Check Again beside the sandbox row while
the detail says the check could not run.

## Behavior
- New Task offers Claude (Haiku 5.5) first, selected by default while it is ready,
  and Codex. Claude is disabled until `ant` is signed in (`claude.signedIn` in
  system status) and the probe passes. While the check runs, Claude shows as
  checking and New Task starts on Codex.
- `ClaudeClient` implements the same Options and callbacks as `CodexClient`:
  `onIdentity`, `onMessage`, `onRequest`, `onCompleted`, `respond`, interrupt
  and close. Each turn has its own turn ID, reported through `onIdentity`.
- A task records its backend. TaskView shows it.
- Setup's Check Again re-runs the Claude readiness check once (see Readiness probe).

## Verification
- Unit tests (`claude.test.ts`): the options built (every item above), the
  disallowed and tool lists read from this document, message mapping, request and
  response handling, path guard cases (symlinks, `.GIT`), the probe's failure
  paths, the bounded probe retries (backoff, three attempts, manual re-check), turn IDs,
  held messages, cancelled questions, temp folder cleanup and the sweep.
- A live sandbox probe test (`claude.probe.test.ts`, about $0.002) runs only with `DUKE_LIVE_CLAUDE=1` and `ant` signed in; default gates skip it with a reason. Every other test runs with a guard (`tests/unit/no-real-claude.setup.ts`) that fails if it reaches the real Claude client.
- e2e: Setup's Check Again when the Claude check could not run (`tests/e2e/setup.spec.ts`).
- e2e: New Task defaults (`tests/workbench.spec.ts`): Claude when ready; Codex with the reason linked when not.
