# Hypertrial 2.0.0 acceptance contract

This contract extends [the build brief](v2-build.md). It supersedes the single-case trial limits in [owner feedback](v2-owner-feedback.md) for the finished product. Existing synthetic histories remain development evidence. Every row below requires independent verification. The baseline is `e4b92cfc` with the engine tree from `4d37c52d`. The release stays on hold.

## In scope

- Complete all 24 mandatory requirements. Use the engineering references below. Keep the agreed product and experiment checks. Record gaps and exclusions for each standard.

- Preserve v1, Duke, the primary checkout, earlier scores and sealed cases. Keep new model spend at $0 and release on hold.

- Use separate authors, reviewers and verifiers. Run one isolated VM job at a time.

- Review every commit, including unchanged trees and green checks. Start with existing Python tests plus structured agent-drafted claims and checks. Validate drafts as untrusted input and run checks in isolation without a paid setup call. Keep intent, weakening, revocation and trusted assumptions with the owner.

- Support cooperative Python and Go targets. State evidence limits and keep unverifiable results incomplete. Run both languages’ queue traces against the same owner-accepted Lean transition function. Keep claim identity, authority, dependencies and evidence separate.

- Complete the versioned JSON CLI and the six local screens. Deliver independently confirmed findings within owner limits, record feedback and prepare personally authorized reports only to a local destination.

- Bound scheduling, recovery and transfers. Exercise clean installation and rollback on Apple Silicon macOS. Prepare the offline evaluation tools separately and freeze the verified candidate before any scored comparison.

**Authority and exclusions.** Follow the advance approvals and [build contract](v2-build.md). Keep CI, agent instructions, protected tests and historical stores unchanged. Rebuild active networks. No live provider requests, private data transfers, set B access, production signatures, external reports, release or enforcement. Keep the dedicated gap cohort, cross-model challenge, distinguishing-power scores, model-upgrade replay and MCP after 2.0.0.

## Engineering references

Use [Hypertrial Standards v1.0.0](https://github.com/hypertrial/standards/tree/v1.0.0) at `e44c167649320672768e64fca5f4fce2982dd09a51a18539b6240d161cfdcd06` for engineering rules and [Hypertrial Handbook v1.0.0](https://github.com/hypertrial/handbook/tree/v1.0.0) at `26e571c7cef0604c3a7c727878901cd51806e7a5` for terminology. Assess all twelve standards. The repository claims only Make. This assessment adds no adoption or conformance claim.

The following checks are project requirements. The current Handbook is a glossary.

- For the product and experiments, require approved claims and acceptance criteria, reproducible setup and checks, a versioned evidence record, an accountable decision, and applicable security, privacy and dependency controls.
- For the product, also require integration and dependency tests, review independent of implementation, operational monitoring and demonstrated recovery.
- Use an assumed specification label for project-written properties. Record the evidence kind, check result, requirement status and operational decision separately. A required check that fails, errors, stays inconclusive or does not run leaves the requirement unsatisfied. Reopen affected claims whenever a pin or an assumption changes.

## Maintainer journey

Use an isolated copy of a public waiting-queue development revision for the first real owner session. Choose a genuine change outside evaluation material. The owner starts from tests and agent drafts without writing a formal model. The scenarios below also guide synthetic tests. Keep the later timed lifecycle gate separate.

| Event | What the maintainer and next agent should see |
| --- | --- |
| Two empty commits | Two distinct reviews, each linked to its actual parent. No check is invented. |
| The full queue raises the right error but grows | The existing test may pass. A scoped size check fails. Show the minimized reproduction only after a fresh rerun, code triage and two qualifying reviews. |
| Two cases compete for one slot | Validate the complete registered set. Show the highest eligible case once, keep deferred details private and reject a second presentation. |
| The owner selects Fix | Record the exact case, reason and time with fresh biometric confirmation. The next agent can read that response. It grants no approval and applies no patch. |
| Repair and source withdrawal | Show the repaired result alongside the old decision. Mark intent unsupported when its source disappears. Restoring wording alone cannot restore authority. |
| An interruption occurs | Show what finished and what remains uncertain. Resume the original run explicitly with matching inputs and reconciled costs. |

**One decision path.** The Rust service owns decisions. `hypertrial-review/1` keeps paths under trusted caller control. `get_guarantees`, `change_impact`, `get_evidence`, `get_trust_graph` and `replay_history` read only through the pinned revision. `challenge_specification`, `propose_amendment` and `request_ruling` expose challenges and proposals. Keep isolated execution explicit and separate from reads.

Change review, decision inbox, claim detail, trusted base, settings and ledger share the same policy. Bind each personal action to the displayed operation, owner, scope, evidence and prior journal tip. Check them again before writing. Reject stale or competing decisions. Test keyboard access, missing evidence, hostile text, cross-site requests and expired sessions.

## Review and owner controls

**Fast review.** Return the first local result within two minutes of intake. Record time to independent confirmation and actual delivery separately. Keep a late or pending item visible on the change without timely delivery credit. The first result cannot stand in for confirmation.

**Deep sweeps.** Check affected claims at every commit. Sweep all claims before release and offer optional nightly scheduling. Keep model use disabled during offline work.

**Signed assessments.** The owner verifies each reviewer’s identity and enrolls their key. Accept two distinct signed assessments, the first using the blind view. Bind each submission to its role, target, revision, evidence, exact view and judgment. Verify independence and blinding separately. A signature cannot establish either fact.

**One allowance across projects.** Start with three presentations per owner each week, resetting Monday at 00:00 UTC. Rank all eligible findings from registered projects together. Prioritize eligible breaks of approved claims, then impact, then a stable tie breaker. Count each committed presentation once, including unanswered items.

**Owner confirmation.** The engine validates the complete registered queue. The owner sees the count, the selected finding and its evidence. The owner confirms that finding alone with fresh biometrics. Keep deferred details private. Revalidate and rerank deferred cases next week, keeping repaired or stale cases in history.

**Settings.** Require a fresh biometric check for changes to the attention allowance, review timing and sweep schedule. Apply allowance changes next week. Keep transfer permissions in an owner-managed file and show them read-only in the UI.

### How one remaining slot works

| Situation | Expected behavior |
| --- | --- |
| Two projects compete | Two of three slots are used. A critical finding in one project outranks a moderate finding of the same category in waiting-queue, even if the owner opened waiting-queue first. |
| Another client acts first | The journal or queue changes during confirmation. Reject the stale write and recalculate. Only one client can spend the final slot. |
| A project cannot be checked | Hold global selection and identify the missing input. Local reviews continue. A partial list cannot establish the highest priority across registered projects. |
| Monday arrives | Apply the scheduled allowance. Check the deferred finding against current evidence and decisions. Retire it if repaired, otherwise rerank it. Hidden cases never count as ignored. |

For each row, record the assigned author, independent reviewer and verifier, test location, exact commit and tree, input and output digests, command, exit, duration, omissions, limitations and owner decision where required. Keep implementation progress separate from acceptance. Reopen dependent results whenever a pin changes.

## Acceptance tests by workstream

### Claim history and provenance

The integrator owns shared contracts. A claim history implementer owns the repository, evidence and lineage changes. Review [current preservation limits](v2-adequacy.md) before treating an unchanged identifier as evidence.

| ID | Test and expected result | Failing control |
| --- | --- | --- |
| V2-001 | Validate every node and edge with independent RFC 8785 vectors. Recreate each sentence byte for byte across upgrades. | Reject malformed numbers, changed ordering that alters meaning, duplicate keys and altered text. Cover Unicode and large identifiers. |
| V2-002 | Trace every claim to a stated source or inference. Exercise a real ruling, exact quoted delegation and withdrawal. | Refuse edited or partial quotes, inference, code citations, missing sources and reuse after revocation. |
| V2-003 | Let the owner rule on intent before execution. Corroborate only when a valid check reaches the subject. | Neither the ruling, existing tests alone nor model agreement can substitute for qualifying execution. |
| V2-004 | An independent stated source may flag a disagreement at its own revision. | An inferred rule cannot accuse its origin. Walk empty revisions and descendants to check attribution. |
| V2-005 | Keep identity through a unique move with preserved meaning. Retain unmatched history. Revoke across descendants. | Hold ambiguous moves, direct weakening and changed imports, definitions, preconditions, domains or assumptions absent proof or owner consent. Restoring text alone cannot restore lost authority. |
| V2-007 | Check that obligations express the claim. Try empty, constant, identity, always reject, abort and altered specifications before approval. | A surviving alternative proposes a gap. A broken control, unsupported shape or unfinished search cannot clear the claim. |
| V2-020 | Audit every record type for actor, method, input pins, attempts and attributable costs. Include model and prompt version where used. | Reject missing required provenance. Distinguish unknown from zero and no model from an unidentified model. |

### Checkers and trust

Separate implementers own Python, Go and Lean paths. The integrator owns the common receipt. The owner accepts the model, harness, mappings and new assumptions. Keep the [native evidence](v2-checker-interface.md) available for replay.

| ID | Test and expected result | Failing control |
| --- | --- | --- |
| V2-009 | Run Lean hygiene before each proof. Pin code, goal, imports and tactics. Check exports with independent replay. | Reject altered goals or code, unknown imports, shortcuts and unapproved axioms. Default to `propext`, `Classical.choice` and `Quot.sound`. |
| V2-010 | Search for a counterexample first. Require subject reach, a feasible witness and a control failing for the predicted reason. | An unreachable subject, absent witness, unrelated error or interrupted control is incomplete. |
| V2-011 | Use one accepted transition function for the Lean theorem and both Python and Go queue traces. Check capacity and unchanged size at or above capacity. | Change the mapping or transition. Require a mismatch or hold. Model success alone cannot certify software. |
| V2-012 | Replay artifact, method, coverage, correspondence and freshness for each backend. Show unreachable code and past observations. | Change a pin, omit a native log or truncate output. Deny current support while preserving history. |
| V2-025 | Trace intent → claim → model → source → executable → deployment. Attach evidence or name the assumption at each link. | Remove one link at a time. Stop the assurance claim at the first gap, even with passing tests. |
| V2-026 | Change a checker, toolchain, axiom, contract or environment. List exactly the dependent results and affected approvals. | Keep unrelated evidence current. Reopen possible weakening and preserve the original decision. |
| V2-027 | Run successful, failing and incomplete Python, Go and Lean jobs through one interface. Add a fixture backend after format freeze. | A new backend must leave IDs, approval rules and schema intact. Reject malformed or unknown evidence versions. |

### Findings and owner decisions

The review implementer owns triage and policy. The interface implementer owns display and interaction. Exercise the [staged confirmation flow](v2-confirmation.md) and [local report sink](v2-publication.md) through the same Rust rules.

| ID | Test and expected result | Failing control |
| --- | --- | --- |
| V2-013 | Route harness, mapping, model and code failures separately. Return model errors for amendment. Advance attributable code failures only. | A disputed cause or plausible accusation on sound code stays held. |
| V2-014 | Minimize setup and trailing steps while preserving the mismatch. Repeat fresh. Verify two independent signed reviews with owner-enrolled keys, first blind, tied to the same reproduction, impact and fix. | Reject stale or forged packets, duplicate identities, leakage, changed cause, disagreement or missing fix. |
| V2-015 | Test the two-minute initial result at and beyond the deadline. Record actual confirmation and delivery times separately. Separate Sources Disagree, Behavior Changed and Breaks an Approved Claim. Put gaps in the backlog. | Late, incomplete or pending reviews remain visible. A gap or question cannot become a defect. |
| V2-016 | Exercise blocking eligibility in shadow only. Require an approved break, current personal authority, prior pass, fresh violation, available attention and 20 qualifying answers with zero false blocks and no Not useful in the latest 20. | Remove each prerequisite. Test delegation, revocation during a hold, 19 answers and a negative vote. Never enforce. |
| V2-017 | Verify a personal reproducer check and consent to the exact report, with AI disclosure and rate limit. Write only to the owner’s local sink. | Reject changed bytes, missing consent, duplicate reports, clock rollback and disagreements alone. |
| V2-018 | Count Fix, Not useful and silence separately. Use only acted-on findings that passed hygiene to tune ranking. Require personal reactivation after revision. | Two Not useful votes in 20 do not suspend. Three do. Reactivation cannot restore eligibility or replenish attention. |
| V2-022 | Rank all registered projects together. With three slots, present the highest eligible case and confirm only that item. Revalidate deferred cases next Monday UTC. | Refuse duplicates, stale pins, altered queues and exhausted slots. A rejected write cannot create another presentation. |
| V2-024 | Measure setup, upkeep, latency, retained approvals, misses and actions by category. Audit [#241](https://github.com/hypertrial/hypertrial/pull/241) against independent judgments. | Include ignored findings and failures. A missing denominator stays undefined. Compare disputed labels to actual disputed intent. |

### Scheduling and privacy

The orchestration implementer owns reservations, recovery and scheduling. The model integration implementer owns both provider adapters and transfer records. Use only fixtures and local test endpoints.

| ID | Test and expected result | Failing control |
| --- | --- | --- |
| V2-019 | Review each commit, check affected claims, sweep all claims before release and optionally nightly and prioritize proofs by risk and price. Reconcile attempts and reservations by request ID before explicit resume. | Interrupt before and after dispatch, response, journal append and completion. Exercise competing resumes, corrupted input, unknown bills and exhausted budgets. No duplicate work or blind retry. |
| V2-023 | Match the final encoded bytes to the target, provider, model and permitted sources. Verify both provider paths and every retry with local captures. | Deny an altered byte, quote, summary, schema or tool output before dispatch or charge. Keep denied content out of logs. No live calls. |

## Tests for the agreed owner controls

**Assurance and onboarding.** Apply the project checks below to the product and experiments. Preserve the existing repository adoption claim. Demonstrate an initial review without a provider or custom formal model. Refuse a draft that tries to select host paths, grant authority or run unapproved code. Only cooperative projects qualify for the documented evidence claims.

**Reviewer verification.** Enroll distinct owner-verified keys and support revocation. Test altered packet and view digests, swapped roles, reused submissions, the same reviewer under two names, a revoked key and a changed target or revision. Keep historical signatures verifiable and hold affected current findings for review. Record how the first reviewer was isolated from earlier judgments. Use test keys only for synthetic cases.

**Queue completeness.** Register two independent projects with different state directories. Reconcile each inventory with its pinned current evidence, including any held cases. Reverse arrival order, omit the strongest case from a supplied list and change a target during selection. Reject a partial or stale snapshot. Confirm that the owner prompt contains no hidden details or statement that the owner reviewed hidden cases.

**Weekly policy.** Preserve earlier receipts under their original limit. Do not combine conflicting legacy histories or silently reset usage. Carry verified current-week usage into the shared journal once, or hold the transition when it cannot be reconciled. Test a change from three to one effective next Monday, including rollback, a restart, concurrent presentations and a week change during confirmation.

**Deferred findings.** Revalidate evidence, support, signatures and ranking next week. Retire fixed or stale cases, retain the history and distinguish unseen from shown but unanswered. Verify that a priority change can reverse the order. A potential block consumes an ordinary slot.

**Settings and latency.** Test biometric confirmation, cancellation, a stale policy and conflicting UI actions for each editable setting. Verify read-only transfer policy. Measure change intake, first result, confirmation and delivery separately. A fast placeholder cannot earn timely delivery credit. Optional nightly jobs respect caps, privacy and the single VM limit.

## Candidate verification

1. On a clean Apple Silicon Mac, verify the existing Colima profile, pinned images, Rust `1.100.1`, locked Python, Node 24, pnpm `10.29.3` and browser dependencies. Run target code only in the approved VM. Never change its security settings. Use test signing material only.

2. Exercise installation, signed activation, interrupted upgrade, rollback and removal on disposable copies. Reject invalid signatures, unsupported versions, path collisions, altered histories and invented resume or approval state. Confirm reference and candidate binaries read their intended histories. Rebuild active networks separately.

3. Use [the required project checks](https://github.com/hypertrial/hypertrial/blob/4d37c52d/PROJECT_AGENT.md), `make check`, `scripts/verify`, `scripts/verify-docker` when applicable, `cd ui && pnpm check`, hosted PR checks and all applicable opt-in Python, Go, Lean, history and browser trials. Keep protected commands and unique checks intact. Isolate VM use, including Docker tests. Record all skips, ignores and unavailable checks. Give them no acceptance credit.

4. Use a real public waiting-queue change outside evaluation inputs. Onboard with the repository’s native pytest case plus typed agent-drafted claims and checks. Exercise unittest separately on synthetic targets. Exercise signed independent reviews, a personal ruling, delegation and withdrawal, resume, a broken control and a later agent. Compare CLI, JSON and UI outcomes. Verify the real owner and device separately from test callbacks.

5. Keep an exact manifest of source, build features, toolchains, locks, images, dependencies, schema, signatures, artifact digests, logs, results, limitations and rollback. Recheck the merged tree. A material fix requires new verification, a fresh digest and a decision on which comparisons need new cases.

## Single-maintainer review on macOS

This refinement applies to ordinary review on the owner's MacBook. The signed workflow and its authority checks remain mandatory for the shared inbox, independent confirmation and any higher-authority outcome.

- Keep an observed change separate from a **reproduced local finding**. A local finding requires an evidence-bound fresh reproduction, passing witness, valid negative control, attributable code mismatch and a separate agent assessment declaring a distinct reviewer session. Display independence as declared and unverified. Missing, stale, swapped, disputed, incomplete or malformed material cannot qualify.
- Show reproduced local findings in a separate current-review section and expose them to the next agent. They trigger no notification, consume no weekly allowance and grant no owner approval, inbox eligibility, publication, blocking or independent-confirmation credit. A signed finding must follow the existing independent path.
- Discover only the current Git checkout, its exact stored head and a designated private case directory. Never scan siblings. Use the private state directory's sibling named `<state-name>.hypertrial-cases`, then `TARGET/REVISION/` with one private directory per case. Require a safe canonical path outside source and state. Refuse aliases, stale pins, incomplete inventories and ambiguous matches.
- Require fresh owner opt-in before a project can contribute to the global inbox. Later refresh of the same opted-in state, target and checkout can reuse that narrow permission after revalidation. A new identity, relocated checkout or different owner requires fresh authorization. Keep all other biometric checks, storage, runner settings, coverage requirements and release holds unchanged.
- Verify with a synthetic fresh case, an altered packet, an identical author and assessor session, a stale revision, non-code causes, missing controls and unsigned attempts to enter the shared queue. Test opt-in, cancellation, repeat refresh, changed paths and ambiguous or partial discovery. Check the same local-only label and evidence limits in CLI, API and browser. Personal owner rehearsal stays deferred.
