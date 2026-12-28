# Offline agent drafts

`onboard` observes one bounded agent draft and explicitly named existing Python tests against a full pinned Git revision. It does not call a model or ask the maintainer to write a formal model. The agent supplies a JSON document on standard input, and the trusted caller supplies the repository, revision, image, exact SHA-256 of those input bytes, test framework and test IDs. A draft cannot select a host path or authorize a decision. Unknown or duplicated keys and invalid trace structures are rejected. The package and subject are scoped to the same import name. The check uses the normal isolated Python trace harness with a body, failing control and witness. The independently selected tests run in the same isolated runner.

The result contains the draft text, test outcomes, trace result, receipt and trace log. It grants no approval, claim corroboration, publication or blocking authority. With optional state and target arguments it stores a draft network and a pinned report. The resulting review is held while the draft's intent and source support remain unreviewed. A stored draft is not an approval. The subject may be unsupported or incorrectly mapped, and the result has the cooperative-target limits of the existing harnesses. Incomplete tests, skipped tests, collection failures and runner failures stop the observation. The draft's prose is unverified and is not a cited source.

`--unittest` names dotted unittest case IDs. `--pytest` names explicit relative Python files and one test function or class method using `::`. Parameterized test IDs and broad selections are refused. The selected pytest image must contain a pinned pytest installation for its Python interpreter. Pytest plugin autoload and repository configuration are disabled. Target `conftest.py` files may run inside the isolated runner. An image without pytest yields incomplete. Both test adapters include a snapshot's `src` directory in the import search path when present.

Build the optional pytest image from a reviewed local Python image. Use the same architecture and Docker context as the isolated runner. For the December development run the base was `sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3`. Recheck the local base against an independently retained ID. The build downloads only locked, hash-checked test dependencies and requires network authorization for those downloads.

```sh
set -eu
context=colima-hypertrial-runner
base=hypertrial-runner-python:3.14
expected=sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3
test "$(docker --context "$context" image inspect "$base" --format '{{.Id}}')" = "$expected"
docker --context "$context" build --platform linux/arm64 -t hypertrial-python-pytest:dev-9.2.0 engine/crates/runner/images/pytest
docker --context "$context" image inspect hypertrial-python-pytest:dev-9.2.0 --format '{{.Id}}'
```

Record and use the exact resulting image ID. A local rebuild can have a different ID. Keep the runner offline for execution. The opt-in public waiting-queue trial compares adjacent development revisions `fe32fac` and `246b8b2`. It checks one existing integration test and an agent-drafted FIFO example, control and witness. It does not access evaluation cases. Run it only when the isolated runner is available and no other VM job is active. The output directory must not exist.

```sh
python3 engine/scripts/trial_waiting_queue.py \
  --repo /path/to/waiting-queue --cli /path/to/hypertrial \
  --image sha256:PINNED_PYTEST_IMAGE_ID --output /new/path/trial
```

This development trial cannot establish independent reviewer identity, personal decisions or the real owner journey. The predecessor pin records chronological history without proving claim continuity.

To retain the observation, create an owner-controlled state directory outside the target and add `--state STATE --target NAME` before the test framework. To add the immediate next commit, also add `--previous PARENT_REVISION PARENT_NETWORK`. The command checks the first parent against the current stored head and refuses existing revision heads. It never credits restored wording or an agent draft as personal approval. The provenance string `agent_draft` is a new schema value, so earlier readers that do not recognize it must keep these networks separate.

Read a stored review with `hypertrial api STATE NAME REVISION NETWORK --repo PATH` and the `get_guarantees` request. The `incomplete_update` hold identifies the outstanding intent and source review. The previous network is recorded for history, but draft observations do not make a release-ready continuity or owner-decision path.

`get_guarantees` includes the stored `data.onboarding` object for this workflow. Compare its draft digest, existing test receipts and trace receipt with the returned observation. Change review displays the test names and outcomes, trace and negative control separately from findings. An intent ruling may be recorded for the revision. The draft stays proposed and cannot be promoted just by recording a ruling.
