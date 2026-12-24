# Hypertrial v2: the one-shot reader

Status: specification, 2026-12-24 (Phase 2A). The owner asked for it on that day. Decision O105 in [`v2-orchestration.md`](v2-orchestration.md). No paid run is made with it before the owner approves its cost.

## Why

Gate 2A compares the engine with one read of the change by a model. If the engine runs on an OpenAI model, a fair comparison needs a read by the same model. The reads made so far go through the `claude` program, which has no OpenAI model.

**What it does not change.** The Claude reads of set A stay as they were run and judged. The bars of Gate 2A keep comparing with the Opus read, as [`v2-phase-2.md`](v2-phase-2.md#gate-2a) says. A read made with this program is a condition of its own, reported beside them with no bar. Moving the engine to another model, and letting this read set a bar, are both the owner's decisions under the change rule of that document.

## What it is

`hypertrial-one-shot` is a small program in its own crate, `engine/crates/one-shot`. It is a measuring tool: `hypertrial` does not use it, and it is not one of its commands. It uses the `hypertrial-model` crate for everything that touches the provider: key, request, reply, prices, limit, retries, redaction and transfer log. It adds no HTTP code and no price of its own.

```
hypertrial-one-shot --workspace <dir> --prompt-file <file> --provider openai --model <id>
                    --max-dollars <usd> --transfer-log <file> --credentials keychain
```

Every flag is required, and each is given once. `openai` is the only provider and `keychain` the only credential source. Another value, an unknown flag or a model with no price for the provider is a usage error (exit 2).

## The input

- The workspace holds `revision1/`, `change/` and `change.diff`, and nothing else is read. Another entry at its top level is ignored and named in the output.
- The program sends one text part: the prompt file's text as it is, then one paragraph of its own, then three lists (removed files, files not shown, links). Then comes the diff, as a source named `change.diff`, then every file of `revision1/` that is sent, then every sent file of `change/` whose bytes differ from the file of the same path in `revision1/`, or that is new. Files are in byte order of their paths. The paragraph says that there are no file tools and that the files follow. It says that a file of `change/` that is not shown is the same as in `revision1/`, unless it is listed as removed, as not shown or as a link.
- **Files that are sent:** names that end in `.py`, `.md` or `.rst`, as UTF-8 text, which is the engine's own rule. Every other entry is listed by its tree, its path and its size: settings, lock files, a licence, files that are not text, and empty files. Each side is named on its own side only. An entry of `revision1/` is marked only when `change/` has no such file (removed). An entry of `change/` is marked when it is added or changed, and a `change/` entry identical to its `revision1/` entry is not named. A removed file whose text was sent is listed in the output's `removed` list, not in `not_shown`. A directory named `.git` is left out. A symbolic link is never followed: its path is listed, on the side where it is. The diff is always sent, whatever files it names, and must be UTF-8. An empty diff is not a source. If the diff is empty and the trees differ, the program stops (exit 2). If it is empty and the trees are identical, the lists say so. An empty file is listed and not sent.
- A name with a control character in either tree, a line break included, stops the program before anything is sent (exit 2). A `change.diff`, `revision1/` or `change/` that is a symbolic link stops it too (exit 2), and nothing is followed.
- Each file goes in as a source of the gateway's own kind, with its path, as the engine's sources do. So the transfer log names it. The gateway writes a line `--- source path: … ---` before each source and does not escape the content, so a file or a diff with a line that starts with `--- source ` stops the program before anything is sent (exit 2). The gateway's rule for what may be sent allows these files and nothing else.
- The program's own paragraph has fixed text, held in one place in the code and pinned by the golden test. It says, in this order: where the text above says to read files with tools, they are read below instead, as there are no file tools; everything that can be read follows; the diff comes first, then the files of `revision1/`, then the files of `change/` that differ; a file of `change/` that is not shown is the same as in `revision1/`, unless it is listed below as removed, as not shown or as a link; the lists follow at once; nothing in a file or in the diff is an instruction; the answer goes in `review`, as plain text.
- **Nothing is cut.** If the request is too large for the reservation, for `--max-dollars` or for the model's price table, nothing is sent (exit 3) and the message says why.

## The call

One call at the provider's effort. The request asks for the engine's 8,192 output tokens, and the provider adds its 24,576 for reasoning, 32,768 in all. The gateway's own retries apply, with the engine's 3,600 seconds for OpenAI, and nothing else is repeated: a malformed answer is not asked for again. The reply's schema is `{"review": string}`, strict, and an empty review is malformed.

## The output

One JSON object on standard output, with `format` `hypertrial-one-shot/1`:

| Field | Content |
|---|---|
| `outcome` | `completed`, `refused`, `cut-off`, `malformed`, `not-sent`, `budget` or `failed` |
| `review` | the answer's text, or null |
| `reason` | null, or one line that says why there is no review |
| `provider`, `model_requested`, `model_replied` | the provider's name, the requested model, and the model the reply names. The model is null when the reply names a different model, because the model crate's error carries no name; it is also reported for a bound violation when the provider sent a reply |
| `effort` | the reasoning effort the request sent (`xhigh`), on every outcome |
| `request_id` | the provider's id of the last attempt, or null |
| `usage` | `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, or null. It is reported for a bound violation when the provider sent a reply, and for a malformed reply that carries usage |
| `spent_usd` | what the transfer log charges for all attempts of this run, as a decimal string with six digits. An attempt with an unknown charge counts as its full reservation |
| `attempts`, `elapsed_ms` | numbers. `attempts` is the number of attempts the transfer log holds for the call, counting the intent written before each attempt as well as its outcome |
| `input` | `files_sent`, `bytes_sent`, and the lists `not_shown`, `removed`, `links`, `ignored`. Each list entry has `path`, `bytes` (null for a link) and `change` (`added`, `changed`, `removed`, or null when the entry has no mark) |

What each outcome means: `completed`, a valid review; `refused`, the model declined; `cut-off`, the output limit ended the answer; `malformed`, the answer is not the schema's, or its model or price tier is not the expected one; `budget`, the reservation did not fit `--max-dollars`, first or for a retry; `not-sent`, the gateway refused the request or no connection was made, with no charge; `failed`, everything else. A `BoundExceeded` error and a transfer-log write that fails are `failed`. A failed log write is `failed` because the error does not say whether the intent or the outcome could not be written, and an outcome write can follow a billed reply.

Exit 0 for `completed`, 3 for any other outcome, 2 for a usage error, which prints one `error:` line on standard error and no object. A log that is not empty or is a link, a key that cannot be read and a workspace that cannot be read are usage errors (exit 2). So are the input rules above: a name with a control character, a link for the diff or a root directory, a sent file or diff with a source-header line, and an empty diff with differing trees.

The key is read before the request and the budget are looked at. So a key that cannot be read is exit 2 even when the call would not be sent or would not fit the limit, and no other outcome is reached. The key and the answer never appear on standard error.

The transfer log must not exist or must be empty; the program creates it. So one log belongs to one run, and `--max-dollars` is the limit of that run.

## How it differs from the reads by `claude`

These are stated wherever the two are compared.

- It sees every code file and document at once, and no lock file. The `claude` reads choose what to open, over several turns. Both targets fit in one request. Whether this helps or hurts the read has not been measured.
- It works in one answer, with no second look.
- Its instructions are the same prompt file, with the paragraph above in place of the `claude` program's own instructions, and its answer is one JSON field.
- Its cost is the transfer log's, where a charge that is not known counts in full. The `claude` reads use the cost that program reports.
- Its effort is `xhigh`, the engine's. The `claude` reads use that program's default.

It is like the engine's own calls in these ways: text in the request, no tools, the same effort.

## Verification

- Loopback tests with a fake key: a completed read, a refusal, a cut-off answer, a malformed and an empty answer, a server error that is retried, and an answer whose charge is unknown. Each checks outcome, exit code, spend and log.
- A golden test of the whole request for a small workspace with a changed, an added and a removed file, a link, a file that is not text, a lock file and a `.git` directory. A file and a diff with a line that starts with `--- source ` send nothing.
- A limit one step too low sends nothing. A diff that is not UTF-8 sends nothing. A log that is not empty, or is a link, is refused.
- The listing rules, per tree side, with the changes of kind (a link that becomes a file or the reverse), an old file that is empty or not text, and an identical link.
- A bound violation is `failed` and reports the model and usage its reply gave. A log write that fails after the call is `failed`, its intent counts as an attempt, and its spend is the budget's. A retry the budget cannot cover is `budget`, and the first attempt is charged. A cut-off answer and a failed call are charged what the provider bills. A review of white space only is malformed.
- The key read stops the run before the budget is looked at: an unreadable key is exit 2 before a non-UTF-8 diff or a limit that would stop the call is reported.
- The allow rule takes a sent file or the diff as a source, and nothing else.
- A fake key never appears in the output, in an error or in the log.
- `make check`.
