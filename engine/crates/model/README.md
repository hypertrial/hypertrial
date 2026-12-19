# hypertrial-model

The model side of the v2 engine: a provider interface, the Claude provider over the Anthropic Messages API, the API key
from the macOS Keychain or a named environment variable, a price table with integer cost, a shared budget, a transfer
log, and the gateway that joins them (V2-020, V2-023; `docs/v2-plan.md` Phase 1).

The crate does no file I/O and reads no clock. The caller supplies the transfer sink, the allow rule, the timestamp and
any price table. Its only network access is the provider's HTTPS call, which tests never make.

**The API is unstable** until the schema freeze at the end of Phase 2 of `docs/v2-plan.md`.

## Shape

- `Provider` encodes a `Request` into the exact bytes it sends (`encode`) and makes one attempt (`exchange`). Its
  `Attempt` has no public constructor.
- `Gateway::call` is the only way to reach a provider. It checks the allow rule, prices the call, reserves the worst
  case from the `Budget`, makes attempts under a `RetryPolicy`, settles the budget, and writes one `TransferEntry` per
  attempt or refusal. It returns a `Completion` with the `Response`, the cost and the attempts and waits.
- `Completion::provenance` gives the `hypertrial_contracts::Provenance` for records the call wrote. `total_cost` sums
  several records and counts each call once.
- `fake` (feature `fake`) is a scripted provider for other crates' tests. It still goes through `Gateway`.

## What the crate guarantees

- **Nothing is sent that the gateway did not check.** A request is refused before sending when a declared inclusion is
  not allowed, when the model has no price, or when its worst-case cost exceeds the budget's remaining amount. A refused
  call writes a `Refused` or `BudgetStopped` entry and sends nothing.
- **Exact bytes.** The entry records the SHA-256 and length of the exact request body. Encoding is deterministic: JSON
  objects are written with sorted keys, and a golden test pins the bytes.
- **Budget.** Spent plus reserved never exceeds the cap, even under concurrent calls. The budget is shared through an
  `Arc`. Remaining never goes below zero. A reservation that is dropped unsettled is charged in full.
- **Cost.** Integer micro-dollars, rounded up once per call. An unknown model is an error, never a zero cost.
- **Retries.** Only rate limits (429), overload (503, 529) and connections refused before any byte was written are
  retried. An invalid request (400, 404, 413, 422) is never retried. A `retry-after` longer than the policy's cap ends
  the call. Waits are recorded in the entries and in the `Completion`.
- **Replies.** A reply is accepted only with `stop_reason` `end_turn`, from the requested model, with readable usage,
  within the tokens budgeted, and, for structured output, as JSON. Anything else is an error. No input panics the parser.
- **Redirects are not followed**, so the key is never resent to another host.
- **Plain HTTP is refused** for any host except `127.0.0.1` and `localhost`.

## Secret handling

- The key is read from the macOS Keychain (`org.hypertrial.anthropic` / `api-key`, the names v1 uses), through
  `/usr/bin/security` with the secret on its stdout, never in argv. Or it is read from an environment variable the caller
  names. Nothing is read from a file in the repository, and no variable is read unless named.
- `ApiKey` prints `<redacted>` in `Debug` and `Display`. It has no serializer, and its text is used only to set the
  `x-api-key` header.
- Provider messages are scrubbed of the key and of anything shaped like an Anthropic key, then shortened to 500
  characters. Error types carry no key.
- Tests use a fake key and never call the real Keychain. The Keychain path is tested through a stand-in `security`
  program.

## Limits

- **Token bound.** The input budget is the body's byte length plus 8,192 tokens. This assumes the tokenizer never
  produces more tokens than there are bytes. That assumption is not verified here. A reply that exceeds the bound is
  refused, and its usage is charged.
- **Failures and billing.** An HTTP error status is assumed to cost nothing. A timeout, a body cut short, or a failure
  after a request was written is charged the worst case, unless the reply reported usage.
- **Non-streaming only.** The request has no thinking, effort or tools. Keep `max_output_tokens` within what the
  Messages API accepts without streaming.
- **Schema.** Keywords the API rejects (`minLength`, `maxLength`, `minItems`, `maxItems`, `minimum`, `maximum`,
  `multipleOf`) are removed wherever they occur, including as property names. The request digest records what was sent.
- **Allow rule.** It checks the declared inclusions only. The crate cannot see what the prompt text contains.
- **Log failure.** Entries are written after each attempt, not before it, so a crash during an attempt leaves no entry
  for that attempt. If the sink fails, the call returns `CallError::Log`, and a reply that arrived is discarded. Its
  spend is kept. A retry is abandoned, and the reservation is settled at what was charged so far.
- **Overspend.** A provider that reports more usage than the request allowed is refused, its usage is recorded in full,
  and the budget then refuses everything.

## Models and prices

Model ids are configuration. The crate hard-codes no model logic: a `Request` names its model, and that model must
have a price in the table.

`data/prices.json` lists `claude-haiku-5-5`, `claude-sonnet-5-5` and `claude-opus-5-5`. Those are the ids v1 used
(`src/hypertrial/agent_claude.py`, `pricing.py`). **They are not confirmed against Anthropic's published model list**,
which could not be checked offline for this change. Confirm each id, and its prices, before a run.

The table records an effective date (`2026-12-11`) and a source. Input and output prices come from v1, which cites the
claude-api skill model table. **Cache prices are not in v1.** They are set at 1.25 times input for writes and 0.1 times
input for reads, and are unconfirmed. This crate sends no cache controls, so cache tokens should be zero. A caller may
load another table with `PriceTable::from_json`. Rates are micro-dollars per million tokens.
