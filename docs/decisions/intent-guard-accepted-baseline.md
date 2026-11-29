# Intent downgrade guard compares against the accepted specification

## Problem

Titanic Track A (2026-11-28) ran Spec Graph analysis of a source-only base (`351326a`), session `317d4c08334a4ac5ab2fee78f4fd586a`, on Mentat `c3f1fb0`. The generator proposed a draft FAS and labelled each requirement's origin itself. Two independent reviewers asked for three of those `observed` labels to be corrected, because the code does not establish them. The correction job relabelled observed requirements to `uncertain`: two in attempts 1 and 2, one in attempt 3. All three attempts failed with `established intent cannot be downgraded`, and the session blocked with no requirements.

`validate_specification` compared the revision's origins against `prior`, the job's parent. For a generate_spec revision that parent is the unaccepted draft. The guard therefore treated the generator's own unreviewed labels as established intent.

## Decision

Established intent is the union over all reviewed checkpoints. A requirement ID is established when its origin is `observed` or `intended` in the `.mentat/fas.json` of any `fas_reviewed` checkpoint (`autonomy.py`, `_event("fas_reviewed", ...)`). `autonomy_spec_scope.accepted_fas` builds that union and returns `{"requirements": [...]}` listing only the established requirements. Once no checkpoint exists, the baseline is the job's `accepted_spec_base`, and then the session's start head. A checkpoint that has no `.mentat/fas.json` is a hard error, because that state can only come from corruption. The helper does not use `session["head"]` as the accepted checkpoint, because that field records the start head only.

Taking the union rather than only the last checkpoint matters. A sibling checkpoint can be accepted without a requirement that an earlier checkpoint established. A later job bound to the earlier lineage must still not relabel that requirement.

`validate_specification` takes the established set separately (`accepted=`):

- Lineage checks (version, previous digest, reason, evidence) still compare against the parent.
- The origin downgrade check compares against the established set only. An established requirement cannot become anything other than `observed` or `intended`. A label first set in an unaccepted draft remains correctable to `uncertain`.
- The controller passes `accepted` for generate_spec jobs. For verification-generation jobs it passes `accepted=prior`. The controller itself force-stages `.mentat/fas.json` in verification jobs and appends surface rows, and the requirements are unchanged. `allowed_path` (`autonomy_source_corrections.py`, `allowed_path`) lets `generate_verification` write only under `.mentat/verification/` and `verification/`, and the staged-path check rejects any other change before validation. The `accepted=prior` check there is defence in depth and should never fire.

Regeneration parents are unchanged. `_consume_feedback` and `_enqueue` still regenerate from the start head, which is a separate behaviour decision. Only the guard's baseline changed. The guard does not reject a regenerated draft that drops an established requirement at generation time. That rejection happens later. The sibling reconciliation (`_check_sibling_specification`, called from `_review_composition` at `autonomy.py:2008`) rejects it at final review (`autonomy.py:2539`) and before publication (`autonomy.py:4361`).

This keeps the invariant in `docs/vision.md`: established intent is never weakened to accommodate a defect. Reviewers can still correct unreviewed draft labels.

## Relation to scope derivation

The guard and `derive_for_review` use different baselines, and they are not the same. The guard uses the union of all reviewed checkpoints. `derive_for_review` (`autonomy_spec_scope.py`) derives the editable correction scope from `binding.accepted`, the accepted base of that correction. For v2 initial scopes, where the review base is the session base and no FAS was accepted before the cutoff, it uses `review_base` instead (`delta_base` assignments). The two can therefore disagree in two cases. In both, the guard wins and the correction job fails, so the session blocks after `max_attempts`:

- **Committed start-head FAS.** Before any checkpoint, the guard treats the FAS committed at the job's `accepted_spec_base` (the session start head) as established. A committed FAS is the repository's recorded intent, and the code before this change protected it too. A v2 initial scope may allow a reviewer to relabel a requirement that the start head introduced relative to the session base, but the guard refuses a downgrade to `uncertain`. When the start head has no FAS, as for Titanic's source-only base, nothing is protected before the first checkpoint.
- **Established after a checkpoint.** A correction scope can include a requirement that an earlier checkpoint established. A reviewer-demanded relabel of it to `uncertain` is refused.

There is no reviewed path that reopens an established label inside a session. Correcting one needs a human change to the committed FAS, then a new session. This is deliberate: established intent is never weakened inside the loop that is trying to make an implementation pass.

## Regression surfaces

`tests/test_autonomy_spec_scope.py` covers:

- A draft `observed` label revised to `uncertain` with no accepted FAS passes. This fails on the unfixed code with the guard's `ValueError`.
- An accepted `observed` or `intended` label revised to `uncertain` raises, for a draft that is still `observed` or already `uncertain`. Revising it to `intended` passes.
- Mixed case: accepted FAS has the requirement `uncertain` or absent, the draft has it `observed`, and the revision has it `uncertain`. This passes. On the unfixed code it raises.
- Multiple checkpoints: a sibling checkpoint accepted without the requirement does not release an `observed` requirement from H1 lineage. The downgrade raises. Against a last-checkpoint-only baseline this test fails.
- A requirement that is `observed` only in an older checkpoint is still protected. A later checkpoint that relabels it to `uncertain` does not release it. Revising to `intended` passes. Against last-checkpoint-only logic the downgrade is not rejected.
- A label first set in an unaccepted draft, with checkpoints that have it `uncertain` or absent, is correctable to `uncertain`.
- Baseline selection through `accepted_fas` on a real git repository: the reviewed checkpoint, the job's `accepted_spec_base` before any checkpoint, and the start-head fallback.
- A reviewed checkpoint without a FAS raises.
- Draft lineage errors (missing revision, wrong version, wrong previous digest) still raise.

Tests that exercise only the pre-existing lineage behaviour, or the draft-`observed` raise case, pass on the unfixed code once the keyword is removed. They guard behaviour that must not regress. The new `accepted` keyword and `accepted_fas` helper do not exist on the unfixed code, so those tests fail there only on the missing name.

`tests/test_autonomy_final_sources.py` asserts `autonomy.py` is at most 240,000 bytes. The controller refuses required source files above that limit. `autonomy.py` is 239,849 bytes with this change. The wrapper became a plain alias, and the generate_spec path shares one `accepted` local, which keeps the change small.

The real session was also replayed from its recorded results. The unfixed code raises. The fixed code passes with no accepted FAS and raises when the draft is passed as accepted.

## Known gaps (unchanged)

- A revision can still drop an accepted requirement if the draft had already dropped it, because the removal check (`existing identifiers cannot be removed`) compares only against the parent. The sibling reconciliation described above is the backstop at final review and publication, not at generation.
- `accepted_fas` lists the whole tree and reads the FAS of every reviewed checkpoint for each generate_spec job. The cost grows with checkpoints × tree size. It is acceptable at current session sizes; a `git cat-file -e` existence check would reduce it.
- Ordinary generate_spec jobs take `accepted_spec_base` as the accepted base only before any checkpoint exists. That value is not checked to be an ancestor of the job's parent. Once a checkpoint exists, the union of checkpoints is used, so the fallback matters only before the first review.
