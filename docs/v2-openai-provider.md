# Hypertrial v2: the OpenAI provider

Written 2026-12-24, before the code. The owner approved it that day: OpenAI is a normal provider of the engine, chosen on the command line. The second-model challenge stays [deferred](v2-phase-2.md#second-model-challenge-v2-006). Decisions O101 to O103 in [`v2-orchestration.md`](v2-orchestration.md) point here.

The facts about OpenAI's API are from its documentation, read 2026-12-24 (`developers.openai.com/api/docs`, `developers.openai.com/api/reference`, and the published `openai-openapi` specification). Items marked **unconfirmed** are not stated there, and the first live call checks them.

## Scope

- One provider, `openai`, behind the existing `Provider` trait of `engine/crates/model`, and one model, `gpt-6.1-terra`, at reasoning effort `xhigh`. The owner chose both.
- Claude stays the default. Its request bytes, prices, reservations, credentials and messages do not change, except that a resume may no longer change the model (see [Runs](#runs-record-the-provider-and-the-model)).
- The prompts, the reply schemas and the stages do not change.
- Files of `waiting-queue` and `ledger` may be sent to OpenAI (owner, 2026-12-24). The allow rule still decides which files of a target a call may name.

## The request

`POST https://api.openai.com/v1/responses`, with `Authorization: Bearer <key>` and `Content-Type: application/json`. The host is fixed, there is no proxy and no redirect is followed, as for Claude. The body has these fields and no others:

| Field | Value |
|---|---|
| `model` | the model of the call |
| `input` | the messages, each `{"role", "content"}` with the text the Claude request would carry. A system text that is not empty is a first message with the role `developer` |
| `text.format` | with a schema: `{"type": "json_schema", "name": "answer", "strict": true, "schema": ...}`. Without one, `text` is left out |
| `reasoning` | `{"effort": "xhigh"}`. No summary is asked for |
| `max_output_tokens` | the output limit below |
| `store` | `false` |
| `stream` | `true` |
| `service_tier` | `"default"`. Left out, the project's setting applies, and it could be a tier at twice the price |
| `prompt_cache_options` | `{"mode": "explicit"}`, with no breakpoint, so nothing is written to or read from a cache |

Encoding is deterministic, with sorted keys, and a golden test pins the bytes.

**Schema.** The schema sent is the caller's with the constraints removed that the Claude request also removes, and the reply is checked here against the full schema. Before any send, `encode` refuses a schema that strict mode does not take: a root that is not an object, an object without `additionalProperties: false`, a property that is not in `required`, a node without a `type`, an object without `properties` or `required`, a `required` name that is no property or stands twice, an array without `items`, an empty `enum`, a boolean in place of a schema (other than that `false`), a `default` or `examples`, or more than 10 levels of nesting. The root is level 1, and each `properties` value and each `items` is one level deeper. A test runs every reply schema of the engine through this check.

**Output limit.** Reasoning tokens are billed as output and count toward `max_output_tokens`, and OpenAI suggests at least 25,000 for a start. The provider sends the request's limit plus 24,576, so the engine's 8,192 becomes 32,768. `Provider` gets a method that gives the most output tokens an attempt may bill. Its default is the request's own limit, so Claude is unchanged. The gateway uses it for the reservation and for the check of the reply, so the budget covers the reasoning.

**Time limit.** 900 seconds for an attempt, plus the name lookup. The live port gives this provider a retry deadline of 3,600 seconds, because the deadline counts each attempt at its limit and the default of 1,200 would never allow a retry. The largest reply body is 32 MiB.

## The reply

A 200 must be an event stream (`text/event-stream`). It is framed and parsed by the rules the Claude stream has: the public framing, UTF-8, the strict JSON parser, and an `event:` name that agrees with the data's `type`. The whole stream is read before anything is judged, up to its end, to the size limit or to a failed read. As for Claude (O98), a terminal event that arrived whole stands even if the connection then fails or stays open until the time limit.

- The stream ends with one terminal event, `response.completed`, `response.incomplete` or `response.failed`. It carries the whole response, and only that response is used. The other events must parse and are otherwise ignored, so an event type this crate does not know is accepted.
- An event after the terminal one is malformed, and it is charged the terminal event's usage. The data `[DONE]` is allowed after it, and nowhere else. An `error` event is malformed. A stream with no terminal event was cut short.
- `status` must agree with the terminal event.
- A reply that holds the key in use, in its raw bytes or in any decoded string, is refused as malformed, as for Claude.

Two checks come first, for every terminal event and before the table below: the price tier and the model. Whatever the event is, a reply that fails either one is malformed with no usage, so the attempt is charged its worst case, and the run stops at the call.

- **Price tier.** `service_tier` must be `default`. Any other value, or none, fails, because the prices here are not that tier's. At a tier of twice the price that charge could be below the bill only if the reply used more than half of what was reserved. The budget cannot rule that out, so the first live call checks the value.
- **Model.** `model` must be the requested id or one the price table lists for it.

| Response | Result |
|---|---|
| `completed` | The answer, when the rules below hold |
| `incomplete`, reason `max_output_tokens` | `Truncated`, with its usage. The engine asks again in smaller parts where it can (O87, O99) |
| `incomplete`, reason `content_filter`, or a `refusal` in the answer | `Refused`, with its usage |
| `incomplete` with any other reason, or `failed` | `Malformed`, with its usage when it has one |

**The answer.** `output` holds exactly one item of type `message`, and its `content` holds only `output_text` parts, joined in order. Items of type `reasoning` are skipped. Any other item or part is malformed, and so is an empty text. With a schema, the text goes through the strict parser and the schema check. `Refused`, `Truncated` and `Malformed` name the reply's model, so the gateway checks it too.

**Usage.** `input_tokens` includes the cached ones, so uncached input is `input_tokens` less `input_tokens_details.cached_tokens` and `cache_write_tokens`. A detail that is absent or null is zero, and details above the total are malformed. `output_tokens` already includes the reasoning tokens, so nothing is added. No count is taken from a stream that has no terminal event.

**Diagnostics.** The provider keeps the last reply's model, tier, status, reasoning-token count and content type, whatever the result was. For an error reply it keeps the HTTP status and the error's `type` and `code`, so that one failed call says why, and never the API's own text. A caller takes a shared handle to them from the provider before it makes the gateway, so the `Provider` trait does not change for this. Each text is under the identifier rule, or `invalid`. The content type is its media type without parameters, and for it `/` and `+` are allowed too. They are not in `Response`, `Usage` or the transfer log, whose formats do not change. The live probe prints them.

**Request id.** The header `x-request-id`, under the same identifier rule as Claude's.

**Errors.** The body's `error.message` is scrubbed as Claude's is.

| Status | Error | Tried again |
|---|---|---|
| 400, 404, 413, 422 | `InvalidRequest` | no |
| 401, 403 | `Auth` | no |
| 429 with `error.type` `insufficient_quota`, or an `error.code` of `credit_balance_exhausted` or one that ends in `_limit_exceeded` but is not `rate_limit_exceeded` | new: `SpendLimit`, "the provider account is out of credit or at a spending limit" | no |
| other 429 | `RateLimited`, waiting for `retry-after-ms`, else `retry-after` | yes |
| 503, unless `x-should-retry` is `false` | `Overloaded` | yes |
| any other | `Api` | no |

`SpendLimit` is logged under the existing class `api`, so the log's format does not change. No status is confirmed to cost nothing, so each is charged the worst case, as for Claude.

## Prices

In US dollars per million tokens, standard tier, from OpenAI's pricing page and the page of the model, read 2026-12-24:

| Model | Prompt | Input | Cached input | Cache write | Output, reasoning included |
|---|---|---|---|---|---|
| `gpt-6.1-terra` | up to 272,000 tokens | 1.00 | 0.05 | 1.25 | 5.00 |
| | above | 2.00 | 0.10 | 2.50 | 7.50 |

- The higher rates apply to the whole request. The regional endpoints cost 10% more and are not used.
- The price table gets a `source` and an `effective_date` for a model, beside the table's own, which stay for the Claude entries. The cache prices are published, so `cache_confirmed` is true. `zero_status_confirmed` is not.
- OpenAI lists no dated version of this model, so its behaviour could change under the same name. The run's journal and its manifest hold the model that each accepted reply names. The transfer log holds the model that was asked for.
- Input is still bounded by the request's bytes plus 8,192. That a token is never less than a byte is an inference for this tokenizer, and a reply above the bound stops the run, as before.

## The key

- Keychain service `hypertrial-openai`, account `openai`, read once at preflight. There is no environment variable and no other source on the command line.
- **The engine reads this item itself** (decision O104), through the system's Keychain interface, and not through `/usr/bin/security`. macOS then names the engine in its question, and the owner's "Always Allow" is meant to hold for that program alone. Through `security` it would let every program that can run `security` read the key without a question. Claude's key is still read through `security`, as before.
  - The library is `security-framework`, used through its safe functions only, and built for macOS only. On another system the read fails with a message that says that the OpenAI key needs the macOS Keychain.
  - The read waits at most 120 seconds for the owner's answer, and then fails as `the Keychain did not answer in time`. The system call cannot be stopped, so it runs on a thread of its own, which is left behind when the time is up. The command then ends with its usual error for a key it could not read, which ends the thread. Nothing has been written or sent by then. "Deny" fails at once.
  - A missing item, a refusal, a locked keychain and an item that is not text each keep the message they have today. No message holds the key or any part of it. The copies that the engine owns are cleared after use. The system library's own copy is released without being cleared.
  - **Signing before "Always Allow".** Each program that reads the key is a separate file with its own "Always Allow": the engine, `hypertrial`, and the reader, `hypertrial-one-shot`. Each is first signed, once, ad hoc, with the hardened runtime: `codesign -f -s - --options runtime <file>`. Signing changes the identity that macOS remembers, so it comes first. `codesign -dv` must then show the `runtime` flag for each file (for example `flags=0x10002(adhoc,runtime)`). The file is not changed afterwards. A rebuild makes a new file, which is signed again, and macOS is expected to ask again for it. A build that only the linker signed (`flags=0x20002(adhoc,linker-signed)`) has no hardened runtime, and the limit below applies to it.
  - **Access Control check.** The item's Access Control list holds no program, or only the signed engine and the signed reader, each after its own "Always Allow". It must not hold `security`, and "Allow all applications to access this item" must be unchecked. The save command refuses an empty paste before it deletes the old item, so an empty paste leaves the item as it was.
  - **Unconfirmed:** how long an "Always Allow" lasts, and whether macOS ties it to the signed file. The check below settles it.
  - **What this does not stop.** Any program that runs as the owner can start the allowed engine. The engine then sends to OpenAI what its rule for files allows, and spends within the `--max-dollars` it is given, which counts for one state directory: another directory starts another budget. So the key itself is safer than through `security`, and its use is not. The limit set on the OpenAI account is the last guard. A program with the rights to read the engine's memory could also get the key.
  - **A build that only the linker signed.** It has no hardened runtime, so any program that runs as the owner can start it with `DYLD_INSERT_LIBRARIES` set and run its own code inside it. Such a program runs inside the allowed engine, so it is expected to be able to get the key, whatever the answer to the prompt. Measured on a scratch copy of the CLI binary with `hypertrial version`, which reads no key: the linker-signed copy loaded an injected library and printed its line; the copy signed with `--options runtime` ran normally and loaded nothing.
  - The one-shot reader ([`v2-one-shot-reader.md`](v2-one-shot-reader.md)) is another program, so the owner answers once for it too.
  - **Check with the owner, before the gate, at no cost.** It uses the exact build that the gate will use, and a `revise` with the new checks on a copy of a finished base. The copy must hold the base's transfer log, and `--max-dollars` is exactly what that log has spent; the script that runs the check refuses to start otherwise, because without the log the budget would be free to spend. The runner must be up, because its check comes before the key. The key is read, the stored checks run, and the first model call does not fit, so nothing is sent. The review is still written, with exit 0, and its `new_checks.stopped` names the budget; the transfer log is unchanged. The owner checks the item's Access Control tab in Keychain Access: the list holds no program, or only the signed engine, and never `security`, and "Allow all applications to access this item" is unchecked. The owner answers "Always Allow" the first time, and never when the question names `security`. The same command on a second copy must then ask nothing. The reader is checked in the same way, with a `--max-dollars` below its reservation, and ends with the outcome `budget` (exit 3). If a second run asks again, the answer does not last, and the gate waits for another way.
- An OpenAI key starts with `sk-`, not with `sk-ant-`, is 20 to 300 characters long with that prefix, and has only letters, digits, `-` and `_`. OpenAI does not publish the form (**unconfirmed**). A Claude key is refused for this provider, and an OpenAI key for Claude, before anything is sent. The message for a key of the wrong form names the form of its provider, and never the key.
- **Redaction.** For both providers, text from a provider is cleared of the key in use, of anything that starts with `sk-ant-` (as today), and of any `sk-` that does not follow a letter or digit and is followed by at least 16 letters, digits, `-` or `_`. An identifier that holds one is recorded as `invalid`.
- The macOS prompt of `security add-generic-password -w` keeps only 128 characters, which cuts an OpenAI key short, and the API then answers 401. A key of exactly 128 characters is therefore refused at preflight, with a message that says so. The README gives a way to save a longer key that keeps it out of command arguments and shell history.

## Command line

- `--provider anthropic|openai`, for `build` and for the new-checks step of `revise`, with the default `anthropic`. Any other value is a usage error.
- `openai` takes `--credentials keychain`. With `ant`, or with `--ant-profile`, it is a usage error.
- `--provider` alone does not turn on the new checks of `revise`: like the other model flags, it needs `--model` and `--max-dollars`.
- `--model` must be a model of the provider. A model of the other provider, or one without a price, is a usage error in every model mode, before anything is written. For Claude, a model without a price is found when it is found today. The price table names the provider of each model.
- The hints that name the flags of a resume name `--provider openai` when the run began with it, as its `run` line says, and not from the flags of the command that prints the hint. For Claude they do not change.
- A key that OpenAI refuses prints `the API rejected the key (status N)`, as for Claude.

## Runs record the provider and the model

- The `run` line, the first of a run's index, gets a field `model`: `{"provider", "model", "effort"}`. `effort` is `xhigh` for OpenAI and null for Claude, whose request carries none. A run line's `effort` may hold any other text or null, and `verify` and the readers accept it; a resume whose effort differs from the run's is refused as a usage error (exit 2), as for the provider and the model, so an effort change in the code does not make an existing store fault. `ModelCalls` gets a method that states the three. Both `build` and the new-checks step write the field, in every model mode.
- A resume whose provider, model or effort differs is refused as a usage error (exit 2), naming what the run began with. Nothing is written or sent first. The one exception is the target's transfer log, which a live port may create empty, as today.
- A run line without the field is from before this change. It counts as `anthropic` with no effort. Its model is the one its last transfer with the outcome `replied` names; other outcomes are journaled as `unknown` or `none` and do not count. With no such transfer, any Claude model may resume it. `verify` accepts such a line, and refuses a `model` field of another shape.
- **This changes Claude in one way.** Until now a resume could name another model. The owner asked that it cannot.
- A new run may use another provider than the build it starts from: a `revise` with OpenAI may start from a base that Claude built. The budget is still one per target, over both providers.
- The build key and the request key do not change, so a finished run stays valid. Repeating a finished `revise` without `--resume` returns the stored report without a call, whatever the flags say. The same holds with `--resume` when its run is already finished, as today. A run that still has to be finished follows the rule above.

## The first live call

The live probe (`engine/crates/model/tests/live_probe.rs`) takes `HYPERTRIAL_LIVE_PROBE_PROVIDER`, `anthropic` when it is not set. The probe's cap is at most $1.00 for `anthropic` and at most $0.25 for `openai`, and a larger amount is refused before any credential is read. One supervised call, with a cap of $0.25 and only after the owner's yes, must show:

1. The request is accepted, the answer matches the schema, and `gpt-6.1-terra` is open to the account.
2. The model name the reply gives. If it is another id, the call fails as malformed and is charged. The id is then added to the price table by a reviewed change.
3. `service_tier` is `default`, and the cached and written counts are zero.
4. The input tokens are within the bound.
5. The request id arrives in `x-request-id` and is readable.
6. The stream ends as described, and the reply's content type is `text/event-stream`.

The probe prints the provider's diagnostics beside its report, on success and on failure, so one call is enough to learn the model name, the tier and the reasoning tokens. Reasoning tokens are part of `output_tokens`.

One short call does not show whether 32,768 tokens are enough. In the first practice run the number of cut-off answers is read before the rest of the budget is used.

## Verification

- Loopback tests with fake keys for every row of the tables above, for a stream cut at each stage, for another tier or model on each terminal event, for the diagnostics on a success and on a reply from another model, for a connection that stays open after the terminal event, for a key in the raw bytes and in an escaped string, for the time limit, and for a call the budget cannot cover, which is not sent.
- The reservation is `(bytes + 8,192)` at the dearest input rate plus 32,768 at the output rate, with the long-prompt rates when the bound is above 272,000 tokens.
- Claude's golden request bytes, reservations and wire tests pass unchanged.
- End to end, over a loopback stub: a build and a `revise` with OpenAI; a resume with each of the three changed, which writes nothing; a resume of a run line without the field, with one model in its journal, with two, and with no reply; a repeat's hint for an OpenAI run; and a `revise` with OpenAI from a Claude base.
- A fake OpenAI key is in no output, error, log or stored file of any of these.
- `make check` passes on the exact tip.
