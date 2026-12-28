# Synthetic Continuous Agent Review

This development trial follows eight local Git revisions through real review interfaces. Two revisions have unchanged trees. A later change appends an extra item before raising the expected queue-full error and the next change restores the original behavior. At the final revision an isolated copy of the state interrupts an engine run twice, refuses a fresh restart and explicitly resumes the same run. The fork and any unreferenced logs are retained separately. The main history takes the same revision without an interruption and must verify with no notices before the agent trial. The model replies in the fixture are deterministic and simulated. No provider, key or owner action is involved.

The fixture uses the existing pinned Python runner to execute generated checks. It exports the current network and actual runner logs for each commit. A separate production CLI trial reads every revision and its evidence, observes an existing unittest on both healthy and defective commits, runs the deep sweep, reproduces the recorded change, and exercises two staged synthetic reviews. It checks the first review is blind, the second sees the first, the views remain pinned after an interruption, a disagreement has no priority and the evidence store stays byte-identical. It also tests missing sources, wrong pins and a fabricated accusation on the unchanged base.

Run only with the existing isolated runner and the approved pinned Python image. A parent directory must exist for each new output. Both commands are intentionally opt-in because they run multiple target containers. Do not run concurrently with another Hypertrial VM job.

```sh
HYPERTRIAL_ADAPTERS_TEST_IMAGE=sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3 \
DEMO_OUT=/new/path/history \
HYPERTRIAL_SUPPORTED_SCENARIO=1 \
cargo test --offline --locked --manifest-path engine/Cargo.toml -p hypertrial-orchestration \
  --test end_to_end vm_history_has_real_checks_empty_commits_regression_and_resume -- --ignored --test-threads=1

python3 engine/scripts/trial_agent_history.py \
  --fixture /new/path/history --cli /path/to/hypertrial \
  --image sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3 \
  --output /new/path/trial --moves
```

The trial does not authenticate its synthetic reviewers, obtain personal decisions or demonstrate real reviewer isolation. It does not connect owner feedback, the weekly attention budget, ambiguous renames or an upstream report. It does not establish comparative detection value or complete the release acceptance. A real owner and independent assessors must perform their own authorized acceptance work. The output remains local and synthetic.

Setting `HYPERTRIAL_SUPPORTED_SCENARIO=1` builds two stated claims against the same README. The code regression leaves that documented support intact. Revision five deletes the README and revision six restores its original bytes. The optional `--moves` flag checks the adjacent-parent move report through a CLI that implements `get_move_candidates`. Omit it for an earlier binary. The trial writes `synthetic-review.json` with revision, network, packet, case and final disposition digests, plus the separate disagreement case. All reviewer labels and attestations in that file are fabricated test data.

To continue through a browser, install the locked local UI dependencies first. The Rust unit test copies the disposable trial state and opens the embedded owner UI on loopback. It checks approval carry across unchanged commits, suspension on failure, disagreement and stale request rejection, explicit response through Chromium, the following agent's history, and refusal of a tampered receipt. Fixed synthetic inputs in the unit test replace authentication. No production executable accepts them as credentials.

```sh
HYPERTRIAL_SYNTHETIC_TRIAL=/new/path/trial \
cargo test --offline --locked --manifest-path engine/Cargo.toml -p hypertrial-cli \
  --lib synthetic_ui_response_reaches_next_review -- --ignored --test-threads=1
```

The supported trial keeps a separate copy for a same-revision recheck. The UI test must still find the current claims, with a partial feedback history when a parent pin is superseded. On two private copies it exercises Fix and Not useful separately. It also inserts an agent ruling request during confirmation and requires a stale response to fail without consuming a response slot.

## Additional ranked and browser checks

To produce the two-case fixture, set `HYPERTRIAL_SYNTHETIC_TWO_CASES=1` for generation and the CLI trial, and use fresh output directories for each variant. Keep the original single-case trial. The browser checks run against temporary synthetic copies and use test-only callbacks. Use `HYPERTRIAL_SYNTHETIC_TRIAL` pointing to the appropriate CLI trial output. In the CLI library tests select `synthetic_two_case` and `registry::tests` with the two-case output and `synthetic_ui_response_reaches_next_review` with the single-case output. Include ignored tests and use one test thread. These additional tests cover competing projects, signed submissions made with disposable keys, suspension, reactivation and the next review. Real reviewer identity and owner actions remain separate.

With two cases and `--moves`, the trial also rechecks the failing revision on a separate copy of the synthetic history through that commit. The `rechecked-failure` output supplies the replacement head for the automatic registration regression. That test merges the recheck into a disposable copy retaining the original evidence. It verifies key revocation, replacement signatures, historical pins and the continued presentation hold when a superseded report leaves a store notice.
