# Hypertrial v1 design

The [review workspace](review-workspace.md) defines the application layout, inspection contracts, preview and acceptance criteria for this workflow.

Hypertrial audits existing software. Duke is its only human interface. Mentat agents (Generators and Discriminators) work with the user throughout an audit. This document is the specification every change is written against. It mirrors the Notion page "Hypertrial v1 Design" and its workflow diagram, plus the implementation decisions taken on 2026-12-11.

## Audit at a glance

1. In Duke, choose a revision of the target repository and set the audit scope.
2. **Specification Convergence Loop (SCL).** Agents draft the Comprehensive Application Specification (CAS). The human reviews and approves the exact CAS version and scope. This is the only required human approval.
3. Agents derive the Formal Atomic Specification (FAS) from the approved CAS. In the **Implementation Verification Loop (IVL)** they check the pinned implementation against those obligations and corroborate bug findings.
4. The human reviews the draft report in Duke, even when it reports no supported bugs, and selects **Mark Review Complete**. Hypertrial then publishes the report in Duke.

`waiting-queue` is the sole v1 audit and evaluation target. The application source stays read-only: audit state never enters the audited repository.

## Workflow

Each node below is one function of the engine. Edge labels are the diagram's.

### Start

`Choose Revision and Scope in Duke` → **Pin Revision and Inventory Evidence** → `SCL Start`.

The inventory lists every tracked file at the pinned commit, classified as code, test, doc or other, with a content digest.

### SCL

| Node | Role | Outcome edges |
|---|---|---|
| Draft / Refine Minimal Hierarchical CAS | Generator | → Qualify CAS |
| Qualify CAS: check scope coverage and gaps | Discriminator | → CAS Qualified Within Scope?; `Unclear intent` → Infer Intent; `Disagreement` → Held, unjudged |
| Challenge Behavioural Claims (only when qualified) | Discriminator | `Weakness` or `Overconstraint` hit → Infer Intent; `No hit` → CAS Qualified Within Scope? |
| CAS Qualified Within Scope? | engine | `Refine CAS` → Draft; `Yes` → Approve CAS in Duke? |
| Infer Intent: gather evidence, record assumptions | Generator | → Intent Supported? |
| Intent Supported? | Discriminator | `Supported; refine CAS` → Draft; `Insufficient evidence` → Held |
| Approve CAS in Duke? | human | `Edit Draft or Use Agent Chat` → Draft (then requalified); `Yes` → Approved CAS |
| Generate / Refine FAS | Generator | → Qualify FAS |
| Independently Qualify FAS: fidelity to CAS | Discriminator | → FAS Qualified?; `Approved CAS deficiency` → Draft CAS Amendment |
| FAS Qualified & Accurate to CAS? | engine | `Refine FAS` → Generate FAS; `Yes` → Qualified FAS |
| Draft CAS Amendment | Generator | → Amendment Ready? |
| Amendment Ready? | Discriminator | `Ready; refine and requalify CAS` → Draft CAS (and the same human approval); `Amendment unqualified` → Held |
| SCL Output → SCL Complete | engine | → IVL Start |

CAS rules:
- The smallest defensible set of distinct claims for the scope, grouped under a few top-level claims. Each behavior has one canonical claim with a stable ID. Shared requirements and dependencies are linked.
- Every claim cites sources and is labelled observation, inference or unknown. Each source also carries its basis: observation (the source states or shows the behaviour), inference (the claim is concluded from it) or unknown.
- A claim of kind observation or inference states behaviour and needs at least one accepted and one forbidden example; a boundary example is optional. Each example is a kind, a starting condition, an action and a result. A claim of kind unknown needs no examples.
- Each claim rests on assumption records, each with an ID, a version, its text, a justification, a scope, what would invalidate it, and the assumptions it depends on. A claim cites them by ID. An assumption keeps its version while its content is unchanged and goes up by one when it changes; an assumption that no claim uses is refused.
- When claims are merged, the mapping of every prior obligation, assumption and known counterexample to the merged claims is kept.
- The coverage map marks every in-scope inventory item as mapped (to claim IDs), unresolved, or out of scope. Specification coverage and verification coverage are tracked separately.
- A hand edit or a chat-proposed edit creates a new CAS version, which must be qualified again before it can be approved.
- Held items are shown at CAS review, ranked: unresolved before resolved, material before not, then by the number of claims each touches (counting the claims that depend on them). Each has a kind (question, weakness, overconstraint or disagreement), its consequence, an example when one helps, the claims it affects and, for a disagreement, its sources. A person resolves each one by editing a claim, or approve with them left as recorded gaps. The approval summary states how many are unresolved and how many of those are material; they do not block approval.
- A qualified CAS is challenged once more. Each behavioural claim is tested for a weakness (an outcome it should forbid that its text and examples allow) and for an overconstraint (a valid alternative its text and examples exclude). A hit goes through the same inference and judgment as an unclear intent: a supported one sends the draft back for refinement, and an unsupported one is held as material. A claim named by a held weakness or overconstraint is not challenged again, and a round infers at most two questions, hits first. Items past that cap, and a hit on a claim the draft does not have, are held unresolved and unjudged, with their kind, consequence, material and example.
- A disagreement between documentation, tests, code or earlier decisions is held with its sources, which must be at least two that the specification can cite. It is not inferred or judged, and a person resolves it. A disagreement with fewer citable sources is dropped with a note.
- An implementation defect alone cannot justify a CAS amendment. The amended claims are every claim whose record differs from the approved version, including a claim that rests on a changed assumption; an amendment with an amended claim that cites no document or test source with observation or inference basis (only code, or only sources of unknown basis) is refused before judgment, since code alone cannot change approved intent. The current CAS stays in force until the amended version is approved. Affected FAS obligations are rederived and requalified before verification resumes.

FAS rules: obligations are atomic, independently assessable, versioned, linked to CAS claim IDs, and carry their assumptions, an evidence standard (behavioral or proof) and a cornerstone flag (reusable invariants, or claims other conclusions depend on).

### IVL

| Node | Role | Outcome edges |
|---|---|---|
| Run the Target's Own Tests (once per audit, only when a native command is given) | trusted runner | stored as a native run, which never holds the audit → Propose Checks |
| Propose Checks and Stateful Traces (start small, cornerstones first) | Generator | `Proposed Checks` → Qualify Checks |
| Independently Qualify Checks: coverage, controls, FAS applicability and, for a proof, its statement, not-weaker and assumptions answers | Discriminator | → Checks Qualified? |
| Checks Qualified? | engine | `Yes` → Run; `Check Needs Revision` → Propose Checks; `Record Gap for This Obligation` → Route |
| Run Qualified Checks | trusted runner / trusted checker | → Propose Findings |
| Propose Findings per FAS Obligation | Generator | `Proposed Findings + Evidence` → Corroborate |
| Critique and Corroborate Findings | Discriminator | → Route |
| Route Evidence Outcomes | engine | `Weak or Changed Check` → Propose Checks; `Run More Qualified Checks` → Run; `Specification Issue` → Return to SCL; `Report Results` → Draft Report |
| Prepare Draft Audit Report | engine | `Draft Report and Replay Evidence` → Human Review in Duke |
| Human Review in Duke | human | `Mark Review Complete` → Publish |
| Publish Reviewed Audit Report in Duke | engine | → IVL Complete, Audit Complete |

Check rules:
- A **trace** is declarative data: entry point, initial state, and ordered steps with inputs and expected observations. The starting conditions are steps too: setup steps establish them and name no obligation. Every step and observation has an ID, and each observation that assesses an obligation names the exact FAS obligation versions it tests. A fixed trusted harness interprets it inside the sandbox against the pinned revision. Agents never write executed code. v1 supports Python targets.
- A trace is qualified only after its declared known-good and known-bad observation sequences are accepted and rejected by the comparator.
- A **proof** (Z3 or Lean) establishes its stated model property within its assumptions. A proof is qualified only when the Discriminator confirms three answers: its statement says what the obligation says, it is not a weaker or unrelated property, and its assumptions are ones the approved claims allow. An unconfirmed answer makes the check a revision, so a proof of `n >= 0 implies n + 1 >= 1` never qualifies for a capacity bound. An implementation claim also needs model-to-code evidence; without it the result is a model result with a gap.
- If a step blocks further execution, completed observations are kept, later steps are marked unattempted and the affected obligations stay open.
- One trace can yield different outcomes for different obligations.
- A finding is reviewed blind first. The first Discriminator sees its obligation and the same runs whichever verdict was proposed: every fresh run of the obligation, except an errored run that a non-errored run of its check superseded, plus the fresh reproduction of a contradiction; each run appears once. It never sees the Generator's proposal, and gives its own verdict: supports, contradicts or open. An errored run, or a run that did not reach a tested step, is not evidence either way. Its verdict counts as positive only when it equals the proposed verdict and passes the engine's check on a positive review (a contradiction's runs show the same mismatch; a supports finding's steps exercise the obligation). Any other answer is a negative critique that says what the reviewer concluded. The second Discriminator sees the proposal, and is asked as before: a bug is corroborated by a reproduction and a second, separate Discriminator that reproduces the behavior or evaluates a concrete witness. Both critiques are stored with the finding, and a blind critique records its own verdict. A finding is corroborated only when both reviews are positive and the blind review assessed the finding's own verdict, and only corroborated mismatches against the approved CAS are bugs.
- A rejected finding is kept in the draft report, with its proposed verdict, its statement, each critique and its runs, so it can be sampled after publication. The report lists the rejected findings on its obligations that are not stale, and depends on them; export carries their critiques and runs into report.json, and the HTML names them under Rejected findings. The HTML also has a Cost by obligation table: each result's cost, the unattributed cost, and the total.
- Passing results count only within their coverage. A result records two coverages: formal coverage, the coverage of the proof checks it replays, and concrete coverage, the coverage of the trace checks it replays. Each is sorted and joined, and is `none` when it replays no check of that kind. Conflicting evidence is preserved.
- A run that errored supports nothing: no finding may cite it as evidence, and its obligations stay open until a later run settles them or they get a gap.
- An audit given a native command (an argv, never a shell string) runs the target's own tests once, in the runner image against the pinned commit, with a fixed limit of 300 seconds. The record is found through its journal event, so a resumed or held audit does not run it again. The record is stored before its event, so a crash between the two runs the command once more. A command that exits zero passes; one that exits non-zero fails; one that cannot complete (cannot start, times out, or the runner fails) is an error with its reason. None of these holds or stops the audit, and the report's summary says which.
- Duke's setup takes the optional test command and sends it only when it is not blank. Duke shows a proof's checked statement beside its obligation with its assumptions, model links and checker, lists a result's limits one by one, and counts its conflicts; a conflicting run opens as a conflict and is not replayed. A replayed proof's assumptions are one of its result's limits.
- Disagreement stays visible. A result lists, as conflicts, its non-stale evidence that disagrees with it: for a supported bug, the runs that pass the obligation and a passing native run; for an established or model result, the runs that mismatch it without being corroborated and the refuted proofs outside its replay. A result never changes its kind because of a conflict. Routing a conflict beyond showing it is not done in v1.
- A z3 script is read as SMT-LIB terms. It asserts exactly one negated property, written `(assert (! (not P) :named negated_property))` with P one term that reaches a declared constant or function directly or through define-fun bodies. That assertion sits at the top of the assertion stack, before the single check-sat. Unsat validates it only when the premises alone are satisfiable, the premises with P asserted are satisfiable, and P does not hold for every model without the premises (a tautology). Otherwise the result is rejected as vacuous.
- A Lean statement must state the obligation and may not be a trivial truth: one with no binders that names no constant the approved source declares is refused. The engine audits an approved statement before any run. Whether a statement states the obligation rests on the Discriminator, and each proof run records that limit.
- A proof-evidence obligation is established only by a validated proof whose every model link is tied: a link is tied by a non-stale trace that passes the obligation, in which the trace constructs the link's class and calls the link's operation on that object before the run's cut. Different links may be tied by different traces. A proof with no link is never tied, and an untied link leaves the result a model result with a gap. Constructing the class alone ties nothing. When a replayed proof names a model and no passing trace exercises it, the result is a model result with a gap, and its limits say the modelled operation was not exercised in the target. A refuted proof is a bug only when a trace reproduces its counterexample; otherwise it is a model result with a gap.
- A corroborated contradiction of a trace is shortened once, with no model call. From the last step to the first, the engine removes each step that the mismatch does not need: the cut step and any step a kept call names as its receiver stay, and a shorter trace must pass the same structural and control checks as a proposed check. Each shorter trace runs once on the same revision and image, and a removal is kept only when the run has the same cut step ID, and the same observation ID with the same observed value and sha256 at that step (the comparison a reproduction makes). At most 8 such runs are made per finding. A kept shorter check and its run are stored with the finding as its smallest reproduction; the original runs stay. A reduced check is a stored check with the original's obligations and qualification, noted as reduced from the original. Each candidate run's timeout is capped by the wall-clock budget left, and the pass stops when less than a second is left. Any failure of the reduction leaves the finding without a smallest reproduction; the corroborated finding is kept. The ledger's evidence of an obligation leaves out smallest reproductions, so no proposal, review, gap or report row counts one of another obligation's evidence; a bug's own replay still names its smallest reproduction.
- A supported finding needs two separate positive reviews: the blind first review, which must give the proposed supports verdict and name the matched steps that exercise the obligation, and a second Discriminator's confirmation that the observed steps exercise it. The engine checks that each named step is a matched step tagged to it.
- The Generator and the Discriminators read a run's observations in the order they ran, up to the last step that tests the obligation. Steps that test it are marked; the others are context that shows the state the trace had reached (at most 40, the nearest). Only marked steps can be cited or named.
- An obligation that two rounds have tried without a settling result gets a gap. A gap verdict on one check gaps only obligations that no other qualified check tests.
- A round takes at most four open obligations, in this order: cornerstones first; then the obligations whose claims have the most claims depending on them, counting each obligation's own claims and every claim that depends on them through `depends_on` or `parent`, transitively; then the obligations that the fewest proposal rounds have already asked about; then the FAS order.
- When verification stops for a budget (the dollar budget, the wall-clock limit, the verification round cap, or a model call whose reservation the dollar budget cannot cover), it ends rather than holds. Each open obligation gets a gap labelled inconclusive when a run was made, or unattempted otherwise, and the reason names the budget that stopped it and the stage the obligation reached: `ran, not settled`, `a check was qualified but not run`, `its <kind> checker was not ready`, or `no check was proposed`. The draft report is then built, so the records stored before the stop (proposals, checks, runs and rejected findings) stay linked as usual, and the audit awaits review. A raised budget does not resume verification.
- Each journaled model call names the digests of the obligations it was made for: `checks.propose` the round's batch, `checks.qualify` the obligations the proposed checks test, and `findings.propose`, `findings.assess`, `findings.corroborate` and `findings.confirm` the one obligation. Every run record names its check's obligations, including reproduction and smallest-reproduction runs, and the native run names none. Each result's `cost` is `dollars`, `model_calls`, `checker_runs` and `seconds`, computed from the journal and the run records when the draft is built. A call or run that names N obligations with rows is split evenly across them, so counts can be fractions. Refused proposals, unqualified checks, errored runs, rejected findings and abandoned rounds all count. A call's seconds run from its start to its settlement, and a run's are the runner's own time. The report's `unattributed` cost holds what names no obligation: SCL, FAS and native-run costs, and a call for an obligation with no row. Attributed and unattributed cost together equal the journaled spend at build time. Not counted: the target image build, which is not journaled, and a shortened-trace attempt that is not kept, which is not stored. Calls after the draft is built, such as chat, appear in neither.
- A refinement of the same CAS keeps an obligation with a corroborated finding as it was; the change is refused and the FAS stays unqualified with the reason. A CAS amendment may replace such an obligation: its finding is marked stale and the report shows it as stale, never dropped.
A FAS version that an issue returns to SCL carries the merges of the version it refers.
- A check needs only its own checker: a check whose z3 or Lean image is missing is not run, its obligations stay open with the missing checker named in the round's notes, and the audit holds for that checker only once every open obligation is blocked on a missing checker. Results already found stay stored.
- Expected exceptions are named by their module-qualified class, bare for builtins. The harness allows only names whose defining module is inside the allowed packages, and a package's modules must come from its own directory under a target root (a namespace package from its directories). A package named like a standard library module is not traced.
- A refusal by the harness itself (an allow-list, source-tree or foreign-callable refusal) ends the whole run as an error with its reason, so it is never an observation and cannot support a contradiction. An exception raised by the target's own code is an observation.
- A call whose returned value JSON cannot carry is not comparable: the step is left unattempted, so the obligation stays open rather than being judged. A construct step still matches on its summary.
- A run's cut is its first step, in trace order, that did not match: a mismatch, an unattempted step or a missing one. Only the cut can contradict an obligation, and only when the cut is a mismatch tested by that obligation. A step after the cut ran from a state the trace did not reach, so it is evidence for nothing: an obligation passes a run only when every step that tests it lies before the cut. An obligation that is not passed and not contradicted stays open, and its gap names the cut as the starting condition not reached.
- A proof's model_of lists the operations its model stands for. Each link gives the code (path and lines), the class as a trace's construct step names it (target), the method its transition stands for (operation), and the state changes it captures (transitions). A trace ties a model only when it exercises a link as described above.

## Records

| Record | Required contents |
|---|---|
| CAS Assumption | ID, version, text, justification, scope, what would invalidate it, and the digests of the assumptions it depends on. A claim names the assumptions it rests on by digest |
| SCL → IVL | Pinned revision and scope, coverage map, approved CAS with claim IDs, exact FAS obligation IDs, versions, statements and assumptions, and gaps |
| Native Run | Command as an argv, revision, runner image, outcome (passed, failed or error), return code, the seconds the runner took, and at most 4000 characters of redacted output or the reason it could not run: the end of stdout and of stderr when both have text, else the end of the one that has text. It depends on no record. The journal's native event finds it, because an export must not reach the audit record, which holds the local repository path |
| IVL → Duke Review | Qualified check and replay record: FAS and CAS links, captured revision and environment, checker and toolchain identity, entry point, initial state, ordered steps and inputs with the setup steps that establish the starting conditions, fixtures, step and observation IDs, expected and observed results, status, output or witness, the seconds the run took, proof assumptions and model links, dependencies, formal and concrete coverage, limits and gaps |
| Critique | Agent, verdict (reproduced, witness_confirmed, confirmed or rejected), and notes. A blind critique is marked blind and records the reviewer's own verdict (supports, contradicts or open); a review that saw the proposal, and an engine critique, records no own verdict |
| Finding | ID, obligation, verdict (supports, contradicts or open), state (candidate, corroborated or rejected), statement, proposer, cited steps, runs, reproduction, smallest reproduction, critiques, and the digests of the runs it rests on. A corroborated contradiction's smallest reproduction is one of its runs and is a shorter trace of the same obligation, so the report and the export show it with its step counts |
| Audit Report | Links to scope, revision, coverage map, approved CAS, qualified FAS, supported bugs, established results and rejected findings. Each result carries its cost, and the report carries the unattributed cost, so the two add up to the journaled spend. Each supported bug links the affected obligation and corroborating evidence. Each rejected finding links its obligation, its critiques with their reasons, and its runs. Each cornerstone obligation shows result, evidence type, replay materials, formal and concrete coverage, limits, model or implementation applicability, freshness, and its conflicting evidence. The summary states the outcome of the target's own tests when a native command was given. Every linked record, including the native run and each conflict, is in the report's dependencies and in its export |

Every record names the digests of the records it depends on. When an input changes, historical evidence stays pinned and dependent conclusions are marked stale (claim → obligation → check → run → finding).
A changed assumption changes each claim that rests on it, directly or through the assumptions it depends on, so those claims and everything that depends on them are marked stale once the new version is approved.

## Stopping

- Gaps are labelled inconclusive, unsupported or unattempted.
- Stop or hold the affected work on unresolved intent, unavailable tools, exhausted resources, cancellation, invalid authority, or lack of justified progress. Partial records and the reason are preserved and the run is marked held or incomplete. Exhausted resources in the specification loop hold the run; in verification they end the loop with gaps, as the check rules describe.
- Unaffected work continues unless a stop condition applies to the whole run.

## Implementation decisions

- Agents run on the Claude API with a key held in the macOS Keychain, or else with the `ant` sign-in profile (`ant auth login`), which the SDK refreshes itself. A Keychain key wins when both exist. The model is chosen per audit. Codex API and Codex login follow later.
- A Discriminator receives only the artifact, the sources and its own instructions, never the Generator's reasoning. One Discriminator qualifies an artifact.
- One audit runs at a time. State is persisted after every step and an interrupted audit can be resumed.
- A new revision of an audited project starts from the last approved CAS, which is requalified and approved again. Earlier results are shown as stale.
- Approving the CAS and marking review complete are journaled, digest-bound decisions made through a two-step confirmation.
- Publishing freezes the report with a digest and writes a self-contained HTML and JSON copy to the data folder.
- The Duke chat is scoped to the audit's records. It can propose CAS edits and answer questions with links to evidence. It cannot run checks or change findings.
- The engine checks every step's returned status against a transition table, and entering FAS derivation or publication needs the recorded decision it rests on (CAS approval, review complete). A refused return holds the audit.
- Agent prompts put the role and the data rule in the system text. The task and one delimited block of untrusted material (artifact, sources, notes) go in the user message. A Discriminator is given only the artifact and its sources.
- Trust limit: audited code runs in the same process as the trace harness, so a target that deliberately forges its results is out of scope for v1. Every trace run records this limit.
- Publishing journals the decision first, then writes the export files, then stores the published report, head and status. A head that names a published report therefore always has its files. A commit that stopped before the head moved is committed again with the same token.
- The chat reads the sources of the claims its message names, and nothing else. An empty reply is answered with a plain sentence, and both turns are stored or neither is.
- The repository tree lists the root and the children of each root directory, not the whole tree.
- Every settled model answer is stored and journaled. A resumed step replays journaled answers instead of paying again, and a call is retried only when provably unbilled.

## Review, export, chat and re-audit

- A held or stopped audit records a structured `holdAction`: `resume`, `raise_budget`, `edit_specification`, `new_audit` or `open_settings`. A limit raises the budget, a scope or prompt that is too large starts a new audit, an unqualified amendment or an empty CAS is edited, a missing runner, image, or Claude sign-in or key opens Settings, and a step failure or cancellation resumes.
- Review decisions are digest-bound and journaled. A review is refused when its digest is not the head report, the report is not a draft, a dependency is stale, or a run is in progress. Refusals of an expired, used or unknown token are `invalid_request`; a changed or stale version is `stale`.
- Publishing freezes the reviewed draft as the published report and writes `report.html` (no scripts or external resources, all text escaped) and `report.json` (the report with its linked records inlined), both 0600, under the state folder's `reports/<audit id>/`.
- Chat is one thread per audit. A reply is one Generator call, metered against the audit's budget and refused while a run is in progress or when the budget is used up. Its links must be stored digests, and proposed CAS edits are validated with the CAS edit rules and offered against the head. Chat never applies an edit.
- A re-audit seeds its CAS from the prior approved CAS. A prior result for an unchanged obligation is shown as a gap row that is not fresh and is never counted as established.
- `repo.tree` lists the top two levels of a commit (capped at 500 entries), never the working tree.
- Replay re-runs a check linked from the selected report against the pinned revision with the trusted runner, shows the recorded run beside the fresh one, stores nothing and never builds an image (a trace needs its recorded image still built), gives a check 8 seconds, and reports missing runner material or an unfinished run as a gap.
