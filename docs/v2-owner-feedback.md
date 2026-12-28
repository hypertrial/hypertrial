# Owner Feedback and Continuous Review

## Single-user acceptance checks

- Rechecking one commit may replace its report. Only verifiable evidence of the exact previously committed report and the matching successor can distinguish this history from an interrupted write. Keep both report files. Hold on unknown, damaged or ambiguous history. Test normal replacement, interruption and unrelated orphan evidence.
- The owner can suspend a project from its registered inventory even after losing its checkout. Confirm the exact change biometrically. Require fresh opt-in before reactivation. Preserve prior decisions, receipts and weekly usage. Rank every active project. Test cancellation, stale input, restart and reactivation across projects.
- In a limited read, keep verified evidence available when timing validation fails. Show an explicit warning and grant no timing credit. Keep strict requests, writes and signed delivery strict.
- A pending signature can hide its own verified occurrence while distinct local findings remain visible with an incomplete-list warning. Hold the list on uncertain scope or duplication. Keep assessments and signed selection strict. Show a bounded verified difference and a link to the claim. Test distinct and colliding occurrences, missing evidence and the UI warnings.
- Reuse a single verified source snapshot and one locked journal read within a summary. Keep agent and personal responses separate. Recheck mutable inputs after confirmation. Exercise multi-case reads, damaged state and stale requests. Retain the existing API operations and keep all reuse request-local.

## Review on one Mac

The coding agent reads `get_guarantees` at the pinned revision. An observation records what ran. A **reproduced local finding** adds a qualified fresh rerun and a separate agent assessment. The change review shows these findings even when the owner has never enrolled a reviewer or joined the shared inbox. The next agent sees the same `data.local_findings` projection. Each local finding links to its claim. When supported by the verified mismatch, `difference` contains bounded expected and observed values. A pending first submission receives no credit. If its packet uniquely identifies a distinct current occurrence, the read omits that occurrence and sets `data.local_findings_incomplete`. An ambiguous or damaged inventory sets `data.local_findings_held` and withholds the list. Neither outcome relaxes assessment or signing checks.

If private feedback or settings are unavailable, the UI requests `get_guarantees` with `allow_held_feedback` set to true. This read-only option returns `data.feedback_held` and omits the unavailable personal data. An invalid sweep timing record sets `data.timing_held` on this limited read. Current timing and current delivery credit are withheld. Earlier receipts remain intact. Missing timing on a review without a sweep is normal. Strict requests still report an error for invalid records. Agents may also opt into this limited read. Never describe a hold as a clean review.

The agent prepares a private directory beside the canonical state root. For a state named `queue-state`, use `queue-state.hypertrial-cases/TARGET/REVISION/`. Give each directory owner-only permissions (0700). Automatic discovery requires this directory even if it is empty. The command reads only the named target and revision, with up to 256 case directories. Use a new child directory for each reproduction. A link, permission error, changed pin or malformed assessment holds local evidence. Protect the case directory and keep it outside the checkout and store. A missing designated directory holds automatic discovery and shared presentation until the correct private inventory is restored.

The agent supplies the revision, network and case arguments. Append `--review-dir CASE_DIRECTORY` to the [reproduction command](v2-confirmation.md) to create the evidence. A separate assessing session checks the packet and supplies a JSON object on standard input to `hypertrial review-stage assess-local CASE_DIRECTORY CASE_SHA256 STATE TARGET REVISION NETWORK --repo PATH`. Use the case digest from reproduction and the packet digest from the verified case header.

```json
{
  "format": "hypertrial-local-assessment/1",
  "case": "<case digest>",
  "packet": "<packet digest>",
  "revision": "<full commit>",
  "author_session": "<author session identifier>",
  "reviewer_session": "<distinct assessing session identifier>",
  "verdict": "code_violation",
  "independence_declared": true
}
```

This command accepts an affirmative assessment only. Withhold it on uncertainty or disagreement. Session identity and independence are declared and unverified. Local assessment gives no authority for a personal decision, notification, signed delivery, blocking or external report. A cleared claim on a later revision does not inherit this finding. The two signed assessments below remain necessary for independent confirmation.

## Optional shared inbox

From the reviewed Git checkout, the coding agent runs `hypertrial discover-review OWNER_STATE STATE TARGET`. It locates the current commit, reads its stored network head and validates completed signed cases in the designated directory. Empty or unsigned cases cannot enter the inbox. Incomplete signed pairs hold discovery. The first automatic registration requires owner opt-in. Repeat discovery can refresh that same checkout, owner, target and state without another registration prompt. Manual registration alone does not grant automatic refresh. Switching an identity or moving a checkout requires explicit action. Neither route changes the personal confirmation needed to present or answer a finding.

To stop including a project, run `hypertrial suspend-review OWNER_STATE TARGET` and confirm the registered project with Touch ID. This works even if the checkout is gone. Suspension stops automatic refresh and removes the project from ranking. Running `discover-review` again requires fresh opt-in. Manual registration reactivates a pinned review without authorizing future automatic refresh. The weekly allowance, prior deliveries, decisions and evidence are retained.

Suspension is reversible. The target name stays bound to its state directory. Suspended entries still count toward the 64-project, 256-case and 1 MiB registry limits. Older clients reject registries with suspended projects. Preserve a verified backup before upgrading.

Automatic discovery allows unsigned local findings outside the inbox. Manual registration requires signed cases for every current behavioral failure before presentation. Automatic refresh retains and revalidates exact prior case files when a verified successor network or replacement review supersedes them. A revoked active pair requires a valid replacement for the same occurrence. Missing, altered or partial retained evidence holds refresh.

The agent reviews every commit. Only a verified staged reproduction is eligible for a personal response. Keep the retained case and final digests independent of the case directory. The local owner checks the origin, both identities and actual reviewer independence before attesting. The terminal can import a bounded batch of cases. Refuse a held review, a stale pin, a changed source, a disagreement, an unconfirmed reproducer or an exhausted weekly limit. Never enable blocking or publication.

1. Start with a reviewed network and a confirmed Python regression. Follow the [signed assessment procedure](v2-confirmation.md) with two independently verified reviewers. Keep the registry in a private owner state directory. Retain case and final digests independently.
2. For manual import, run `hypertrial register-review OWNER_STATE STATE TARGET REVISION NETWORK --repo PATH [--case DIRECTORY CASE_SHA256 FINAL_SHA256]...` for the selected project. A pinned snapshot is also supported. Use `hypertrial present OWNER_STATE` to select one finding across the full active inventory. Only the selected finding and the queue commitment are presented for biometric confirmation. A committed presentation consumes attention even if the terminal closes before output.
3. The decision inbox displays presented findings for the pinned review. A personal Fix or Not useful action requires the exact occurrence, feedback tip, decision log, revision, scope, reason, active seconds and fresh biometric confirmation. A response records feedback only. It cannot approve the claim, apply a patch or grant authority to publish
4. A new agent reads feedback from the pinned review and its ancestors through `get_guarantees`. The projection is a history of personal judgments. It neither certifies a later revision nor forwards prior reviewer text to a model

Store canonical receipts in a private directory alongside the local, bounded feedback journal. Commit a receipt first and reference its digest from one append. An unreferenced receipt after interruption is inert. Missing, altered or inconsistent referenced receipts invalidate feedback. The trusted local account protects the files. Reviewer signatures cover assessments. Local feedback integrity still depends on the trusted owner account.

Use disposable synthetic cases and a test-only confirmation callback for regression tests. Check stale requests, duplicates, unsupported findings, budget exhaustion, unanswered cases, altered evidence, held answers and restart. Never provide an authentication switch to a production build. No user action or benchmark success is inferred from these tests.

The decision and orchestration layers exercise multiple ranked findings independently. The integration test copies a synthetic state into a new temporary directory, drives the embedded UI over loopback and reopens the evidence from the following revision. Only a Rust unit test binary can simulate the fixed responses for that copy. A passing test is development evidence only.

Replay checks every attested prior journal digest in sequence. Responses hold a decision read lock from final pin comparison through append. Personal dialogs include the pinned statement, action scope and proposed fix. After a category suspension, the owner may explicitly attest a reviewed change once with `hypertrial reenable-feedback STATE TARGET REVISION NETWORK --repo PATH --category-revision SHA256 FEEDBACK_TIP`. Select `--approved-break-revision` in place of `--category-revision` to re-enable breaks of approved claims. The attestation applies only to the selected category across the entire owner state. It must identify a new reviewed category revision. Re-enabling resets the category's recent history only. It preserves attention already spent, past responses and lifetime metrics.

The owner allowance starts at three findings each week. Weeks begin Monday at 00:00 UTC. A biometric settings change schedules the next week’s limit. Timing and nightly preferences apply immediately. Historical usage remains under its original limit. Refuse a second owner binding, ambiguous legacy histories, stale input or a partial inventory. Refresh a project after advancing its revision. Reopening a presentation revalidates signed evidence for the registered cases. Cases that leave the active inventory do not erase prior journal events.

The registration boundary is the inventory the owner imports. Local files and the owner account are trusted. The engine cannot discover a case never supplied to it, detect wholesale restoration of old trusted state or establish that two people worked independently. Keep the original private state, case files and verification records. Retain previous histories separately on upgrade.

The opt-in `HYPERTRIAL_SYNTHETIC_TWO_CASES` history adds two different regression behaviors, checks and staged review cases to the supported synthetic scenario. After generating the history in the isolated runner and completing `trial_agent_history.py`, the ignored `synthetic_two_case_presentation_respects_attention_limit` test supplies the resulting trial directory via `HYPERTRIAL_SYNTHETIC_TRIAL`. It checks production case validation, impact order, a limit of one, prompt disclosure, and replay. Both reviewers and the owner callback are synthetic and provide no real identity or benchmark evidence.

## Revalidation and recovery

Registration may precede the signed assessments. Manual inventories must account for every behavior-change check before presentation. Automatic inventories must include every current signed case. An unsigned check stays outside the inbox. A held active project, superseded network or unresolved signed judgment stops selection. Register the verified successor after a recheck, including a replacement head on the same revision. A revoked pair can be replaced only after reverifying its retained historical submissions and the new pair. An already presented occurrence still counts once. During a same-commit recheck the store records the old and new network and report digests under the revision’s `history/` directory before moving `HEAD`. Each transition must match a direct predecessor and lead to the current head. Verified superseded reports stay available without holding the inbox. Older clients cannot verify this new directory. No proof is inferred for historical stores. Unknown reports and interrupted changes still hold presentation, even if an automatic refresh records retirement of stale cases with no current candidates. Preserve the evidence and investigate before resuming.

The engine gives priority to eligible breaks of approved claims with a matching earlier pass, then to impact and feedback. A historical ruling by itself cannot qualify. Confirmation time records local import and verification. Delivery time is recorded after writing and flushing the owner terminal. A crash can spend an attention slot without proving delivery. Neither timestamp proves when a reviewer signed or a person read the result.

After an interrupted write, preserve the entire private owner directory and run `hypertrial reconcile-feedback OWNER_STATE`. This checks pending first writes, receipts and the journal under the owner lock. Do not delete a marker or edit a receipt to force recovery. If verification fails, quarantine the affected state and restore an independently verified complete copy. The local protocol cannot detect rollback of the entire directory.
