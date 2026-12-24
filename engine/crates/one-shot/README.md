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

Exit codes: `0` completed, `3` any other outcome, `2` a usage error (one `error:` line on standard error, no object). A usage
error is a bad command line, a transfer log that is not empty, a workspace that cannot be read, and a key that cannot be read.

## The key

The key is read by the engine's own Keychain read in `hypertrial-model` (decision O104): the Security framework, not
`/usr/bin/security`, for the item `hypertrial-openai` / `openai` only. macOS asks for it the first time. This program is a
separate program, so the owner's "Always Allow" is needed for it too. The read waits at most 120 seconds for that answer. A
read with no answer in 120 seconds, or a missing, refused or unreadable item, ends with exit 2, and the message is the
Keychain's (`error: the API key could not be read: the secret store could not be read: the Keychain did not answer in time`).
Nothing is sent or written in that case.

## Input

The workspace holds `revision1/`, `change/` and `change.diff`. Another top-level entry is named in `input.ignored`, and not read.

- Sent: files whose names end in `.py`, `.md` or `.rst`, as UTF-8, and not empty. These are the engine's own rule. Every other
  file is listed by path and size, with its change marked. A `.git` directory is left out, and a symbolic link is listed, never
  followed.
- The request is one user message whose first part is the prompt file's text as it is, the fixed paragraph and three lists
  (removed, not shown, links). Then come the diff, sent as a source named `change.diff`, then the sent files of `revision1/`,
  then the sent files of `change/` that differ or are new. Each file is a gateway source with its path (`revision1/...`,
  `change/...`). An empty diff is not a source; the first list's line says it is empty.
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

- `effort` is `hypertrial_model::REASONING_EFFORT` (`xhigh`) on every outcome. The model crate exposes it for this program
  only; a test checks that the request body sends the same value.
- `not_shown` holds the removed files too, as the request's "removed" list does, sent or not.
- An empty file is not sent (the gateway refuses an empty source). It is listed.
- `BoundExceeded` is `failed`, with `review` null: the spec defines `budget` only for a reservation that does not fit.
- `CallError::Log` is `failed`. The error does not say whether the intent or the outcome could not be written, and only the
  outcome write can follow a billed reply, so `not-sent` cannot be assumed.
- The reasoning limit: `max_output_tokens` is 8,192 in the request; the provider adds 24,576. The overall retry deadline is 3,600
  seconds, as the engine's `OPENAI_DEADLINE`.
- `files_sent` and `bytes_sent` count the workspace's sent files; the diff is a source of its own and is in neither.
- The allow rule accepts a path by its name's suffix (a predicate, not globs), so a sent file in a dot directory is allowed.

## Tests

`cargo test --locked -p hypertrial-one-shot`. The tests use a loopback stub on 127.0.0.1 with a fake key from
`hypertrial_model::fake::FakeStore`, and `OpenAiProvider::with_loopback_base_url_for_tests`. Their dev-dependency enables the
model's `fake` and `loopback-test` features; a normal build has neither. Nothing reads the Keychain or reaches
`api.openai.com`. The golden request is `tests/golden/request.json`; regenerate it only with `ONE_SHOT_UPDATE_GOLDEN=1`.
