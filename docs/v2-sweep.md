# Advisory Local Sweeps

Run stored Python checks explicitly against a pinned revision, source and checker environment. A sweep has no model calls, makes no decision and does not change the evidence store.

```sh
hypertrial sweep STATE TARGET REVISION NETWORK --repo REPOSITORY --image sha256:IMAGE_ID --tier fast --max-runs 30
hypertrial sweep STATE TARGET REVISION NETWORK --snapshot SNAPSHOT --image sha256:IMAGE_ID --tier deep --max-runs 30
```

- Each check uses three isolated runs for its body, failing control and witness. The limit is a number of container runs and must be between 3 and 192. If the selected checks exceed it, the sweep stops before executing any check
- Deep selects every stored check. Fast currently selects every check unless the immediate predecessor has the same source snapshot and the relevant claim, source, assumption, obligation and check graph is unchanged. Both reports must be complete with no findings or gaps, their checker pins must agree, and every linked result for every check in both revisions must be a qualifying pass with valid subject-specific logs. A missing or ambiguous predecessor selects every check
- A zero-check result is a statement about selection. It is not a new pass or a substitute for the reviewing agent. An incomplete check, failed control or missing subject coverage stops the sweep without a clean result
- The pinned image and Python harness must match the stored report. Every directly supported subject must be reached in the body, the witness and the first mismatching control step. A failed body is reported as an observation and needs triage and confirmation
- An incomplete result retains earlier observations, counts attempted and completed checks, and reports only the container runs known to have completed for accepted checks. Runs attempted during an incomplete check are unknown. The result includes per-check native logs. It is advisory, does not establish freshness or approve a claim, and never authorizes blocking. Store or transmit the output only under the target's existing data rules

For a real-run development trial, use an existing isolated Hypertrial Colima profile, a pinned local Python image and a synthetic store whose report names the same image and harness. Run the command once with each tier and compare the JSON, including the number of container runs. No provider credentials are needed. Do not use a live target or historical evaluation cases for a development test.
