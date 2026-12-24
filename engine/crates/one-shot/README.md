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
error is a bad command line, a transfer log that is not empty or is a link, a workspace that cannot be read, a key that cannot
be read, a name with a control character, a link for `change.diff`, `revision1/` or `change/`, a sent file or the diff with a
source-header line, and an empty diff while the trees differ.

## The key

The key is read by the engine's own Keychain read in `hypertrial-model` (decision O104): the Security framework, not
`/usr/bin/security`, for the item `hypertrial-openai` / `openai` only. macOS asks for it the first time. This program is a
separate file, `hypertrial-one-shot`, so it needs its own signing step before "Always Allow", as the model README describes
for `hypertrial` (its paragraph on signing before "Always Allow"): `codesign -f -s - --options runtime <path to the
hypertrial-one-shot file>`, then `codesign -dv <the same file> 2>&1 | grep flags` must show `runtime`. Then the owner's
"Always Allow" is needed for this program too, and it is not the engine's answer.

The read waits at most 120 seconds for that answer. A read with no answer in 120 seconds ends with exit 2, and the message is
the Keychain's (`error: the API key could not be read: the secret store could not be read: the Keychain did not answer in
time`). A missing, refused or unreadable item also ends with exit 2. Nothing is sent or written in those cases. The key is read
before the request and the budget are looked at, so an unreadable key is exit 2 even when the call would not be sent.

## Input

The workspace holds `revision1/`, `change/` and `change.diff`. Another top-level entry is named in `input.ignored`, and not read.

- Sent: files whose names end in `.py`, `.md` or `.rst`, as UTF-8, and not empty. These are the engine's own rule. Every other
  entry of `revision1/` and of `change/` that is not sent is listed by its tree, its path and its size. Each side is named on
  its own side only: a `revision1/` entry is marked `removed` only when `change/` has no such file; a `change/` entry is marked
  `added` or `changed`, and a `change/` entry identical to its `revision1/` entry is not named. A removed file whose text was
  sent is in the output's `removed` list. A `.git` directory is left out, and a symbolic link is listed on its side, never
  followed.
- The request is one user message whose first part is the prompt file's text as it is, the fixed paragraph and three lists
  (removed, not shown, links). The paragraph opens: "Where the text above says to read files with tools, read them below
  instead: there are no file tools." Then come the diff, sent as a source named `change.diff`, then the sent files of
  `revision1/`, then the sent files of `change/` that differ or are new. Each file is a gateway source with its path
  (`revision1/...`, `change/...`). An empty diff is not a source; the first list's line says it is empty, or that the two trees
  are identical.
- A name with a control character (a line break included) in either tree, and a `change.diff`, `revision1/` or `change/` that is
  a link, stop the program with exit 2 before anything is sent. A link is never followed.
- A sent file, or the diff, with a line that starts with `--- source ` stops the program with exit 2 before anything is sent,
  because the gateway writes that line before each source and does not escape content.
- A prompt or diff that is not UTF-8 is not sent (outcome `not-sent`, exit 3).

## Output

One JSON object on standard output, `format` `hypertrial-one-shot/1`. Outcomes:

- `completed`: a non-empty `review` in the schema `{"review": string}`.
- `refused`: the model declined. `cut-off`: the output limit ended the answer. `malformed`: the answer is not the schema's,
  or the reply's model or tier is wrong, or the review is empty or only white space. The attempt is charged, and it is not
  asked for again.
- `budget`: the worst case does not fit `--max-dollars`, first or for a retry. Nothing is sent when it is the first check.
- `not-sent`: the gateway refused the request, or nothing was charged for a failure before any byte was sent (`Transport` with
  `before_send`, `CredentialUnreadable`, or an encoding failure). A key that cannot be read is exit 2, not `not-sent`.
- `failed`: everything else, including a provider error after a charge, a bound violation (`BoundExceeded`), and a transfer log
  that could not record the call.

`spent_usd` is the transfer log's charge for every attempt of the run, with six digits. `attempts` counts the attempts the
transfer log holds for the call: the intent written before each attempt, and its outcome. `request_id` is that of the last
attempt, read from the transfer log that the call wrote.

## Decisions the spec left open

- `effort` is `hypertrial_model::REASONING_EFFORT` (`xhigh`) on every outcome. The model crate exposes it for this program
  only; a test checks that the request body sends the same value.
- The removed files whose text was sent are in `removed`, as the request's "removed" list shows them. Every other removed file
  and every file that is not sent is in `not_shown`, with its mark only where it has one.
- An empty file is not sent (the gateway refuses an empty source). It is listed.
- `BoundExceeded` is `failed`, with `review` null: the spec defines `budget` only for a reservation that does not fit. The model
  and usage the reply gave are reported, because the error carries the reply. A failed reply that exceeded the bound carries
  neither, so both are null.
- `model_replied` is null for a reply that names a different model. The model crate's error carries no name for that reply, and
  the crate is not changed for this program.
- `CallError::Log` is `failed`. The error does not say whether the intent or the outcome could not be written, and only the
  outcome write can follow a billed reply, so `not-sent` cannot be assumed.
- The reasoning limit: `max_output_tokens` is 8,192 in the request; the provider adds 24,576. The overall retry deadline is 3,600
  seconds, as the engine's `OPENAI_DEADLINE`.
- `files_sent` and `bytes_sent` count the workspace's sent files; the diff is a source of its own and is in neither.
- An empty diff with trees that differ is exit 2 (the trees are then not identical, and nothing is sent).
- The allow rule accepts a path by its name's suffix (a predicate, not globs), so a sent file in a dot directory is allowed.

## Tests

`cargo test --locked -p hypertrial-one-shot`: `tests/reads.rs` runs the program, `tests/request.rs` builds the request, and
`src/lib.rs` has unit tests for the allow rule and the zero-charge rule. The tests use a loopback stub on 127.0.0.1 with a fake key from
`hypertrial_model::fake::FakeStore`, and `OpenAiProvider::with_loopback_base_url_for_tests`. Their dev-dependency enables the
model's `fake` and `loopback-test` features; a normal build has neither. Nothing reads the Keychain or reaches
`api.openai.com`. The golden request is `tests/golden/request.json`; regenerate it only with `ONE_SHOT_UPDATE_GOLDEN=1`.
