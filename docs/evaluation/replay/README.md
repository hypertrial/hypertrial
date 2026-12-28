# Synthetic matched replay scoring

This offline utility scores fabricated records for developing the G1–G4 comparison. It reads no external data, runs no target or model, and does not establish a comparative result for Iceberg-Go. A synthetic flag declares the source of a record. It cannot verify that declaration. Independent custodians must establish the sampling, adjudication, timing, budgets and source exposure for any future real evaluation.

## Registration

The registration object uses format `hypertrial-replay-registration/1` and contains `synthetic: true`, `seed`, `sampling_rule_sha256`, `bugfix_range`, `source_sha256`, `rates_sha256`, `arms`, `pull_requests` and `causes`. Hash the whole registration as ASCII-escaped UTF-8 JSON with sorted object keys and no whitespace. The digest is an independent command argument. All SHA-256 values use 64 lowercase hexadecimal characters. Identifiers use at most 80 ASCII letters, numbers, underscores or hyphens.

The `arms` object has exactly `G1`, `G2`, `G3` and `G4`. Each names `budget_microdollars`, `agent_sha256`, `source_sha256` and boolean `exposure_reviewed`. G2–G4 use the same registered budget. G3 and G4 use the same agent digest. All arms use the common source digest. The source pin must represent the applicable code, documentation and pinned specification. The setup and provenance represented by each pin require independent verification.

Register 20–30 distinct pull requests. Each has a 40–64 character lowercase hexadecimal `revision`, a nonempty `files` array drawn from the five files in the sampling rule, and a `bugfix` boolean. Register `bugfix_range` with integer `min` and `max` before the study. For this synthetic tool, the bounds must include half the sample and stay within 40–60% of the sample size, with counts rounded inward. The handoff does not specify a numerical tolerance, so this is a development assumption requiring independent acceptance for a future study. A count outside the registered range makes the comparison inconclusive. Register a separate deduplicated `causes` array. Each cause has an `id` and `active_revisions`, the nonempty list of registered revisions at which that specific cause was present. A confirmation has detection credit only at one of those revisions. Custodians must independently establish the cause inventory and its active interval. The scorer cannot infer presence, prevent future-information access or verify the sampling rule from these declarations.

## Study and adjudication

The study has format `hypertrial-replay-synthetic/2`, `synthetic: true`, a `registration_sha256` matching the independently supplied registration digest, boolean `methods_valid`, `independent_blind_judges`, `owner_blinded` and `causes_finalized`, plus `workflow_complete`, `g4_deep_sweeps`, `reports`, `costs` and `metrics`. The result uses `hypertrial-replay-synthetic-result/2` and repeats the validated registration digest. Earlier study versions are rejected. The digest binds the declared bytes but cannot establish independent registration or timing. The `workflow_complete` object has a boolean for each arm. Each must be true before an absence of findings can support a comparison. The G4 sweep list contains `start`, `middle` and `end`. Exposure review, identity, blinding, the final cause inventory and workflow completeness remain independent attestations.

Each report contains exactly `id`, `arm`, `revision`, `cause`, `reproducible`, `delegated`, `judgments` and `owner_settlement`. IDs are unique. The cause names a registered cause or is `null`. The two independent judgments are `confirmed`, `false` or `unresolved`. Equal, non-unresolved judgments need no owner settlement. A disagreement or unresolved judgment needs a blinded owner's `confirmed` or `false` settlement to resolve it. A confirmed judgment requires a known cause and `reproducible: true`. When the pinned cause inventory says the named cause is absent at that revision, a confirmed accusation is counted both as stale and as a false finding, with no detection credit. An unresolved accusation holds the comparison. Confirmed causes are deduplicated per arm across reports. False findings are counted per distinct report, including on defective changes.

The scorer emits each arm's detected and missed causes, registered denominators, shared detection-pattern counts, false findings, unresolved reports and stale confirmations. Unresolved reports and invalid or incomplete method attestations leave the decision inconclusive. The `without_delegated_approvals` comparison removes detection credit that depends exclusively on delegated approvals. False findings and all costs stay in the sensitivity calculation. A cause also detected without delegation remains credited.

## Costs and measures

The `costs` object has an entry for every arm with `workflow` and `study_overhead`. Workflow requires integer microdollar costs under `setup`, `maintenance`, `provider`, `failures`, `retries`, `compute` and `human_review`. Allocate each charge to one component exactly once. Include G4's initial network, updates, sweeps and reviews. Apply independently frozen rates. The scorer compares workflow cost and displays study overhead separately. It checks each G2–G4 workflow total against its registered matching budget. It cannot establish that the submitted ledger is complete or that rates were correctly applied.

The `metrics` object has each arm's `review_seconds`, `latency_seconds`, `orphaned_claims`, `approvals_retained`, `approvals_total` and `actions`. Each is a nonnegative integer or `null` when unavailable. Approval retention is undefined if either count is unknown or the total is zero. Retained approvals may not exceed the total.

G4 passes only if it finds at least one cause missed by both G2 and G3 and, against each separately, wins more exclusive detections than it loses, has no more false findings and has no higher workflow cost per confirmed bug. A tied exclusive count fails. Cost ratios use integer fractions and are undefined when a denominator is zero. Unknown ratios or unresolved judgments leave the comparison inconclusive. The owner performs all five owner roles in the planned study. Record this limitation with any future report.

```sh
python3 docs/evaluation/replay/score.py study.json registration.json REGISTRATION_SHA256
python3 -m unittest discover -s docs/evaluation/replay -p 'test_*.py'
```

Exit zero means the synthetic data was structurally scored, including fail or inconclusive. Exit two means invalid input. The output does not approve any priced study, expose a sealed case or establish release readiness.
