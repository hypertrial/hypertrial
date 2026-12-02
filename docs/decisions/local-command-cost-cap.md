# Local command cost cap

Status: implemented for the local `mentat` command (#102; the report and cost record are in `local-report-and-intent-questions.md`).

## Decision

- Default cap: $2.00 (`--cost-cap`). A value must be finite and greater than zero.
- The cap is checked before each model call and after each call settles. A call is refused once the spent total reaches the cap, and the stop is recorded with the reason "cost cap reached". Exit code 3.
- A call already in flight when the cap is reached is not cancelled for cost. It may finish, so spend can exceed the cap by at most one call per concurrent worker slot. The run reports the actual total.
- Fail closed on unmetered usage. A billed call whose usage is missing, malformed or unknown is charged $0 and stops the run with reason "usage unknown" or "usage not reported". Exit code 2, with a warning that spend may be understated. A succeeded call without usage fails the same way.
- Cancelled calls: a call cut short by a stop this run requested is counted as cancelled, not as a model failure. Its spend is whatever the response reports. A request cancelled before any response is metered at $0. Exit code is unchanged. The run warns that in-flight spend may not be counted.
- The cost record (`cost.json`, and the `cost` field of the report) holds `cap`, `spent`, `calls`, `unmetered`, `cancelled`, `failed`, `in_flight`, `capped` and `reason`. A failed call (a model error, not a stop) makes the report partial; the exit code is unchanged.

## Rates and source

Rates are in `src/mentat/pricing.py`: GPT-6.1 Terra, $1.00 per 1M input tokens, $0.05 per 1M cached input tokens, $5.00 per 1M output tokens. Reasoning tokens are billed inside `output_tokens`. The source is the OpenAI API pricing page, read on 2026-11-30. Rates are pinned in code, so a price change needs a code change and a new decision record.

## Rationale

The cap bounds the worst case of one analysis, so a run cannot spend more than the operator chose without a visible stop. Failing closed on unknown usage keeps the reported spend a lower bound only when the usage is known, and makes the exit code say so when it is not.

## Limits

- Per-call overshoot is bounded by the number of concurrent slots, not by a hard ceiling.
- Cancelled requests that the API bills without returning usage are under-counted, because no usage is reported. This is a known limit; upgrade if the API reports billed cancelled requests.
