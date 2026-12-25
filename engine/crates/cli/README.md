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
| `build` | Runs stages S0 to S9 for one revision and package, in a new run or in the run named by `--resume`. `--no-search` skips S7 and S8. |
| `revise` | Applies a change to a base revision that has a network, and runs every check at the changed revision. |
| `check` | Runs every check of the network at one revision, against that revision's own snapshot, and prints the engine report. |
| `report` | Prints the engine report stored for one revision. Read only: no runner, repository, key or model. |

### Flags

`verify --state <dir> --target <name>`

`build --repo <dir> --revision <sha> --package <name> --state <dir> --target <name> --image <id> --model <id> --max-dollars <usd> [--provider anthropic|openai] [--model-mode live|replay] [--credentials keychain|ant] [--ant-profile <name>] [--resume <run>] [--no-search | --max-stub-runs <n>]`

`revise --repo <dir> --package <name> --image <id> --state <dir> --target <name> --base <sha> (--change-dir <dir> | --change-commit <sha>) [--model <id> --max-dollars <usd> [--provider anthropic|openai] [--model-mode live|replay] [--credentials keychain|ant] [--ant-profile <name>] [--max-new-obligations <n>] [--resume <run>] | --no-new-checks]`

`check --repo <dir> --package <name> --image <id> --state <dir> --target <name> --revision <sha>`

`report --state <dir> --target <name> --revision <rev>`

- Flags beyond the spec's section 7 list: `--target` on `build`, and `--repo`, `--package` and `--image` on `check` and
  `revise`. The store needs a target name, and the check runner needs the package and the image.
- Each flag takes exactly one value, and may appear once. An unknown flag is a usage error.
- `--target` is one name of letters, digits, `_`, `.` or `-`, starting with a letter or digit, at most 63 bytes. Any
  other name is a usage error, so a target cannot name a path.
- `report` takes exactly the three flags, each once. `--revision` is checked against the rule `build` and `check` apply: 40
  or 64 lowercase hexadecimal digits. A non-empty `--revision` that does not match is exit 1, as it is for `build` and
  `check`, since `report` has no repository to pin it with. An empty `--revision` is a missing value and is exit 2.
- `--max-dollars` is the budget of a model call, in US dollars: `5`, `0.5` or `0.012345`, at most six fractional digits,
  above zero. `build` takes it. `revise` takes it only with the model flags, for the new-checks step (see below). `check`
  takes no budget and makes no model call.
- `--provider` is `anthropic` (the default) or `openai`. It names the provider the model calls go to, and `--model` must be a
  model of that provider: the price table gives each model its provider. A mismatch, and an OpenAI model with no price, are
  usage errors in every model mode, before anything is written. A Claude model with no price is still found when it is
  called, as before. `openai` takes `--credentials keychain` only, so `--credentials ant` and `--ant-profile` are usage errors
  with it. Its key is read from its own Keychain item, `hypertrial-openai` / `openai`, and the setup is in the model
  README's [OpenAI provider section](../model/README.md#the-openai-provider). An OpenAI call may take up to 930 seconds, so
  its retry deadline is one hour; Claude keeps the default of 1,200 seconds.
- `--model-mode` is `replay` (the default) or `live`.
- `--credentials` is `keychain` or `ant`, and it is required with `--model-mode live`. It has no default, so the operator
  always names the credential. Any other mode refuses it: a usage error. The name follows `--model-mode`, a choice flag,
  and the model crate's `Credential` and the live probe's `HYPERTRIAL_LIVE_PROBE_CREDENTIALS`, so the two stay in step.
- `--ant-profile <name>` names the profile of the `ant` sign-in. It is valid only with `--credentials ant`, and an empty value
  is a usage error. A name that is not valid (1 to 64 letters, digits, `.`, `_` or `-`, not starting with `-`) is exit 1 at
  preflight, not a usage error, as the sign-in refuses it.
- `--resume <run>` names a run such as `run-0001`. A run that does not exist in the target is exit 1. A run of another
  revision or package is exit 2.
- `--no-search` skips the search for useless implementations (S7) and the missing-claim proposals (S8). Sources Disagree
  (S9) still runs. The report shows the search as `off`.
- `--max-stub-runs <n>` caps the stub runs of the search: a whole number above zero. Its default is 1000, which the spec
  does not give. A plan over the cap skips the search whole, and the report shows the planned count and the cap.
- `--no-search` and `--max-stub-runs` cannot be given together: a usage error.
- The search setting is fixed for a run by its first invocation. A resume with another setting (another cap, or
  `--no-search` where the run searched, or the reverse) exits 2, and nothing is written. The message names the setting
  the run started with.
- `revise` takes exactly one of `--change-dir` and `--change-commit`. `--grow` is refused with a usage error: claims for
  added symbols need orphan matching, which is not built.
- `revise` runs the new-checks step (O95 to O97) when it is given the model flags `build` takes: `--model`, `--max-dollars`,
  `--model-mode`, `--credentials` and `--ant-profile`. They are checked as `build` checks them, and a bad combination is a
  usage error. `--no-new-checks` turns the step off, and then the model flags are checked and not used. Without the model
  flags, `revise` prints what it printed before the step existed, and its report has no `new_checks` key.
- The step needs `--model-mode live`, with or without `--resume`. A replay step makes no call, so `revise` with the model
  flags and the default `--model-mode replay` (or any other mode but live) is a usage error (exit 2), before anything is
  written, unless `--no-new-checks` is given. Its message says to add `--model-mode live --credentials keychain` or `ant`,
  or `--no-new-checks`. This holds for a repeat too: a repeat with replay flags is refused rather than answered from the
  stored report, and a repeat with live flags returns the stored report and pays nothing.
- `--max-new-obligations <n>` caps the obligations the step asks for. It is a whole number above zero, and its default is
  40 (O95). It is refused without the model flags, and with `--no-new-checks`.
- `--resume <run>` on `revise` is refused without the model flags, and with `--no-new-checks`. It names the run of a step
  that ended before its commit, by a crash or an unavailable runner. A run that does not exist is exit 1. A run that does
  not belong to this revision's step (a build's run, another revision's run, or a run of another change, cap or package)
  is exit 2, as section 7 of the design says, and the revise writes nothing to the store's revisions or runs. The one
  exception is the target's transfer log: with the live port, that log can be created empty before the refusal, because
  the port is made first.
- The budget of a step is the target's cumulative one, as it is for `build`: the spend in the target's transfer log
  counts against `--max-dollars`, so a step stops at its first call that the budget cannot cover.
- `--change-dir` must be an existing directory. It must not be, contain, or lie inside the state directory or the
  target's scratch directory. Those checks run on resolved paths, before anything is cleared.

## Order of operations

Every command reads its arguments and the repository first (target name, revision, base, change). Only then does it ask
the runner whether it is available. Only after that does a live build look up its credential (the Keychain key, or the
`ant` program on `PATH`), and then it touches the transfer log, the store or the scratch directory. A command refused before the runner gate leaves the store unchanged; a later refusal can leave journaled calls.
`report` has no repository and no runner gate. It checks the target and the revision, then opens the store read-only.
The `--state` of `build`, `revise` and `check` is made absolute once, at argument handling, before any model call (`std::path::absolute`, which resolves no links), so every path derived from it (scratch, work, store, transfer log) is absolute.

A build over a revision that already has a head is refused with exit 1 unless it is the resume of the run that made the
head. The refusal comes before a run is allocated, so nothing is written.

## Outputs and exit codes

| Exit | Meaning | stdout | stderr |
| --- | --- | --- | --- |
| 0 | The command finished. | One JSON object; a build's has `notices`, one `{path, reason}` for each repair its appends made (empty when none). | Fault lines for `revise` and `check`; notice lines for `verify`, and for `build` a notice line for each notice of its run's index or journal, such as a torn last line it removed (`notice build <path>: <reason>`). |
| 1 | The command cannot run: no store for the target, a store held open elsewhere, an I/O, key, `ant` sign-in, log, repository or encoding error, a live build whose `ant` program is not found on `PATH` or whose `--ant-profile` is not a valid name (both at preflight, after the runner gate), a `--resume` run that does not exist, a build over a head it may not replace (`HeadMoved`), a resume that would run a check under another harness or image than the run recorded, a resume of a run whose index has no complete line over an empty journal (`Unstarted`: no call was made, and a new build starts over the revision), a resume of a run that records no environment (`LegacyRun`), a `revise` whose base was checked under another harness or image than this runner's, or whose base records no environment (`ReviseError::Environment`, nothing written; the message says to run `check` on the base first, or to build it in a new state directory when the base has a successor), or a `report` of a revision with no report yet (`NoReport`): no head, or a head whose build has not completed; or a `report` whose non-empty `--revision` is not 40 or 64 lowercase hexadecimal digits. | Nothing, apart from the notice lines of a repair a build made before it failed. | One `error: <message>` line, then those notice lines. |
| 2 | Usage error: a bad or missing argument, a refused target name, a `--state` of `build`, `revise` or `check` that cannot be made absolute (the working directory cannot be read), a `--change-dir` that overlaps the state, `--grow`, a resume with another search setting, a resume that names another provider, model or effort than its run, a provider and model that do not match, a `--resume` of another change, cap, package or revision (or of a run that is not the step's), a `revise` with the model flags in a mode other than live, with or without `--resume`, or a credential flag outside its combination (live mode without `--credentials`, `--credentials` in another mode, `--ant-profile` without `--credentials ant`, or an empty `--ant-profile`). | Nothing. | One `error: <message>` line. |
| 3 | A stop at a model call, which can be resumed: the budget, a call that was refused, failed or not sent, or a reply that is still malformed after its repair. | The build's JSON object, with `report.error` set. | One line: `stopped <stage>: <reason>; resume with --resume <run>`, with ` --model-mode live --credentials keychain|ant[ --ant-profile NAME]` after the run for a live build. After it, for an `ant` sign-in that fails on a call's last attempt (it could not be read, or the API rejected it with 401 or 403), one `cause:` line with the credential error's message or the status, then one `hint:` line that says to run `ant auth login` and gives the same resume flags. A keychain key that the API rejects gets the `cause:` line only. Last, the build's notice lines, if any. |
| 4 | The runner is unavailable, which can be resumed. | Nothing. | See below; a build's notice lines follow the error line. |
| 5 | The store holds a fault: a file that is corrupt, missing, in conflict or a symbolic link, or a counter behind the records it has issued. `verify` reads the whole store and exits 5 for any of these, and for a run index that is not valid: a line that is not a JSON object or that `build --resume` refuses (an unknown kind, a field missing or of the wrong type, a repeated run, stage, check, reply or stub, a check begun twice, a second `complete` entry), an index with entries and no run line, a journal with entries over an index with no run line, a run line that names another run than its directory, and a run manifest that names another revision than its network's. `report` reads only the files on its path, so it exits 5 only for those: a head that names a network that is missing or of another revision; a head whose stored report is missing, or that names no report although a check or a revise made its network; a record or log a build's report needs that is missing; a run manifest that names another revision, network or run, or the complete entry that names the head's network with no manifest digest; a stage log or the run manifest that does not parse or does not hold what the report needs; and, for a head that a build made (one with no stored report), the run indexes, read in run order, each in full, up to and including the run whose complete entry names the head's network (all runs if none does): a fault in any run read is exit 5, such as a line that is not a JSON object; and in the head's run a stage named twice or a stage line that names no stage or no log. A torn last line is skipped, as `verify` skips it. So `verify` can pass a store that `report` refuses. `build --resume` exits 5 for an index line that is not a JSON object, or that its reader cannot read, for an index with entries and no run line, for a journal with entries over an index with no run line, and for a run line that names another run, and leaves the store unchanged, apart from temp files its open sweeps. A torn last line is not a fault for it: the next append removes it, and a resume that appends nothing leaves it in place with no notice. `report` does not read `ids.json` or the journals. | `verify` only, once the store opens: one JSON object with `"ok": false`. | `verify`, once the store opens: `fault verify ...` lines, then `notice verify ...` lines. Other commands, and a `verify` whose store cannot open: one `error: <message>` line, then any notice lines of a build that repaired its run before it failed. |

Exit 4 has three cases:

- At the gate, before anything is written: `error: runner unavailable: <reason>`.
- A `build` that loses the runner after its run started: `error: runner unavailable: <reason>; resume with --resume
  <run>`, with the same live flags as exit 3 for a live build, then the build's notice lines, if any. The checks that finished are in the store. The check or search run that did not finish is run again on
  resume, under the same identifiers, and the resumed build needs no model call for the stages already done.
- A `check` or `revise` that loses the runner before it commits: `error: runner unavailable: <reason>; nothing was
  committed`. No network or head is written. The identifier counters in `ids.json` may still move, because a check's
  result is numbered before the runner is asked. A `revise` whose new-checks step lost the runner after its run started
  names the run and the flags its resume must give: `; resume with --resume <run> --model <id> --max-dollars <usd>
  --max-new-obligations <n> --provider openai --model-mode live --credentials keychain` for an OpenAI run (the
  `--provider openai` is omitted for a Claude run, and the Claude hint is unchanged). A resume must give the same base,
  change, package and `--max-new-obligations` as its run, or it is a usage error (exit 2). Only the budget may differ: the
  provider, model and effort must be the run's (O102), or the resume is refused with exit 2 before anything is written or
  sent. The resume runs the step under the same run identifier.

Exit 3 and exit 4 are both resumable, and they differ in cause: 3 is a stop at a model call (the model refused, the budget
ran out, the call failed, or the call could not be sent), and 4 is the runner. A call-time sign-in failure stays exit 3. The
CLI uses 4 for the runner so that a caller can tell a runner outage from a stop at a model call. The exit codes are decided in section 7 of
the design document (`docs/v2-orchestration.md`).

A stop with exit 3 names its kind in the reason: "the budget stopped a call before it was sent", "a call was refused
before it was sent: <reason>" (the gateway's fixed phrase for a request it refused before the send, such as
"the schema uses a keyword outside the supported subset"; a replay build refuses every call without a reason, so its stop has no `: <reason>`), "call <id> was not sent: its sign-in could not be read", "call <id> was not sent: <phrase>" for a connection that could not be opened on a call's only attempt (the phrase is the transport phrase in the model README's "Transport failures", such as "the connection was refused"), "call <id> was refused by the model", "call <id> failed: <phrase>", "call <id> failed: the budget could not cover a retry" when the retry after a sent attempt was refused by the budget, where the phrase is the gateway's fixed reason for the failure: the transport phrase, "the provider refused the credential", "the provider's rate limit was reached", "the transfer log could not be written" and the others the model crate's `ProviderError::phrase` gives. An answer that reaches the output limit is charged in full. In the checks, obligations, claims and Sources Disagree stages the build goes on: a group of several items or files is split in halves and asked again, a single item is refused with "the answer reached the output limit", and a claims file whose answer is cut off is asked once more with at most 15 claims, and refused by its path if that is cut off too (O87, O99). In Sources Disagree a pair cut off twice, or whose repair is cut off, is not judged and the next pair is asked; when the lost pairs reach the limit (three, or a twentieth of the pairs rounded up if that is more, and no more than the pairs there are), the stop reads "pairs lost to answers cut off at the output limit: <n>" (O106). In the other stages the stop reads "call <id> failed: the answer reached the output limit". A phrase never holds provider text, a host or a key. The same phrase is the `cause` of the failed attempt in the transfer log. The phrase "the budget could not cover a retry of a connection that failed before the send" is the reason of a `not sent` stop whose only attempt was refused a retry by the budget: that attempt failed before its send and was charged nothing, and the cap held one worst case. A call that fails after a send is asked again on resume under a new call id, and the log keeps the failed attempt, so its charge counts against the cap again. A transfer log written by this build holds `response_bytes` on the attempts that read a reply, which a build from before this change refuses, so a run written by this build cannot be resumed or capped by an older one.
or "the repaired reply is still malformed". When a model stage did not complete (checks, obligations, edges and fidelity among them; each model stage keys its requests by prompt version), a stored reply from an earlier prompt version does not replay: a replay of such a run stops at that stage with exit 3. A completed checks stage is restored by its stage name alone, and its prompt version is not compared.

Exit 5 is not limited to `verify`. A command that reads a fault in the store exits 5 with one error line, so a caller can tell a damaged store from a missing one (exit 1).

### Output fields

Each object carries `"format": "hypertrial-cli/1"` and `"command"`, except `version`, which carries only `name` and
`version`.

- `build`: `report`, the engine report of `hypertrial-engine-report/1`, in canonical JSON. Its fields are `format`,
  `run`, `revision`, `network` (`null` when stopped), `environment`, `spent_usd`, `findings`, `suspected`, `identity`,
  `search`, `missing_claims`, `sources_disagree`, `gaps`, `error` and `limits`. `sources_cut_off` is there only when a pair of
  Sources Disagree was lost to answers cut off at the output limit: each entry has its `claims` and its `sources`, and the pair
  is neither a disagreement nor an agreement (O106). Its stderr lines are one for each such pair, and, when any pair of the stage
  was not judged, one with the count of those pairs: the pairs lost to cut-off answers and the pairs refused, each refused pair
  counted once (`pairs of sources-disagree not judged: <n>`). A build stopped at the limit prints its stop line only.
  - `environment` is the environment the build's run recorded (`{harness_sha256, image_id}`), not the runner's, so a
    resume under another runner reports the one that made the results (O35). It is `null` only for a run that recorded
    none, which a build that ran does not have.
  - `identity` is `null` on a build: a build has no previous network to compare with.
  - `search` always has `status`, `formula`, `outcomes`, `survivors`, `cap` and `object`. `status` is `null` for a build stopped before the search, and otherwise `{"status":"off"}`
    under `--no-search`, `{"status":"skipped","planned","cap"}` when the plan is over the cap, or `{"status":"ran","runs"}`.
    `formula` is always set. `outcomes` and `survivors` are empty unless the search ran. `cap` is `null` under
    `--no-search`, and the cap otherwise, skipped runs included. `object` is the digest of the search result when the
    search ran, and `null` otherwise.
  - `gaps` on a build lists each search survivor, as `{claim, implementation, proposed}`: the claim the implementation
    survives, the implementation as `<kind>@<subject>`, and the identifiers of the claims proposed for it. A survivor
    with no accepted proposal has an empty `proposed`.
  - `missing_claims` is `ran`, `off` (under `--no-search`), or `skipped` (the search was over its cap). `sources_disagree`
    is `ran` on a completed build. A revise or a check has neither, so both are `null` there. Section 4 names them.
  - `error` is `null`, or an object with `stage`, `spent` (a decimal string such as `"0.010000"`) and `reason`.
- `revise`: `report`, the engine report of the revision, and beside it `already_applied`, `check_runs`, `downgraded` and
  `faults`. `already_applied` is true when nothing ran and the report was rebuilt from the stored network. It is true for a no-op,
  whose changed snapshot is the base's and whose report names the base revision. It is also true for a revision that
  already had a head from this base. `check_runs` is then 0. `downgraded` lists the claims the status rule
  lapsed. The report's `gaps` are the network's evidence gaps, not the search's survivors. See `check` for their shape.
  `environment` is the runner's when the run checked, and the environment its head recorded for a no-op or an already
  applied change (`null` when that head records none, as a report from before the field does). It is `{harness_sha256,
  image_id}` otherwise (O88). `report` has `unchecked` when a claim could not be checked (O108): each entry has its `claim`,
  `sentence`, `checks`, `obligations` and the `operation`, `change` and `exception` of its cause. It is left out when there are none.
- `check`: `report`, the engine report of the revision (`hypertrial-engine-report/1`), and beside it `check_runs`,
  `check_errors`, `corroborated`, `downgraded`, `missing_sources` and `faults`. The report holds the revision, `network`,
  `environment` (the runner's, `{harness_sha256, image_id}`, which the network is checked under), `spent_usd` (always
  `0.000000`) and `gaps`. Its `run`, `findings`, `suspected`, `identity`, `search`, `missing_claims`,
  `sources_disagree` and `error` are `null` or empty, because a check produces none of them. Its `gaps` are the network's
  evidence gaps, each tagged by `kind`, such as `unreached_symbol` (a symbol of the code that no counting result reaches)
  or `obligation_without_check`. A build's `gaps` are different: they are the search survivors.
- `report`: `report`, the engine report stored for the revision, as the canonical bytes the store returned. It is the
  report of the command that moved the revision's head: a build (read back from its run), a check or a revise. After a
  `check` or a `revise` that moved the head, `report` prints the same canonical bytes as that command's `report`. A
  `revise` that moves no head (a no-op, or one already applied) stores no report, so `report` on its revision prints the
  report the head already names, which can differ from the one the `revise` printed.
  A build that has not completed is exit 1 until a resume completes it. A torn complete entry is also exit 1 until a
  `build --resume` removes the torn line and finishes the run.
- `verify`: `ok`, `faults`, `notices`. Each fault and notice is `{"path", "reason"}`.

`faults` lists the places a revision or check could not read, and the checks that did not run (`check did not run:
<reason>`). A fault line is `fault revise <path>: <reason>` or `fault check <path>: <reason>`. Faults do not change the
exit code of `revise` or `check`, which is 0 when the loop finishes.

### The new-checks step of `revise`

With the model flags, `revise` runs the step after the stored checks. Its engine report carries `new_checks`: the run, the
claims selected, the checks kept with their results at the base and at the changed revision, the obligations dropped and
not expressed, the count not asked and not filled, the claims added, the stages whose reply was malformed after repair
(each stage once), `sources_judged` and `sources_not_judged` (the pairs of Sources Disagree that were judged, and those
whose reply was refused as a whole or in its content, or was lost to answers cut off at the output limit), `sources_cut_off`
(the lost pairs, with their claims and sources, present only when there are some; O106), `no_diff`, `downgraded`, `cost_usd`, and `stopped` when the step stopped. A stop's
`unfinished` counts what it left: the asked obligations of the groups not finished, or the pairs of Sources Disagree not
yet judged. Each pair of Sources Disagree ends in exactly one of judged, not judged, or left by a stop. The rest of the
stdout object is as it is for any revise.

On stderr, a revise prints one line for each question it lists in `suspected` (`question for claims <a> and <b>, in <path> and
<path>: <question>`, O107), whether or not it ran the step. A repeat that returns a stored report prints none of them. A step
prints one line per fact, and a revise without the step prints none of them:

- `new checks <run>: <n> claims selected, <k> checks kept, <d> obligations dropped, <i> not expressible`
- `kept check <check> for obligation <obligation> of claim <claim>`, with ` (a claim added by the new checks)` for a claim the
  step added
- `dropped obligation <obligation>: <why>: <reason>` and `not expressed obligation <obligation>: <reason>`
- `not asked <n> obligations: ...` and `not filled <n> symbols with no claim`, when either is not zero
- `malformed reply after repair: <stage>`, once for each stage
- `not judged, claims <a> and <b>, in <path> and <path>: the answer reached the output limit`, for each pair lost to answers cut
  off, and `pairs of sources-disagree not judged: <n>`, when any pair of the stage was not judged, cut off or refused (O106)
- `cost of the new checks: <usd> dollars`
- `finding behavior changed <claim>: <sentence>` for each finding of the revision, with ` (on a claim added by the new
  checks)` for a finding on an added claim. A finding is a result, and it exits 0, as it does without the step.
- `finding step changed <operation>: <change> at check <check>` for each `step_changed` finding (O108), and
  `claims that could not be checked: <n>`, the number of claims and not of entries, when a claim could not be checked. Both are
  printed by a fresh revise, with or without the step, and neither by a repeat that returns its report. A `step_changed` and an
  unchecked claim are results and exit 0, as a finding does.
- `cause: <message>`, after a stop whose `ant` sign-in the provider refused (401 or 403) or could not read, or a keychain key
  the provider refused: the credential error's message, such as `the API rejected the sign-in (status 401)`. A step prints
  no `hint:` line, since a stop of the step is final, and no hint names a resume that would finish it.
- `the new checks of this revision are not complete: run <run> has no complete entry; finish it with --resume <run> --model <id> --max-dollars <usd> --max-new-obligations <n> --model-mode live --credentials keychain|ant[ --ant-profile <name>]`, when a head made with the step has a run with no complete entry. The values are the operator's to give.
- `stopped <stage>: <reason>; the new checks of this revision are not resumed`, when the step stopped, and again on a
  repeat of the stopped revision.

Model text on stderr, which is the reason of a dropped or not expressed obligation, the sentence of a finding and the
reason of a stop, is escaped so that each line is one fact. A backslash, a control character (such as a newline, a carriage
return, a tab or an escape code) and a Unicode line separator or bidirectional control are written as `\\`, `\n`, `\r`,
`\t` or `\u{..}`. A `build` escapes the reason of its stop line the same way, since that reason is made of the same
call-error text.

Exit codes for the step:

| Case | Exit | What it prints |
|---|---|---|
| The step ran to its end, or stopped | 0 | The stdout object. A stop prints `stopped <stage>: <reason>; the new checks of this revision are not resumed`, and the head is committed as it stopped. |
| A finding from a new check | 0 | The finding in `report.findings`, and its stderr line. |
| A call that the budget stops or that fails | 0 | As above. The step is not resumed: a repeat of the same command returns the stored report, with the stop line on stderr again. |
| A repeat of a committed revision, with the live flags or without the step | 0 | `already_applied: true`, `check_runs: 0`, and no model call. A repeat with the replay flags is refused, exit 2, as a fresh step is. |
| A `revise` with the model flags in a mode other than live, with or without `--resume` | 2 | `error: revise with --model ... add --model-mode live --credentials keychain or ant, or add --no-new-checks`, and nothing written. |
| `--resume` of a run that is not this revision's step, or of another change, cap, package or revision | 2 | `error: revise: cannot resume: ...`, and nothing written to the revisions or runs. |
| `--resume` of a run that does not exist | 1 | `error: no run ...`, and nothing written to the revisions or runs. |
| The runner is unavailable before the commit | 4 | `error: runner unavailable: ...; nothing was committed; resume with --resume <run> --model ... --max-dollars ... --max-new-obligations ... --model-mode live --credentials ...`. The run is resumed with those flags. |

A step that stops is final for its revision in its store. The spec's "Stop, resume and repeat" rule says so, and `--resume`
only finishes a run that ended before its commit. A failed call, a sign-in that the provider refuses or cannot read, and a
lost connection all stop the step, and the revision is committed as it stopped. A repeat says so on stderr, and does not
run the step again. To run the step again on the same change, the store must be new. A better rule for a lost connection
or an expired sign-in is a follow-up, not part of this change. A resume that forgets `--model-mode live` is refused before the
commit, so a replay resume cannot commit the stop of a step that was live.

### Scratch

Exports of revisions and check work directories live in `<state>/scratch/<target>`. Each command removes the target's
scratch when it ends, success or failure, and removes `<state>/scratch` too when the command created it. No output field
reports this.

## Checks and stub runs

Checks run in the Docker runner. Each check receives the claim subjects of the obligations it discharges, and the engine
refuses a counting result that reached none of them. A check that did not run is a fault line, not a result.

The search's stub runs go through the runner's stub method, and their verdicts map one to one to the port's outcomes:
`Survives`, `Killed`, `NotReached` and `NotApplicable`. An adapter error is never a verdict. An unavailable runner is an
unavailable error, which stops the search and the build with exit 4. Any other adapter error is an error for that stub
run, which the search records as an error.

## Model modes and live-mode safeguards

- `replay` (the default) makes no model call. It refuses every call before it is sent, so a build finishes only when
  every model stage is restored from a reply already in the store. A fresh build stops with exit 3 at its first
  unanswered model stage.
- `live` sends calls to the provider over the network. It needs `--model-mode live`, `--credentials`, `--model`, and
  `--max-dollars` above zero. With `--credentials keychain`, the key is read only through the model crate's Keychain source
  (`SecretSource::anthropic_keychain()` for `anthropic`, `SecretSource::openai_keychain()` for `openai`), and the CLI
  passes no other source. The OpenAI key is read by the engine itself, not through `security`, so macOS's Keychain prompt
  asks about this program. The owner is expected to answer it once, with "Always Allow", and a rebuild is expected to ask
  again. The read gives up after 120 seconds. Sign the build first, as the model README's "Signing before 'Always Allow'"
  says, and never click "Always Allow" when the question names `security`. The model README's "Keychain prompt" says what
  this does and does not protect against. With `--credentials ant`, only the `ant`
  program's path is resolved at preflight, on `PATH`, once. The token is not fetched at preflight: the model crate runs
  `ant auth print-credentials --access-token` before each attempt, and the token is sent as the `authorization` header. The
  key is read at preflight, before the store is created, and the `ant` program is looked up there too, so a missing key or
  `ant` leaves nothing behind. The key is read once, at preflight: the preflight returns it, and the port is built from that
  key with no second read, so no Keychain read follows the store's creation.
- A call whose `ant` sign-in cannot be read does not send its last attempt, and that attempt is charged nothing. The
  provider reports it as a credential error, `CredentialUnreadable`, after one or more attempts (each attempt reads the
  sign-in again). When that attempt is the call's first, the adapter maps the call to `ModelCallError::NotSent`, which the
  orchestration journals as `not_sent` with no charge. The stop reads `call <id> was not sent: its sign-in could not be
  read`. The call is asked again under a new identifier on resume, and nothing for it is indexed. When the call has an earlier
  attempt, the adapter maps it to a failed call charged the total over its attempts. That total is zero when no earlier attempt
  was sent, as after a transport failure before the send; the call is still reported as failed. A rate-limited attempt,
  for example, is charged the worst case until the price table confirms that a status costs nothing, so the call's charge
  can be above zero. The transfer log records each attempt's intent and outcome, and the outcome's class is
  `credential_unreadable`. The command prints the credential error's message on a `cause:` line after the stop line, then
  the `hint:` line, which names the run and any profile to resume with. The message and the hint are printed by the
  command, not by the port: the live port stores the failure in a slot that the command reads when the build stops.
- A call that the provider rejects with 401 or 403 was sent, and it is a failed call charged for its attempt. Its stop
  prints a `cause:` line, `the API rejected the sign-in (status N)` for `ant`, followed by the `hint:` line, or
  `the API rejected the key (status N)` for a keychain key, with no hint. The stop stays exit 3.
- A run records its provider, model and effort in its `run` line, as `"model": {"provider", "model", "effort"}`. A resume
  must name the same provider, model and effort. A resume that names another is exit 2, and nothing is written or sent.
  The message names what the run began with. A run from before the field counts as `anthropic`, with the model of the
  journal's last replied call, or with any Claude model when it has none. A finished run returns its stored report
  without this check. The manifest's answer models are not checked against `--model`.
- A run does not store the model mode or the credential, and a resume does not check them. `--resume` must give
  `--model-mode live --credentials keychain|ant` again, with `--ant-profile` if one was named. The stop line and the hint
  name them. An OpenAI run's hints also name `--provider openai`, from the run's own identity, not from the command that
  printed the hint. A Claude hint does not change.
- The budget is the cap on the spend recorded in the target's transfer log, `<state>/transfer-logs/<target>.jsonl`, so
  the spend a target has already recorded counts against `--max-dollars` on every run. Both providers write to that one
  log, so `--max-dollars` is one budget for a target, whichever provider its calls went to. A `BoundExceeded` reply is charged
  its actual cost, which can take the spend past the cap; the budget then refuses later calls. The CLI never calls `Gateway::override_cap`: the cap is the invocation's `--max-dollars`, so a resume with a larger value raises the cumulative cap, unless the log holds a `BoundExceeded` reply: after one, the budget stays exhausted in every later invocation, and only a cap override clears it, which the CLI never makes. The CLI enforces no phase cap: the operator or driver must pass a `--max-dollars` within it. The log sits outside the store,
  because `verify` faults any entry in a target's directory it does not know.
- Durability. A build that creates a new store creates a missing `--state`, and each missing directory above it, with
  `create_dir_durably`, which syncs the parent of each directory it creates. Every live build then syncs, before it opens
  the log: the directory that holds `--state`'s entry (a link's entry is in the link's own parent; for a bare relative name, the
  current directory; for `.` and `..`, the parent of the directory they name, after resolving it); `--state` itself; `state/targets` and
  `state/targets/<target>` (where they exist); and `transfer-logs/`, which it creates with `create_dir_durably`. The open
  then syncs the log's own entry. So the entries on the path to the transfer log are synced before the first billed call,
  whatever an earlier run did. Store entries below `state/targets/<target>`, such as `runs/<id>`, are synced only when the
  store creates them; that is a follow-up. A replay build bills nothing, so it does not do this sync. The guarantee is
  only as strong as the operating system's sync.
- A live build refuses to start a new store while the target's transfer log exists, with exit 1 and nothing written.
  The log charges call identifiers, so a new store cannot reuse them. To start a target over, remove its log.
- The CLI does not print the key, the `ant` token or any request body. It prints the error messages that the model crate
  returns, the status of a rejected sign-in, and its own hint lines, and none of them names a token.
- The price table is `PriceTable::builtin()` from the model crate.
- The allow rule sends only files matching `**/*.md`, `**/*.rst` and `**/*.py`, and record ids with a known kind prefix.
  It checks the form of a record id, not whether the store holds it.

## Offline behaviour

With no network, no Docker and no key, these run:

- `version`, every usage error (exit 2), and `verify` and `report` on a store that is already there. `report` needs no
  runner, key or network.
- Any `build`, `revise` or `check` with the runner unavailable at the gate: exit 4, before any write. This is tested with the fake gate only.

These need Docker, so without it they exit 4 at the gate:

- `build`, `revise` and `check`, once their arguments are accepted. Many errors return
  before the gate, among them what the argument parser rejects (exit 2), an invalid target, model, revision or
  `--change-dir`, and an unknown `--resume` (exit 1). Among those found after it are a resume whose search setting
  differs from the run's (exit 2), which needs the run's record, and a bad `--image`, which is examined only when a check
  runs. Every other `build` needs the runner, including a replay build, because the runner is
  checked before anything is written. Checks run in the runner, so a replay build finishes only from replies already in the
  store, with its checks run in Docker.

With the runner available (tested with the fake gate, and no network), the live `ant` errors run: a missing `ant` or an
invalid `--ant-profile` is exit 1 before anything is written, and a runner that is down is exit 4 before the sign-in is
looked up. A live `ant` call whose sign-in fails on its last attempt is exit 3, with the hint.

These need the Keychain key, or a real `ant` sign-in, and the network, so no test in the default run runs them:

- `build --model-mode live --credentials keychain`, which reads the Keychain.
- `build --model-mode live --credentials ant` against api.anthropic.com. Offline, the loopback stub covers a working sign-in
  and the stand-ins stand in for `ant`; the real API is not reached.

## Test seam

There is no seam in the binary. The shipped `hypertrial` reads no environment variable that replaces a port. The
library's end-to-end tests (`tests/e2e.rs`) call `execute_with` with their own `Environment`: a scripted model from the
orchestration crate's `fake` feature, and a check runner that runs the fixture's guard instead of a container. The
binary's `main` never calls either, and no environment variable selects a test port. The production `ant` lookup does read `PATH`, so the `ant` it finds depends on it. The `ant` sign-in is the same kind of seam:
the fake environment's preflight finds `ant` at an absolute stand-in path through `AntProfile::at`, or reports it missing.
Its `models` builds the live port over a loopback provider (`ClaudeProvider::with_loopback_credential_for_tests`, from the
model crate's `loopback-test` feature, which this crate's dev-dependency enables). The port is built by
`live_port_for_tests`, which exists only with this crate's `test-seam` feature. That feature is enabled only by the crate's
dev-dependency on itself, so the shipped binary and the normal build do not have it. That constructor accepts only
`127.0.0.1`, `::1` or `localhost`, so a test's `ant` call can reach only loopback: a stub the test starts, or a port with no
listener when the test names none. Two unit tests build
the production Anthropic provider through `live_models` in `commands.rs`: one for the `ant` branch and one for the API-key
branch. Each constructs the port and sends nothing. No end-to-end test builds it, and no test in the default run resolves `ant` from `PATH`, so the production lookup,
`AntProfile::on_path`, is not run offline. The stand-in that prints a token is used only with the loopback stub. The stand-ins that print nothing never
reach a request.

The `fake` feature is enabled only by a dev-dependency, so the normal build does not contain the fake ports. Four commands
check this, and each exits 0 when the check passes:

```
! cargo tree -p hypertrial-cli --locked --edges normal -e features | grep -q 'hypertrial-orchestration feature "fake"'
cargo tree -p hypertrial-cli --locked -e features | grep -q 'hypertrial-orchestration feature "fake"'
! cargo tree -p hypertrial-cli --locked --edges normal -e features | grep -q 'hypertrial-model feature "fake"'
cargo tree -p hypertrial-cli --locked -e features | grep -q 'hypertrial-model feature "fake"'
```

The first of each pair shows that the normal dependency graph of the binary does not enable `fake` for that crate. The
second shows that the dev-dependency does, so the first is not vacuous. The `loopback-test` and `test-seam` features are checked the same way, with the count each command prints:

```
cargo tree -p hypertrial-cli --locked --edges normal -e features | grep -c 'hypertrial-model feature "loopback-test"'   # 0
cargo tree -p hypertrial-cli --locked -e features | grep -c 'hypertrial-model feature "loopback-test"'                # 1
cargo tree -p hypertrial-cli --locked --edges normal -e features | grep -c 'hypertrial-cli feature "test-seam"'         # 0
cargo tree -p hypertrial-cli --locked -e features | grep -c 'hypertrial-cli feature "test-seam"'                       # 1
```

The end-to-end tests cover:

- A build that stops at the budget and resumes, then `check` and `verify`.
- A runner outage in the middle of a build: exit 4 with the run to resume on stderr, and a resume that completes with the
  network of an uninterrupted build.
- A runner outage during the search: exit 4, and a resume that completes with the network of an uninterrupted build.
- A weak check, whose empty implementation of enqueue survives: the build's `search.survivors` and `gaps` name it, and the
  report counts one proposed claim. A strong check, which kills every stub, raises no survivor and no gap.
- A resume with another search setting, which exits 2 and leaves the store unchanged.
- A fresh build over an existing head, which exits 1 and leaves the store unchanged.
- A build with `--no-search`: the search and the missing claims are off, and Sources Disagree runs.
- A store whose counter is behind its records: exit 5 for `build --resume`, `check` and `revise`, and nothing written.
- A build that loses a pair of Sources Disagree to cut-off answers, alone and beside a pair refused twice, and one that stops at
  the limit of lost pairs and completes on a resume.
- A `revise` with new checks and a question, and a plain `revise` with a blocked check, whose harness logs the test writes. Each is
  repeated.
- A no-op `revise`, which writes nothing, and a `revise` with a seeded defect, from a directory and from a commit, which
  reports `behavior_changed` findings and downgraded claims.
- A `check` with the runner down, which exits 4 and commits nothing.
- Checks that do not run, as fault lines, and a check whose control passes, which corroborates nothing.
- An unavailable runner at the gate, which exits 4 and leaves the store unchanged; invalid targets and unknown runs, which write
  nothing; a `--change-dir` that overlaps the state, which is refused and clears nothing.
- A live build over an earlier transfer log, which is refused for each credential, and a tampered store, which exits 5 from
  `verify`.
- The credential flags: each combination that is a usage error exits 2 and leaves the store unchanged, and a missing `ant` or an invalid
  `--ant-profile` exits 1 at preflight, before the store.
- A live `ant` build whose stand-in exits non-zero stops at its first call with exit 3. The stop line names the call as not
  sent, with its reason, and the flags a resume must give. The cause and the hint follow it, the charge is zero, the
  stand-in ran once with the named profile, and the stub saw no request.
- A live `ant` build whose stub answers 401: exit 3, the stop line, the cause `the API rejected the sign-in (status 401)`,
  and the hint. The request was sent once and charged. A live keychain build whose stub answers 401 prints the cause
  `the API rejected the key (status 401)` and no hint. A keychain build reads its key once, at preflight, from a fake
  store, before the store exists. A missing key exits 1 and leaves nothing behind.
- A live `ant` build whose first attempt is rate-limited (429) and whose retry's sign-in fails: the stop line, the cause and
  the hint are printed, exit 3, the stub saw one request, and the stand-in ran twice. The charge is the rate-limited attempt's worst
  case, not zero.
- A live `ant` build whose stand-in prints a token: the loopback stub sees `Bearer <token>`, the build gets past its
  first stage, and it stops at obligations, its fourth call, which the stub's reply does not satisfy. A runner that is down with `ant` missing is exit 4, which the gate decides before the sign-in is looked up.
  A live keychain build's stop names `--model-mode live --credentials keychain` for its resume, and a live build that loses
  the runner mid-build names the same flags on its exit 4 line.
- A resume whose index has a complete line that is not JSON: exit 5, and the store is left unchanged. A resume over a torn last
  line of the index: exit 0, with one `notice build runs/run-NNNN/index.jsonl` line, and a `verify` after it has no torn
  notice. `verify` on a run manifest of another revision than its network's, and on an index with a line that is not a JSON
  object, a line that `build --resume` refuses, a stage named twice, a stage line with no log, or a second `complete`
  entry: each exit 5. A resume whose index has no complete line over an empty journal exits 1 and names a new build; over a journal with entries it exits 5. A resume that loses the runner
  after it removed a torn line exits 4, with the notice after the error line.
- `report` after a build, a check and a revise: each stored report is byte-identical (canonical JSON) to the `report` that
  command printed. Also: a build that stopped and was not resumed, a revision with no head (exit 1 until the build is
  resumed); a head whose stored report or network is missing, a head whose network is another revision's, a stage
  log that does not parse, a stage line that names no log, a stage named twice, an index line that is not an object, a
  complete entry with no manifest digest, a run manifest of another revision, network or run, a stage line that names no stage, and a tampered report (each exit 5); a complete entry torn after the head moved (exit 1, nothing written); no
  store, a store held by a writer, and a malformed non-empty `--revision` (exit 1); an empty `--revision` (exit 2). A torn index in another run does not hide a
  healthy revision's report (exit 0). `report` writes nothing, and creates no scratch directory.

The unit tests cover the stub mapping (every verdict, and every adapter error, with only an unavailable runner flagged),
every stub kind's name, every store error's exit code, the argument parser's `--max-stub-runs`, its conflicts and the
credential flags, and the flags of `report`. The credential failure is matched by `credential_failure`, and the live port
stores it only for a call that had one, with a fake provider. The key's preflight is tested through `fake::FakeStore`, which reads
no Keychain: one read, a missing key, a key not in the expected form (never echoed), and an unreadable store. The runner errors in the table are all eight variants of `RunError` at
this version. The binary tests cover `version`, the usage errors, and the live refusals: each is a live build with one
required piece removed or zeroed (the budget, the zero budget, the model or the credential), and each exits 2 with its message.

Stub runs in Docker are not exercised offline: the fixture's runner decides every stub itself. The stub mapping is tested
at the table level only.

## Departures from the spec

- `--max-stub-runs` defaults to 1000. The spec gives no default for the cap.
- `check` prints the engine report as `report`, with its own fields beside it (O70). `build`, `revise` and `report` print
  it too.
- The engine report also carries `missing_claims` and `sources_disagree`, which section 4 names and section 7's list
  omits.

## What is not built

- `--grow` (exit 2): orphan matching for added symbols.

## Needs one supervised live call

Before live mode is used, one supervised call must confirm each of these. None of them is verified offline.

- The structured-output field name in the Anthropic request and reply, as the model crate sends and reads it.
- The streamed reply: that a supervised call completes with a streamed answer and its usage, as the model crate reads them (the request carries `"stream": true`).
- The request-id response header name, as the model crate reads it.
- The model ids, and that `--model` accepts each one.
- The `ant` sign-in: that `ant auth print-credentials --access-token` prints one bare token of the shape the model crate
  accepts. The crate's shape rule is a guess, and no live call has confirmed it.
- The prices in `PriceTable::builtin()`.
- Which provider statuses are unbilled. The CLI charges a refused, failed or not-sent call the cost the gateway records for
  it. A not-sent call is charged 0. So a status wrongly taken as billed or unbilled changes the recorded spend.
