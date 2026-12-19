# hypertrial-model

The model side of the v2 engine: a provider interface, the Claude provider over the Anthropic Messages API, the API key
from the macOS Keychain or a named environment variable, a price table with integer cost, a shared budget, a transfer
log, and the gateway that joins them (V2-020, V2-023; `docs/v2-plan.md` Phase 1).

The crate does no file I/O and reads no clock. The caller supplies the transfer sink, the allow rule, the timestamp and
any price table. Its only network access is the provider's HTTPS call, which tests never make.

**The API is unstable** until the schema freeze at the end of Phase 2 of `docs/v2-plan.md`.

## Shape

- A `Request` is made of `Message`s, and each message is made of `Part`s. A `Part::Text` is free prompt text and names no
  source. A `Part::Source` is an included source (a repository path or a record) with the bytes sent for it. The
  declared inclusions are read from the `Source` parts (`Request::inclusions`), so they cannot differ from what is
  encoded.
- `Provider` encodes a `Request` into the exact bytes it sends (`encode`) and makes one attempt (`exchange`). Its
  `Attempt` has no public constructor.
- `Gateway::call` is the only way to reach a provider. It checks the allow rule, prices the call, reserves the worst
  case from the `Budget`, writes an intent before each attempt, makes attempts under a `RetryPolicy`, settles the budget,
  and writes an outcome after each attempt. It returns a `Completion` with the `Response`, the cost, the attempts and
  the waits.
- `spend_so_far` reads a log's events and returns the spend they record. An intent with no outcome is charged its
  reserved worst case. `Budget::resumed` starts a budget from that spend, so a restarted run cannot pass the cap.
- `Completion::provenance` gives the `hypertrial_contracts::Provenance` for records the call wrote. `total_cost` sums
  several records and counts each call once.
- `fake` (feature `fake`) is a scripted provider for other crates' tests. It still goes through `Gateway`.

## What the crate enforces

- **Declared inclusions are the encoded sources.** The allow rule checks exactly the `Source` parts of a request. A
  source cannot be sent without being declared, because the declaration is the part itself.
- **The allow rule does not read free text.** `Part::Text` names no source, so the rule cannot see a path or record that
  a caller writes into prompt text. Put sources in `Part::Source`, and keep free text free of sources you have not
  checked.
- **Nothing is sent before its intent is logged.** Each attempt first writes an intent with the request's digest, length,
  destination, reserved worst case and inclusions. If that write fails, nothing is sent, and the call returns
  `CallError::Log`.
- **Refusals send nothing.** A request is refused before sending when it is invalid, when a source is not allowed, when
  the model has no price, when its worst-case cost exceeds the remaining budget, or when its call id was already used
  by this gateway. A refused call writes one outcome entry, except a reused call id, which writes none.
- **Exact bytes.** The intent and outcome record the SHA-256 and length of the exact request body. Encoding is
  deterministic: JSON objects are written with sorted keys, and a golden test pins the bytes.
- **Budget.** Spent plus reserved never exceeds the cap, even under concurrent calls. A reservation that is dropped
  unsettled is charged in full. A settled call can exceed its reservation only if the provider reports more usage than
  the request's bounds allow, and that overrun is recorded.
- **Cost.** Integer micro-dollars, rounded up once per call. An unknown model is an error, never a zero cost. Cache
  tokens are priced only when the table confirms the cache prices for that model; until then, a reply that reports
  cache tokens is charged the worst case. The builtin table confirms none.
- **Billing by outcome.** A refused connection, a failed name lookup, a 400, 401, 403, 404, 413, 422, 429, 503 or 529
  is charged nothing. Any other status, a timeout, a connection that failed after a request was written, a reply from
  another model, and a reply cut short are charged the worst case, unless the reply reported usage. A reply that
  reports usage is charged that usage.
- **Retries.** Only rate limits (429), overload (503, 529) and connections refused before any byte was written are
  retried. An invalid request is never retried. A `retry-after` longer than the policy's cap ends the call. A backoff is
  jittered between half and all of its base, from the call id and attempt, so it is the same on every run. The overall
  deadline counts each attempt at the provider's time limit and each wait; the crate reads no clock, so this is an
  accounted bound, not a measurement.
- **Replies.** A reply is accepted only with `stop_reason` `end_turn`, from the requested model, with readable usage,
  within the tokens budgeted, and, for structured output, valid against the requested schema. `max_tokens` and `refusal`
  are typed errors and never parsed. No input panics the parser.
- **The schema.** A schema outside the supported subset is refused before sending. The subset is `type` (string,
  integer, boolean, object, array), `properties`, `required`, `additionalProperties`, `items`, `enum`, the constraints
  `minLength`, `maxLength`, `minItems`, `maxItems`, `minimum`, `maximum` and `multipleOf`, and annotations. The constraints
  are removed from the request, because the API rejects them, and checked against the reply here. Keywords are removed
  only where a schema is expected, so a property named `minimum` is kept.
- **Endpoint.** `ClaudeProvider::new` sends only to `https://api.anthropic.com`. Other origins are reachable only through
  `with_loopback_base_url_for_tests`, which accepts `127.0.0.1`, `::1` and `localhost`, and nothing else. A URL with
  userinfo, a path, a query, a fragment or a trailing-dot host is refused.
- **No redirects, no proxies.** Redirects are not followed, so the key is never resent elsewhere. Proxy environment
  variables (`ALL_PROXY`, `HTTPS_PROXY`, `NO_PROXY`) are not read.
- **Logging.** The HTTP client's debug logs print only a fixed list of non-sensitive headers, so `x-api-key` is not
  logged. The crate installs no logger.

## Secret handling

- The key is read from the macOS Keychain (`org.hypertrial.anthropic` / `api-key`, the names v1 uses), through
  `/usr/bin/security` with the secret on its stdout, never in argv. Or it is read from an environment variable the caller
  names. Nothing is read from a file in the repository, and no variable is read unless named. A Keychain command that
  does not answer within 30 seconds is killed.
- `ApiKey` prints `<redacted>` in `Debug` and `Display`. It has no serializer and is not `Clone`. Its text is used only to
  set the `x-api-key` header. On drop its buffer is overwritten with zeros. This is best effort: copies the operating
  system or the HTTP client made are not reached.
- Provider messages are scrubbed of the key and of anything shaped like an Anthropic key, then shortened to 500
  characters. Error types carry no key.
- Tests use a fake key and never call the real Keychain. The Keychain command is tested in the crate's unit tests through
  a stand-in program.

## Limits

- **Token bound.** The input budget is the body's byte length plus 8,192 tokens. This assumes the tokenizer never
  produces more tokens than there are bytes. That assumption is not verified here. A reply that exceeds the bound is
  refused, and its usage is charged.
- **Output cap.** A non-streaming request may ask for at most 16,384 output tokens (`MAX_OUTPUT_TOKENS`). This is a cap
  the crate sets so that one attempt stays within its time limit. It is not a figure taken from the API documentation.
- **Deadline.** The default overall deadline is 1,200 seconds. It is accounted, not measured (see above).
- **Non-streaming only.** The request has no thinking, effort or tools.
- **Log failure after a billed reply.** If the outcome cannot be written after a reply arrived, the reply is discarded and
  `CallError::Log` carries the cost. The intent for that attempt stays in the log, so `spend_so_far` charges it its
  reserved worst case, which is at least what was billed.
- **Allow rule.** Path matching uses glob with `**` not crossing directories, and a `*` or `**` does not match a dot-file
  unless the pattern writes the dot. It checks declared sources only (see above).
- **Call ids.** A gateway refuses a call id it has already used. A new gateway in a new process does not know earlier
  ids. Replaying the log with `spend_so_far` rejects a call that repeats an attempt number.

## Before the first live call

One supervised live call is needed before the provider is trusted. It must confirm each of these, and record the answers
in the phase notes:

1. The structured-output request field, `output_config.format` with `type` `json_schema`, is accepted over raw HTTP for
   the chosen model, and the reply's JSON matches the schema.
2. The request-id response header name (`request-id`) is the one the API sends.
3. Extended thinking is off by default for the chosen models, and no thinking field is sent.
4. Each model id (`claude-haiku-5-5`, `claude-sonnet-5-5`, `claude-opus-5-5`) is accepted, and the reply's `model` field
   echoes the id requested.
5. The measured input tokens for a request are no more than its body's byte length plus 8,192.
6. The prices in `data/prices.json` match the published list, and the cache write and read prices are confirmed. Until
   they are, a reply with cache tokens is charged the worst case.

## Models and prices

Model ids are configuration. The crate hard-codes no model logic: a `Request` names its model, and that model must
have a price in the table.

`data/prices.json` lists `claude-haiku-5-5`, `claude-sonnet-5-5` and `claude-opus-5-5`. Those are the ids v1 used
(`src/hypertrial/agent_claude.py`, `pricing.py`). **They are not confirmed against Anthropic's published model list**,
which could not be checked offline for this change. Confirm each id, and its prices, before a run.

The table records an effective date (`2026-12-11`) and a source. Input and output prices come from v1, which cites the
claude-api skill model table. **Cache prices are not in v1.** They are set at 1.25 times input for writes and 0.1 times
input for reads, and are unconfirmed, so every model's `cache_confirmed` is false. A caller may load another table with
`PriceTable::from_json`, and may set `cache_confirmed` to true for a model whose cache prices it has checked. Rates are
micro-dollars per million tokens.
