# hypertrial-one-shot

One read of a code change by an OpenAI model, for the comparison of Gate 2A. It is a measuring tool, not a command of
`hypertrial`. The specification is [`docs/v2-one-shot-reader.md`](../../../docs/v2-one-shot-reader.md) (decision O105). The
provider, key, prices, limit, retries, redaction and transfer log are the `hypertrial-model` crate's. This crate has no HTTP
code and no price of its own.

## Use

```
hypertrial-one-shot --workspace <dir> --prompt-file <file> --provider openai --model <id> \
    --max-dollars <usd> --transfer-log <file> --credentials keychain
```

Every flag is required and given once. `--provider` is `openai` and `--credentials` is `keychain`. The transfer log must not
exist or must be empty: the program creates it, and one log belongs to one run.

Exit codes: `0` completed, `3` any other outcome, `2` a usage error (one `error:` line on standard error, no object).

## Input

The workspace holds `revision1/`, `change/` and `change.diff`. Another top-level entry is named in `input.ignored`, and not read.

- Sent: files whose names end in `.py`, `.md` or `.rst`, as UTF-8, and not empty. These are the engine's own rule. Every other
  file is listed by path and size, with its change marked. A `.git` directory is left out, and a symbolic link is listed, never
  followed.
- The request is one user message: the prompt file's text as it is, the fixed paragraph, the diff, the sent files of
  `revision1/`, the sent files of `change/` that differ or are new, and then three lists (removed, not shown, links). Each file
  is a gateway source with its path (`revision1/...`, `change/...`).
- A sent file, or the diff, with a line that starts with `--- source ` stops the program with exit 2 before anything is sent,
  because the gateway writes that line before each source and does not escape content.
- A prompt or diff that is not UTF-8 is not sent (outcome `not-sent`, exit 3).

## Output

One JSON object on standard output, `format` `hypertrial-one-shot/1`. Outcomes:

- `completed`: a non-empty `review` in the schema `{"review": string}`.
- `refused`: the model declined. `cut-off`: the output limit ended the answer. `malformed`: the answer is not the schema's,
  or the reply's model or tier is wrong, or the review is empty. The attempt is charged, and it is not asked for again.
- `budget`: the worst case does not fit `--max-dollars`, first or for a retry. Nothing is sent when it is the first check.
- `not-sent`: the gateway refused the request, the key could not be read, or nothing was charged for a failure before any byte
  was sent (`Transport` with `before_send`, `CredentialUnreadable`, or an encoding failure).
- `failed`: everything else, including a provider error after a charge, and a transfer log that could not record the call.

`spent_usd` is the transfer log's charge for every attempt of the run, with six digits. `attempts` and `request_id` (of the
last attempt) are read from the transfer log that the call wrote.

## Decisions the spec left open

- `effort` is `null`. The OpenAI provider keeps its effort in a private constant, and the model crate exposes no accessor. The
  brief says not to add one to the model crate, so this is reported, not guessed.
- `not_shown` holds the removed files too, as the request's "removed" list does, sent or not.
- An empty file is not sent (the gateway refuses an empty source). It is listed.
- `BoundExceeded` is `failed`, with `review` null: the spec defines `budget` only for a reservation that does not fit.
- `CallError::Log` is `failed`. The error does not say whether the intent or the outcome could not be written, and only the
  outcome write can follow a billed reply, so `not-sent` cannot be assumed.
- The reasoning limit: `max_output_tokens` is 8,192 in the request; the provider adds 24,576. The overall retry deadline is 3,600
  seconds, as the engine's `OPENAI_DEADLINE`.
- The allow rule accepts a path by its name's suffix (a predicate, not globs), so a sent file in a dot directory is allowed.

## Tests

`cargo test --locked -p hypertrial-one-shot`. The tests use a loopback stub on 127.0.0.1 with a fake key from
`hypertrial_model::fake::FakeStore`, and `OpenAiProvider::with_loopback_base_url_for_tests`. Their dev-dependency enables the
model's `fake` and `loopback-test` features; a normal build has neither. Nothing reads the Keychain or reaches
`api.openai.com`. The golden request is `tests/golden/request.json`; regenerate it only with `ONE_SHOT_UPDATE_GOLDEN=1`.
