# Building and evaluating 2.0.0

Build sequence revised on 2026-12-26. This brief supersedes the milestone order of the December 22 plan. Keep its test thresholds and prior results. Freeze v1 at its own interfaces and preserve historical evidence. A single maintainer reviews local Python commits with an agent. Every commit receives an agent review, including commits for which stored checks pass.

## Acceptance matrix

| IDs | Required behavior | Acceptance evidence |
| --- | --- | --- |
| 001–004, 020 | Canonical machine records, regenerated text, sources, inference, provenance, costs. Only execution corroborates. Never judge code from its own inferred behavior | Golden records, negative controls and revision histories |
| 005, 007 | Keep identity only for unique, meaning-preserving matches. Preserve old decisions, suspend applicability on lost support, propagate impact through dependencies. Reject direct or indirect weakening without the owner or preservation evidence. Challenge obligations before approval | Empty commits, moves, renamed and withdrawn sources, replaced assumptions, surviving degenerate implementations |
| 009–012, 025–027 | One checker interface for traces and proofs. Verify counterexamples, failing controls and witnesses. Check Lean hygiene, statement, assumptions and replay against an engineer-accepted shared model. Track artifact, method, coverage, correspondence and freshness | Bounded queue, failing proof, altered statement, invalid controls, tool changes. A model result never implies an implementation proof |
| 013–018 | Triage before confirmation. Minimize and rerun fresh, rank and review twice (first blind). Record owner rulings, feedback and attention limits. Only personally approved current claims with eligible evidence can block | Four-way triage, denial and revocation tests, prior pass, reproduced failure, owner-controlled report sink. No live enforcement |
| 019, 022–024 | Fast and deep checks. Per-target and provider egress allowlists. Bound spend and attention. Keep complete journals and resumable partial work. Record missed bugs, review time and actions | Faults before and after dispatch, budget and outage stops, explicit resume with pinned inputs, no duplicate charges. Hold on uncertain costs |
| Product | Apple Silicon macOS, pinned isolated Python and Go targets, versioned JSON CLI API, local review UI, stable schema | Clean install, migration and rollback, CLI/UI parity, offline package and runner checks. No v1 conversion |

Defer 006, 008, 021, 028 and MCP. Preserve prototype stores as history. Rebuild active networks. The kernel foundations are propext, Classical.choice and Quot.sound. Any additional assumption requires a pinned trusted module and explicit owner approval.

## Order

1. Fix chronological updates, freshness and interruption handling. Prove these with fake ports, explicit failure assertions and fresh state.
2. Exercise Go and Lean on development inputs before freezing records. Run target code only in the isolated runner. Keep provider requests disabled for offline tests.
3. Complete lifecycle, adapters, local UI and API. Surface current, incomplete and historical evidence separately. Agents can draft rulings and propose amendments. A revocable delegated approval may only quote documentation and never grants blocking authority.
4. Verify the integrated candidate locally with make check, applicable Docker and UI checks, independent review and exact revision verification. Record missing checks as incomplete.
5. Only then benchmark. Calibration compares the same continuing agent with and without the tool. Set B remains sealed. No paid calls, private transfers, external reports, release or enforcement authorized. The original Gate 2A miss stands. Standalone saved-check work closed after a 4/8 practice result with no additional detections over the reader.

The owner retains publication and release decisions. Existing proof and model notes are design inputs, not evidence of completed functionality.

## Review protocol 1

The caller selects a state directory, target, exact revision, network digest and snapshot or repository on the command line. No JSON data may select a filesystem path or credential. One request on standard input selects a read or proposal. Responses distinguish stored observations from personal decisions, advisory changes from verified violations and missing evidence from success. A missing pin, source mismatch, changed report, missing control or failed integrity check cannot create an approval.

The owner uses a separate interactive loopback session. A proposal is untrusted text, never a ruling. Bind each mutation to the displayed revision, network, scoped decision log and previous log digest. Keep the decision log separate from historical engine records. In this first implementation only the exact reviewed revision and network display an active personal decision. Earlier decisions are historical until support is verified. No report may trigger live enforcement. Test against a synthetic store, stale pins, concurrent decisions and malformed requests.

### Effective approval

The decision log records personal acts. Display a prior act separately from the currently effective approval. An incomplete review, changed predecessor, lost citation or invalid result suspends applicability. Revocation stays available during the hold. A subsequent complete review can restore eligibility only for the same pinned evidence. Test case sequences include approval, temporary hold, recovery and revocation under a hold.

The terminal and browser link authorize access to the local review. They cannot authorize a personal decision. Require a fresh macOS biometric confirmation naming the operation, target, revision, claim and network for each personal action. No cached authorization, password substitute or test bypass in production. Fail closed on other platforms, lack of enrollment, refusal and timeout. Run real authentication only in an owner-initiated session. A trusted owner protects the installed build and local evidence from direct modification. This control does not defend against compromise of that operating system account.

## Live request authorization

An owner-controlled allowlist binds a target, provider and model to a set of exact encoded request body digests. No policy, empty policy, mismatched scope, unlisted body or disallowed declared source means no send. Check the final provider bytes before spending and before dispatch. This includes instructions, generated summaries and structured schemas. Retries may only reuse the same allowed bytes. No target code has access to the owner state directory. Denials must not copy the proposed text into diagnostics or transfer logs. The existing offline comparison reader stays separate and is not authorized by this policy.

This conservative initial policy can stop after every newly generated prompt. No blanket permission to send future derived text is implied. Test refusal before credential access, mismatched provider or target, altered free text and source bytes, and identical replay with an in-process or loopback provider only.

## Shadow review decisions

Assess confirmed failures in a pure decision module before any delivery adapter can use them. Keep triage separate from confirmation. Only a code failure with a qualifying witness and control, fresh matching minimized rerun, independent reviews in order and a fix can enter the ranked queue. Model, mapping and harness problems return to their respective maintainers. A gap goes to the backlog. An unresolved case stays held. Evaluate the same attention limit for every candidate, with eligible breaks first. Nothing in this module posts or enforces a result.

Keep an ordered history per category. Count unanswered reports separately. Only confirmed reports with feedback affect ranking. Disable a category when more than one in ten of its last twenty answered items were not useful. Leave it off until an explicit owner action. Require a full window with no negative answers before a category can suggest blocking. A category cannot regain blocking immediately after an owner reset. Use property tests for budget, provenance, triage, historical pass and control invariants.

## Isolated proof trial

Use one fixed queue-size transition in Lean for the universal capacity theorem and for each step of a short observed size trace. The development model is a fixture. No proof authorizes a claim about deployed software. State the theorem and authorize the model by content digest before checking. A proof may fill only the proof hole. For this trial accept a finite tactic vocabulary. Reject changed definitions, extra declarations and unknown tactics before elaboration.

Reproduce the v1 Lean parser, exporter, axiom audit and comparator boundary in the v2 runner. Each step runs in a fresh container using one pinned local image ID, no target checkout, a bounded scratch area and separate input files. Hash every artifact and the checker policy. Require both exports to replay in the independent Lean checker, the comparison to succeed, and model traces to check. A false capacity assertion on a deliberately altered full-queue transition must fail for the expected reason. A satisfying full-queue witness must succeed. Any missing tool, truncated output, timeout, failed control or unsupported tactic yields no proof. Exercise positive and negative trials with fake and real runners separately. Retain the limitations until the model has an owner's acceptance.

### Owner confirmation and feedback

The system dialog displays the canonical decision, including the full claim, owner attribution, reason and current evidence pins, with an explicit Cancel default. Confirm the same payload digest with a fresh biometric check. Re-read the ledger version before writing. Owner and browser actions use the same handler. Preserve historical claim-level feedback as history only. Withhold new Fix and Not useful actions until each can name an independently confirmed finding. A comment about a claim never trains the ranking.

## Go execution trial

Before accepting a target, exercise the generated Go test overlay against a synthetic module in the isolated VM. Pin the official Linux ARM64 Go toolchain, disable cgo, network resolution, toolchain downloads and workspace discovery, and keep caches confined to scratch. Require a three-step trace with an unexported operation, an error return, a failing control and a reachable witness. Collect elapsed time, scratch use and cgroup memory, and distinguish cold from warm cache behavior. Only a fresh run against a named target can establish its real build time. A synthetic package cannot count toward the 20-fix study.

### Approval across revisions

A new personal approval explicitly covers the same supported meaning on descendant revisions. Preserve the original revision and actor. Never reinterpret a legacy approval as permission to carry. For each parent link require a unique, digest-matched successor, the same claim ID and subject, and identical statement, citations, assumptions, dependency closure, obligations and checks. Re-evaluate current evidence separately. A changed support record, an ambiguous edge or a break in the chain stops carry even if a later version restores the wording. A current hold suspends effectiveness. Reject and revoke override earlier decisions. A revoke on the original revision must affect descendants immediately. Include the relevant parent ledgers in the optimistic concurrency check. Test every boundary with synthetic records. Later support for renames requires independent preservation evidence.

### Reading the trust graph

For each claim, show the links from intent to claim, model, source, executable and deployment in order. Report the first unestablished link. Only an applicable personal decision can establish the first link here. Keep sampled results on a separate path to the artifact actually checked. The current Python graph has no verified model, build or deployment correspondence. Preserve that uncertainty even for a passing source trace. List assumptions, citations, harness and image pins with reverse links to the claims that depend on them. The graph describes a pinned review. It cannot establish what is installed or deployed today.

### Intent rulings and limited delegation

An owner may explicitly approve the intent of a claim before execution corroborates it. Keep this ruling at its exact revision and distinguish it from verified behavior. The earlier Intended behavior and Bug notes remain historical classifications. They never grant approval.

An owner may separately authorize an agent to record a direct quote for a single claim and revision. Require the complete regenerated claim sentence to equal the entire cited passage from a documentation file after trimming boundary whitespace. Reject inference, substring matches, code, test citations, missing sources, unchecked support and stale permissions. Check the statement and the actual excerpt in the independent decision dialog. A delegated decision is revocable, never carries forward and cannot grant personal authority. The same revocation action withdraws an unused delegation. A later owner rejection prevents stale delegation from being reused.
