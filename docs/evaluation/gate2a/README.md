# Synthetic Gate 2A scoring

This offline utility scores fabricated records for development. It does not open a sealed set, run a target or model, authenticate judges, establish matching methods or change a historical result. The operator must supply synthetic material. The `synthetic` flags make the declared scope explicit and cannot establish the origin of the records. Never use this utility as a substitute for the independently approved real evaluation protocol.

## Registered study

The registration has exactly these fields.

- `format` is `hypertrial-gate2a-registration/1` and `synthetic` is `true`.
- `seed` is a short alphanumeric identifier, with underscores and hyphens allowed.
- `candidate_sha256` pins the candidate used by the engine.
- `arms` contains exactly `engine`, `reader` and `agent`. Each is an object containing `setup_sha256`, the digest of that arm's independently retained configuration. The configurations should identify models, prompts, tools, caps, prices, retries and allowed inputs.
- `cases` contains exactly eight `defect`, three `healthy` and one `gap` case. Each has a unique `id`, `kind`, unique `input_sha256` and an `expected_id`. The expected ID names the registered seeded cause for a defect or seeded missing requirement for the gap. It is `null` for healthy cases. Seeded IDs must be unique. All digests are 64 lowercase hexadecimal characters.

Hash the registration as ASCII-escaped UTF-8 JSON with sorted object keys and no whitespace. The digest is an independent command argument. Custodians must establish when it was registered, what its pins mean, whether each arm received the matched inputs and whether the reviewed output was blind. The scorer compares supplied pins only. It does not read or authenticate the underlying inputs and configurations.

The study has exactly `format`, `synthetic`, `registration_sha256`, `methods_valid`, `blind_independent_judgment` and `runs`. Its format is `hypertrial-gate2a-synthetic/2`. It has one run for every registered arm and case at repeat `1`, `2` and `3`. The study registration digest must equal the independently supplied registration digest. A complete design has 108 runs. These flags are test inputs, not evidence that real methods or judges were independent.

Each run is an object with exactly these fields.

| Field | Accepted values |
| --- | --- |
| `arm`, `case`, `repeat` | A registered arm, case and repeat |
| `status` | `complete`, `incomplete`, `sources_cut_off` or `unresolved` |
| `verdict` | `confirmed`, `none`, `question`, `unchecked` or `step_changed` |
| `finding_id` | The adjudicated finding ID, required for `confirmed` and `step_changed`. A defect counts only when this matches its registered seeded cause |
| `gap_identified` | The adjudicated missing-requirement ID, or `null`. Only a completed gap case may name one |
| `reproducible`, `violates_rule` | Booleans applicable to `step_changed` only |
| `unsupported_accusations` | Nonnegative count of adjudicated unsupported accusations, including questions and accusations on defective cases |
| `microdollars` | Nonnegative integer cost for the run, including allocated setup, retries and failures, or `null` when the cost is unknown |

A run with a status other than `complete` has verdict `none` and both step-change flags false. The accusation count can still record claims made before an interruption. If a valid step change or confirmed defect is asserted on a healthy case, the accusation count must include it. Inputs cannot contain duplicates, unregistered cases, unknown fields or invalid types.

## Outcomes and limits

A defect is reliable when at least two of its three registered runs confirm it. A step change counts only when the adjudicated violation is reproducible and violates the applicable rule. Questions and unchecked claims receive no detection credit. Each healthy run is clean only when complete and without unsupported accusations. Incomplete and source-cut-off runs remain in their registered denominator without credit. Missing runs and unresolved judgments make the comparison inconclusive. The comparison is also inconclusive when either method or blind independent judgment is not established.

The engine passes the main decision when it reliably detects at least six of eight defects, detects at least as many as the reader and has at least eight clean runs out of nine. Gap identification counts only an explicit `gap_identified` value matching the registered seeded requirement. Confirming a defect on a gap case does not itself establish a gap identification. Gap identification in at least two of three runs and the engine's cost per reliable defect compared with the reader are reported as separate measures. Their comparison fields are `null` when the applicable methods or independent judgment are unestablished, or when their relevant outcomes are missing or unresolved. The cost ratio uses all recorded run costs across defects, healthy cases and the gap. It is undefined when either arm has unknown cost, a missing run or no reliable defects. Run costs must include every attempt and all setup allocation for that total to be meaningful. The agent's results are shown alongside both other arms.

Run the scorer and tests from the evaluation checkout.

```sh
python3 docs/evaluation/gate2a/score.py study.json registration.json REGISTRATION_SHA256
python3 -m unittest discover -s docs/evaluation/gate2a -p 'test_*.py'
```

Exit zero indicates a structurally valid synthetic result, including fail or inconclusive. Exit two indicates invalid input. A complete run with no credit is different from a missing record. The seeded IDs and individual adjudications must be established independently. Every cost and judgment remains an operator-supplied value. Results do not establish benchmark superiority or release readiness.

## Synthetic Go gate

The same utility also accepts an independently pinned `hypertrial-go-registration/1` for the Go gate. Register exactly eight defect cases and three healthy cases. Every case has the same fields as above plus `project`, which must be `scheduler` or `table-store`. Both projects must occur. The exact case count and field set reject extra cases and reserve markers. The scorer cannot establish whether a registered input was independently prepared or belongs to a reserve set. Custodians must verify those facts before any real study.

Use a separate study tagged `hypertrial-go-synthetic/2`. It has the same fields and three arms as the Gate 2A study. Each run has the same fields except `gap_identified`, which must be absent. There is no gap case in this protocol. The full design contains 99 runs. A matching Go registration digest is required. The result uses the `hypertrial-go-synthetic-result/2` format and omits the gap measures.

The Go gate uses the same defect and healthy-run rules. The engine must confirm at least six of eight defects in at least two of three runs each, match or exceed the reader's reliable defect count, and have at least eight of nine healthy runs clean. Missing runs, unresolved judgments or false method and independence attestations make the result inconclusive. Incomplete runs and truncated sources remain in their denominators without detection or clean credit. Cost comparison remains a separately reported measure. These declarations and results are synthetic development evidence. They do not authenticate participants, establish case independence or authorize a real evaluation.

Version 2 requires `registration_sha256` in each study. Version 1 studies are rejected. The digest binds the declared study to the supplied registration, but cannot establish who recorded the study or when its bytes were fixed. Preserve those bytes independently.
