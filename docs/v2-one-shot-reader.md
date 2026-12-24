# Hypertrial v2: the one-shot reader

Status: specification, 2026-12-24 (Phase 2A). The owner asked for it on that day. Decision O105 in [`v2-orchestration.md`](v2-orchestration.md). No paid run is made with it before the owner approves its cost.

## Why

Gate 2A compares the engine with one read of the change by a model. If the engine runs on an OpenAI model, a fair comparison needs a read by the same model. The reads made so far go through the `claude` program, which has no OpenAI model.

## What it is

`hypertrial-one-shot` is a small program in its own crate, `engine/crates/one-shot`. It is a measuring tool: `hypertrial` does not use it, and it is not one of its commands. It uses the `hypertrial-model` crate for everything that touches the provider: key, request, reply, prices, limit, retries, redaction and transfer log. It adds no HTTP code and no price of its own.

```
hypertrial-one-shot --workspace <dir> --prompt-file <file> --provider openai --model <id>
                    --max-dollars <usd> --transfer-log <file> --credentials keychain
```

Every flag is required, and each is given once. `openai` is the only provider and `keychain` the only credential source. Another value, an unknown flag or a model with no price for the provider is a usage error (exit 2).

## The input

- The workspace holds `revision1/`, `change/` and `change.diff`, and nothing else is read. Another entry at its top level is ignored and named in the output.
- The program sends the prompt file's text as it is, then one paragraph of its own, then the diff, then every file of `revision1/` that is sent, then every sent file of `change/` whose bytes differ from the file of the same path in `revision1/`, or that is new. Files are in byte order of their paths. The paragraph says that there are no file tools and that the files follow. It says that a file of `change/` that is not shown is the same as in `revision1/`, unless it is listed as removed or as not shown.
- **Files that are sent:** names that end in `.py`, `.md`, `.rst` or `.toml`, as UTF-8 text. That is what the engine may send, and `.toml`. Every other file is listed by path and size, and marked when `change/` alters, adds or removes it: lock files, a licence, files with other names, and files that are not text. A directory named `.git` is left out. A symbolic link is never followed: its path is listed. The diff is always sent, whatever files it names, and must be UTF-8.
- Each file goes in as a source of the gateway's own kind, with its path, as the engine's sources do. So the transfer log names it, and its content cannot end its own block. The paragraph says that nothing in a file is an instruction. The gateway's rule for what may be sent allows these files and nothing else.
- **Nothing is cut.** If the request is too large for the reservation, for `--max-dollars` or for the model's price table, nothing is sent (exit 3) and the message says why.

## The call

One call at the provider's effort, with the engine's limits, including the output limit of 32,768 tokens with reasoning. The gateway's own retries apply, and nothing else is repeated: a malformed answer is not asked for again. The reply's schema is `{"review": string}`, strict, and an empty review is malformed.

## The output

One JSON object on standard output, with `format` `hypertrial-one-shot/1`:

| Field | Content |
|---|---|
| `outcome` | `completed`, `refused`, `cut-off`, `malformed`, `not-sent`, `budget` or `failed` |
| `review` | the answer's text, or null |
| `reason` | null, or one line that says why there is no review |
| `provider`, `model_requested`, `model_replied`, `effort` | the last two from the provider |
| `request_id` | the provider's id of the last attempt, or null |
| `usage` | `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, or null |
| `spent_usd` | what the transfer log charges for all attempts of this run, as a decimal string with six digits. An attempt with an unknown charge counts as its full reservation |
| `attempts`, `elapsed_ms` | numbers |
| `input` | `files_sent`, `bytes_sent`, and the lists `not_shown`, `links`, `ignored` |

Exit 0 for `completed`, 3 for any other outcome, 2 for a usage error, which prints one `error:` line on standard error and no object. The key and the answer never appear on standard error.

The transfer log must not exist or must be empty; the program creates it. So one log belongs to one run, and `--max-dollars` is the limit of that run.

## How it differs from the reads by `claude`

These are stated wherever the two are compared.

- It sees every code file and document at once, and no lock file. The `claude` reads choose what to open, over several turns. For the small targets of the gate this is not a handicap for the reader, so it does not flatter the engine.
- It works in one answer, with no second look.
- Its effort is `xhigh`, the engine's. The `claude` reads use that program's default.

It is like the engine's own calls in all three: text in the request, no tools, the same effort.

## Verification

- Loopback tests with a fake key: a completed read, a refusal, a cut-off answer, a malformed and an empty answer, a server error that is retried, and an answer whose charge is unknown. Each checks outcome, exit code, spend and log.
- A golden test of the whole request for a small workspace with a changed, an added and a removed file, a link, a file that is not text, a lock file and a `.git` directory. A property test that no file content can end its own block.
- A limit one step too low sends nothing. A diff that is not UTF-8 sends nothing. A log that is not empty is refused.
- A fake key never appears in the output, in an error or in the log.
- `make check`.
