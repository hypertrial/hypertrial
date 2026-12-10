# Open-item fixes after M8–M12 (PR 2)

Status: implemented on branch open-item-fixes (uncommitted); see Implementation status.
Decision: Owner, 2026-12-09. Each item closes an open item from the M8–M12
acceptance runs. No legacy shims; existing records are not migrated.

## Items
1. **Option B for no-change continuation chunks** (`autonomy.py`, near the
   continuation chunk handling at ~3149). A continuation chunk has `chunk`
   and no `round`. When one produces no change, it no longer blocks its
   source cycle. Option A's fenced-head exception is removed:
   - `autonomy_state.py` (~1102-1106, the `audit_configured_checks` /
     blocked-cycle bypass)
   - `autonomy_audit.checks_admitted` (fenced-head branch)
   - the matching text in
     `docs/specifications/local-audit-checkpoint-verification.md` (§ about
     fenced heads)

   Trace the empty-diff chunk path end to end, and adjust `checks_admitted`
   only as that trace requires.
2. **Defer counts as fenced** (`audit_scope.py:265`):
   `decision.get("decision") == "revise"` becomes
   `in {"revise", "defer"}`. A defer-only block gives `incomplete`.
3. **c04 carry** (`audit_run._carry`, ~586): if the checkpoint row is
   unexamined, the base row is mapped, and the file's blob is byte-identical
   between base and checkpoint (`git rev-parse <rev>:<path>` equal), keep
   the base mapping through `_mapping`. A gap, unsupported or other row is
   not given the base mapping; like every non-mapped row, it carries as
   unexamined. Otherwise behavior is unchanged.
4. **Revise check:**
   - The next round's reviewers receive the generator's `feedback`
     (`autonomy.py`, `_enqueue_reviewers`).
   - The final review instructions (`autonomy_final_review.py`, ~524) and
     the source-cycle path (`autonomy_source_corrections.py`, ~119) add:
     "Revise unless each prior finding in feedback is addressed or
     rebutted."
5. **"No checks were executed":**
   - Generation and review instructions add: "Do not state whether checks
     ran; the controller runs the configured checks."
   - `local_report.py` (~219) prefixes agent-written gap summaries with
     "Agent note (written before checks ran): ".
6. **Blocked session with runner loss** (`local_command.py`, after the
   session run): if a blocked session ends while the runner is unavailable,
   exit 2 with "the runner became unavailable; run again", so the audit is
   `failed` and does not use a Run Again slot. The known limit gets a
   `shortcut:` comment.
7. **M9 merge policy after init:**
   - `autonomy_list` returns `policy: _policy_view(...) | null`.
   - The bridge contract (strict) gains `policy`, so Mentat and Duke land
     together.
   - `Autonomy.tsx` shows a Merge Policy row.
   - Update the fixtures: `test_service_m9.py`, `test_bridge_m9.py`,
     `test_cli_m9.py`, `duke/tests/fixtures/autonomy.ts`, the autonomy
     integration and e2e tests, `tests/fixtures/duke-bridge-v2.json`, and
     `duke/docs/interfaces.md`.
8. **Autonomy image pin from Duke:** `runner.image.build{pin: true}` calls
   `image.pin(repo, imageId)`, as `cli.py`'s build-image path does. Duke's
   Build Image on a project sends `pin: true`.
9. **Runner drift flake** (`colima.py` mount check): allow `overlay` mounts
   at `/tmp/containerd-mount*` (containerd's transient build mounts). Two
   parametrized cases in `test_colima.py`:
   - containerd mounts alone give `unshared`
   - a virtiofs host mount added to them still gives `mounted`

## Verification
- One regression test per item.
- `scripts/verify` and `scripts/verify-docker` (item 9 touches `colima.py`).
- `pnpm smoke`.
- Live: the healthy Exchange run plus the blind cohort on Claude, scored by
  the evaluator outside Duke. Expected 5/6 or better, with c05 a known
  scope gap.

## Implementation status
Line references are as of this change. Each item has one regression test; the names are listed here.

1. Option B for continuation chunks: `autonomy.py` (~3141, the block guard), `autonomy_audit.checks_admitted`
   (line 65, fenced heads admit nothing), `autonomy_state._source_fenced` (Option A exemption removed),
   `autonomy.Coordinator._queue_verification` (fence checked before the checks enqueue). Spec text in
   `local-audit-checkpoint-verification.md` updated. Tests: `test_no_change_continuation_chunk_does_not_block_its_cycle`,
   `test_a_blocked_cycle_fences_its_head_and_its_early_stop_queues_no_checks`,
   `test_fence_refuses_checks_and_other_jobs_on_its_head`, `test_a_fenced_head_gets_neither_checks_nor_verification_whatever_the_job`
   (`tests/test_autonomy_correction_checkpoint.py`). The trace shows a no-change chunk reaches `review_spec` with
   `review_base` and `parent` on its outcome, as a real worker reports them.
2. Defer counts as fenced: `audit_scope.py:265`. Test: `test_source_block_fences_checkpoint_for_revise_or_defer`.
3. c04 carry: `audit_run._kept_mapping` (line 586), used by `_carry`. It restores a base mapping only for an unexamined row;
   a gap or unsupported row is not given the base mapping and, like every non-mapped row, carries as unexamined. Test:
   `test_an_unmapped_checkpoint_row_keeps_the_base_mapping_only_for_an_identical_blob`.
4. Revise check: reviewers receive `feedback` in `_enqueue_reviewers`; `REVISE_NOTE` is in `REVIEW_SPEC_PROMPT`,
   `REVIEW_FINAL_SOURCE_PROMPT` and the source-coverage final review prompt. Tests:
   `test_next_round_reviewers_receive_the_generators_feedback`, `test_prompts_do_not_report_check_runs_and_revise_unless_prior_findings_are_addressed`.
   `autonomy_source_corrections.py` holds no instruction text; the source-cycle review instruction is
   `REVIEW_FINAL_SOURCE_PROMPT`, so the note is there.
5. No checks executed: `CHECKS_NOTE` is appended to every non-audit prompt (generation and review). Findings carry no author
   field, so `local_report.py` (line 221) prefixes the summary of each projected finding that lacks `"origin": "controller"`.
   Findings with controller-written text carry that tag at their write sites (`autonomy.py`, `autonomy_audit.py`,
   `autonomy_state.py`). The generator's own defer summary (`context-awaiting`, and `record.6` without pending context)
   stays untagged, so it is prefixed (`test_a_generator_defer_summary_stays_untagged_so_the_report_marks_it_as_an_agent_note`). The audit job kinds (prepare, review,
   reproduce, confirm) stay without CHECKS_NOTE, because those jobs deal with check results directly. Tests: the prompt test
   above and `test_every_open_ledger_finding_is_a_gap` (`tests/test_local_report.py`), whose controller finding has no prefix.
6. Runner loss after a blocked session: `local_command._runner_lost` (line 605) and the verdict at ~846, exit 2 with
   "mentat: the runner became unavailable; run again". A failed probe is probed again, as `colima.start` does, and the
   session counts as lost only when both probes fail. The shortcut comment names both limits. Test:
   `test_a_blocked_session_exits_two_when_the_runner_is_lost` (parametrized: no failed probe, one, or two).
7. M9 policy: `service.autonomy_list` returns `policy`, and `policyError` (the message when the pinned policy cannot be
   loaded, with `policy` null; runs and sessions are still listed); Duke `autonomyListResultSchema` (shared `autonomyPolicySchema`),
   `Autonomy.tsx` Merge Policy row, `tests/fixtures/duke-bridge-v2.json`, `duke/tests/fixtures/autonomy.ts`,
   `duke/docs/interfaces.md`, `duke-bridge-v2.md`. `Autonomy.tsx` shows `policyError` in the Merge Policy row. Tests:
   `test_list_reports_initialization_and_sessions_without_creating_a_store` and
   `test_list_reports_an_unsupported_policy_and_still_lists_the_sessions` (`tests/test_service_m9.py`), `the view shows the merge policy pinned for the repository` (`duke/tests/e2e/autonomy.spec.ts`),
   and the `autonomy.list` assertion in `duke/tests/unit/mentat-autonomy-integration.test.ts`, which is skipped unless
   `DUKE_DOCKER_TESTS=1` and was not run.
8. Image pin: `runner.image.build` accepts `pin` (bridge scope, `image.pin` after the build); Duke `buildImage` sends
   `pin: true`. A failed pin fails the operation but keeps the built image in its `result`. Tests:
   `test_a_runner_image_build_with_pin_pins_the_built_image` and `test_a_failed_pin_still_reports_the_built_image`
   (`tests/test_bridge_h1.py`) and the build expectation in `duke/packages/server/test/server.test.ts`.
9. Colima overlay: `/tmp/containerd-mount*` overlay mounts are allowed in `_MOUNT_PROBE`. Tests:
   `test_mount_probe_allows_containerd_build_mounts_but_not_host_shares` (two cases, `tests/test_colima.py`).

Code review of 264db44 (fixes):
- Feedback to reviewers (`autonomy._enqueue_reviewers`, `_bounded_feedback`): each text field of the generator's feedback is
  capped at 2000 characters, and a finding list is trimmed from its tail until its serialized form is at most 32 KiB. A
  feedback object is capped per field but not trimmed; an oversized one fails the review capacity check. The context builder
  reserves `len(json.dumps(feedback))` for every reviewer kind, so an unfit review raises `ReviewContextCapacity`. The two
  capacity preflights (`_final_source_batches`, `_request_reviews`) check the same bounded feedback that `_enqueue_reviewers`
  sends. Tests: `test_reviewer_feedback_is_capped_and_its_size_is_reserved` (`tests/test_autonomy_context_budget.py`) and
  `test_feedback_counts_at_preflight_so_a_batch_that_fits_only_without_it_splits` (`tests/test_autonomy_final_sources.py`).
- Fenced checkpoints: a fenced head in the final batch records a gap (`autonomy._queue_verification`) and queues nothing;
  `local-audit-checkpoint-verification.md` says so. At claim, a queued `audit_configured_checks` job on a fenced head is
  staled (`autonomy_state.claim_job`). That claim-time staling stays silent: it writes no finding. Tests: `test_a_fenced_final_batch_head_records_a_gap_and_queues_nothing` and
  `test_a_queued_configured_check_on_a_head_fenced_before_its_claim_is_staled` (`tests/test_autonomy_correction_checkpoint.py`).
- Tests: `_no_change` builds the worker's real outcome shape; the blocked case of
  `test_source_correction_runs_configured_audit_checks_only_on_an_accepted_head` keeps the `_execute` refusal and the
  no-evidence assertions for a held job (`tests/test_autonomy_audit.py`).

Not run in this change: `scripts/verify`, `scripts/verify-docker`, docker-marked tests, `pnpm smoke`, and the live
Exchange and blind cohort runs. The Docker runner was in use by a live audit.
