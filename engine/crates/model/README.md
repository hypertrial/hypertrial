# hypertrial-model

The model side of the v2 engine: a provider interface, the Claude provider over the Anthropic Messages API, the
credential (an API key from the macOS Keychain or a named environment variable, or the owner's `ant` sign-in), a price
table with integer cost, a shared budget, a transfer log, and the gateway that joins them (V2-020, V2-023; `docs/v2-plan.md` Phase 1).

The crate reads no wall clock. The caller supplies the log path, the allow rule, the timestamp and any price table.
The gateway times each attempt with a monotonic clock (`MonotonicClock`, which defaults to `std::time::Instant`, and
which `Gateway::with_monotonic_clock` replaces for tests). A monotonic clock is not a wall clock, and it is read only to
set `elapsed_ms` in the transfer log.
File I/O is confined to `Gateway::open`, which reads the transfer log and appends to it; to `create_dir_durably` and
`sync_dir`, which create directories and sync them; and to the `ant` lookup, which reads `PATH` and the mode bits of candidate files. The credential commands run as child processes. Its only network access is the
provider's HTTPS call, and the name lookup that comes before it (see "Transport failures"). The normal test run never makes that call. The tests that send a request use a loopback stub, and
the one `#[ignore]`d live probe is the supervised exception (see "Live probe").

**The API is unstable** until the schema freeze at the end of Phase 2 of `docs/v2-plan.md`.

## Shape

- A `Request` is made of `Message`s, and each message is made of `Part`s. A `Part::Text` is free prompt text and names no
  source. A `Part::Source` is an included source (a repository path or a record) with the bytes sent for it. The
  declared inclusions are read from the `Source` parts (`Request::inclusions`), so they cannot differ from what is
  encoded.
- `Provider` encodes a `Request` into the exact bytes it sends (`encode`) and makes one attempt (`exchange`). Its
  `Attempt` has no public constructor. `exchange` returns the `Response`, or a `Failure` with the error and a `reply`
  field that says what the HTTP reply carried, or `None` when none arrived. The field has no default, so a provider
  states it for every failure, and `Failure::without_reply` is the explicit "no reply". A request id is a `RequestId`,
  and only `RequestId::new` makes one, so the identifier rule applies on every path. `ReplyFacts` has private fields:
  `ReplyFacts::new` computes the digest and length of a body the provider read, and `ReplyFacts::of_response` takes
  them from an accepted `Response`, which the provider states. The gateway records what it is given.
- `Gateway::open` takes the cap, the allow rule and a log path. It reads the log with the strict reader, builds the
  budget from the spend the log records, refuses every call id it holds, and appends every event to the same file. It
  is the only durable constructor. Before `open` returns, it syncs the log's directory to disk, so the entry of a log that `open` created is synced. The directory must already exist, and `open` does not create it. The open does not sync the directories above it: the caller syncs them before it opens the log. The CLI does, with `create_dir_durably` and `sync_dir`, on every live build. The log file is locked for the gateway's life, so a second open of it fails with `OpenError::Locked` and makes no call; the cap therefore holds per log file. The cap is enforced against the ledger at the log path, and it holds only while that path is left alone by everything except the gateway: whoever can move or delete the log while a gateway runs can start a second ledger at the old path, and the two ledgers together can exceed the cap. The holder's next call is refused, but that does not bound the spend of the new ledger. The log directory should be writable only by the user who runs the engine. `Gateway::new`, which takes an in-memory sink and prior events, exists only with the
  `fake` feature. A log that records an exhausted budget leaves the gateway exhausted until `Gateway::override_cap` sets
  a new cap, which is itself logged. `Gateway::call` is the only way to reach a provider.
- Each call checks the allow rule, prices the call, reserves the worst case from the budget, writes an intent and syncs
  it before each attempt, makes attempts under a `RetryPolicy`, settles the budget, and writes an outcome after each
  attempt, with the attempt's `elapsed_ms` and, when it failed, its `cause`. It returns a `Completion` with the `Response`, the cost, the attempts and the waits.
- `Gateway::worst_case` runs the checks `call` runs before its reservation, through the same code, and returns the amount
  `call` would reserve for one attempt of the request. It refuses what `call` refuses before its reservation for the request's content (the allow rule, an unsupported schema, an
  unpriced model, a request that cannot be encoded), with the same error. It sends
  nothing, logs nothing, claims no call id and reserves no budget. It applies the pre-send content refusals only: request
  validity, encoding, the allow rule, the model's price and pricing. It does not check a duplicate call id, the budget,
  or whether the log is writable, so a gateway that has stopped writing still gets a worst case. A caller compares the
  amount with `budget().remaining()` itself.
- `spend_so_far` reads a log's events and returns the spend they record. `read_log` reads a JSON-lines log strictly, with
  the strict JSON rules below.
- `Completion::provenance` gives the `hypertrial_contracts::Provenance` for records the call wrote. `total_cost` sums
  several records and counts each call once.
- `fake` (feature `fake`) is a scripted provider for other crates' tests. It still goes through `Gateway`.

## What the crate enforces

- **Declared sources are the encoded sources.** The allow rule checks the `Source` parts of a request, and each one is
  written into the log.
- **Free text is not checked.** The allow rule does not read `Part::Text`. It cannot see a path or record written into
  prompt text. Put every source in a `Part::Source`, and keep free text free of sources you have not checked.
- **Nothing is sent before its intent is synced.** Each attempt first writes an intent with the request's digest and
  length, the destination, the system text and schema declared by digest and length, the reserved worst case and the
  sources. If that write fails, nothing is sent.
- **Every refusal before a send writes one entry, except a reused call id, which writes nothing.** Refusals are an invalid request (including an unsupported schema
  keyword), a call id already in the log or used by this gateway (a refused duplicate writes nothing, since the id's first use is already logged), a source the allow rule does not permit, an unknown
  model, a price that cannot be computed, and a worst case above the remaining budget. Each writes one outcome with
  attempt 0 and the reason. Nothing is sent. Once a log write has failed, the gateway refuses every later call without
  writing, because the log cannot be written.
- **The sink is strict.** `JsonLinesSink` syncs each line to disk after writing it. After the first failed write it
  refuses every later write, since a partial line may have reached the file. `read_log` refuses a line that is not a
  complete event with no unknown field at any level and no object key repeated at any depth. An attempt number above `MAX_ATTEMPTS` is refused. A final line with no newline is reported as torn, not skipped.
- **The ledger.** `spend_so_far` charges each attempt its outcome's cost. An attempt with an intent and no outcome costs
  its reserved amount. An attempt number missing from a call's sequence costs that call's largest reservation. This is a deliberate conservative choice: a gap is charged at the worst case rather than refused, because a missing record may still have been sent. An outcome
  with no intent, or an attempt recorded twice, is an error. The sums saturate rather than wrap.
- **Exact bytes.** The intent and outcome record the SHA-256 and length of the exact request body. Encoding is
  deterministic: JSON objects are written with sorted keys, and a golden test pins the bytes.
- **Budget.** Spent plus reserved never exceeds the cap, even under concurrent calls, except that a `BoundExceeded` call charges its actual cost, which can take spend past the cap (see below). A reservation that is dropped
  unsettled is charged in full, so a panic inside a provider is charged its worst case.
- **The cap bounds reservations, not bills.** A provider that reports more input or output tokens than the reservation
  allowed has already billed them. The call then charges that actual cost, writes a `BoundExceeded` outcome, and returns
  `CallError::BoundExceeded`, which carries the reserved worst case, the actual cost and the answer (`None` for a failed reply, which has no answer). The budget is then
  exhausted, and every later call is refused. This stops the run; the caller must treat the error as a stop.
- **Cost.** Integer micro-dollars, rounded up once per call. Every sum is checked, and a zero rate is refused. An unknown
  model is an error, never a zero cost. Cache tokens are priced only when the table confirms the cache prices for that
  model. Until then, a reply that reports cache tokens is charged the worst case. The builtin table confirms none.
- **Billing by outcome.** A failure before any byte is sent (a connection that cannot be opened, for example a name that does not resolve, a
  timed-out name lookup, or a refused connection, as in "Transport failures" below) is charged nothing. So is a request the provider rejected (400, 401, 403, 404, 413, 422), a rate limit
  (429) or an overload (503, 529), but only once the model's `zero_status_confirmed` is set. Until then those statuses
  are charged the worst case, and the builtin table sets none. Every other failure is charged the worst case, unless the
  reply reported usage. A reply that reports usage is charged that usage. A credential that cannot be read is charged
  nothing, because that attempt sends nothing (see "Secret handling"). A streamed reply that is cut short, holds an `error`
  event, or gives no output count in any `message_delta` has no final usage, and neither does a 200 that is not an event
  stream, so each is charged the worst case.
- **Retries.** Only rate limits, overload and connections that cannot be opened before any byte is sent are retried. An invalid
  request is never retried. A retry that the budget cannot reserve is not made: the call ends with
  `CallError::RetryOverBudget`. A `retry-after` longer than the policy's cap ends the call. A backoff is jittered between
  half and all of its base, from the call id and attempt, so it is the same on every run. The overall deadline counts
  each attempt at the provider's time limit and each wait. The crate reads no wall clock, so the deadline is an accounted
  bound from the time limits, not a measurement. The transfer log's `elapsed_ms` is measured by a monotonic clock, and no
  deadline reads it.
- **Streamed replies.** The request sets `"stream": true`, so the reply is an event stream. The whole stream is read, up to
  8 MiB, before anything is judged, and no part of it is returned. A 200 whose `Content-Type` is not `text/event-stream` is
  malformed (`the reply is not an event stream`). The stream is framed by its public format: a line ends with LF, CRLF or CR;
  `event:` and `data:` fields are read, and several `data:` lines are joined with a newline; a line starting with `:` is a
  comment; a blank line ends an event. Invalid UTF-8 is malformed (`the reply is not valid UTF-8`), and an event that the body
  ends inside was not received. Each event's data goes through the strict parser, and its `type` must agree with its `event:`
  field when both are present. The events must come in the order the API sends them: `message_start`, then each content
  block in turn, numbered from 0 and each started, filled and stopped, then one or more `message_delta`, then `message_stop`. A `ping`
  and any event type the crate does not know are skipped once their data parses. A known event out of order, including any
  known event after `message_stop`, is malformed (`a stream event is out of order`), and so is a delta that does not fit its
  block, such as a `text_delta` in a thinking block (`a stream delta does not fit its content block`). An `error` event is
  malformed (`the stream reported an error`) wherever it comes. A stream that ends before `message_stop` is cut short (`the
  reply was cut short`). A read that fails or times out leaves the bytes it got, and those bytes are judged as a stream. A stream
  that stopped is judged, and a reason the bytes hold (an `error` event, a rule broken, the key) is reported, charged as it
  would be without the failed read. A stream that had not stopped keeps the read's own error (`the reply was cut short`, or
  a timeout). A body over the 8 MiB limit is refused, even when its stream was complete before the limit. The text deltas of a text block are joined in order. `thinking` and `redacted_thinking` blocks are
  assembled, with their text, signature or data, so the reply rules skip them and still check them for the key. Any other
  block is kept as it started, and the reply rules refuse it. The counts are cumulative, so each one of the four the reply
  rules read is the largest seen, in `message_start` or any `message_delta`. A null count changes nothing, and a count that is
  not a whole number is malformed. Other usage fields come as they are. At least one `message_delta` must give an output
  count (`the stream gives no output count`), and a usage that is not an object is malformed. The last stop reason that is
  not null stands. The assembled message then passes the same rules as an unstreamed reply,
  through the same code. The key check covers the raw stream, every decoded string of every event, and the assembled text,
  so a key split over two deltas is refused. A complete stream that holds the key is charged its usage, as an unstreamed reply
  is. A stream that is cut short is charged the worst case, whether or not it holds the key.
- **Replies.** A reply is accepted only with `stop_reason` `end_turn`, with readable usage, within the tokens budgeted,
  and, for structured output, with JSON that is valid against the requested schema. `max_tokens` and `refusal` are typed
  errors. Their usage and `model` are read and checked as a successful reply's are, but their text is not read. No input
  panics the parser. A content block of type `thinking` or `redacted_thinking` is accepted and skipped: it does not
  contribute to `Response::text`, and no thinking text is stored. The key check and the strict parse still cover the whole
  body, thinking blocks included, so a duplicate key, or the key in a thinking block, refuses the reply. Whatever the outcome,
  the transfer log records the facts of every HTTP reply the provider read: its request id, and the digest and length of
  the body, thinking included (see "Transfer log format"). Any other
  block type that is not `text` is refused as malformed. A reply with no non-empty text, whether it has no `text` block or
  only empty ones, such as one with only thinking blocks, is refused as malformed for every request, structured or not,
  and its usage is charged when it reads, as for any malformed reply.
- **Strict JSON.** Every provider reply body, the data of every event of a streamed reply, every structured answer, every transfer-log line and the price table is read
  by one strict parser (`src/strict.rs`), and the fake provider uses the same parser. A duplicate object key is refused at any depth. Keys are compared after
  escapes are decoded, so `"a"` and `"\u0061"` are one key. A parser that keeps the last of two keys would read the same
  bytes two ways. Nesting is bounded at 64 levels of arrays and objects, and the outermost one is level 1. A refused reply
  is malformed. Its usage is charged when the usage is readable under the same strict parse, and otherwise the attempt is
  charged its worst case. A refused structured answer is charged the reply's usage, because the reply itself was read. Free
  text is not parsed, so its keys are not checked. The status of an error body decides its class, as before. Its message is read only from a body that
  parses strictly and holds no key in any decoded string or object key. A body gives `invalid` when its raw bytes contain the key, or when it parses strictly and holds the key in a decoded string or object key. Any remaining body, which is one that does not parse strictly and whose raw bytes do not contain the key, gives a fixed phrase with the status, the length and the digest of the body, and no body text.
- **Transport failures.** `ProviderError::Transport` carries one fixed phrase, a `&'static str` that names the phase of
  the failure. No phrase holds a URL, a host, an address, an error's text or a secret. Its `before_send` is true only
  when no request byte can have left. The phrases and their sources are:

  | Source | Phrase | `before_send` |
  | --- | --- | --- |
  | the pre-flight lookup fails or returns no address, or ureq's `HostNotFound` | the name could not be resolved | true |
  | the pre-flight lookup does not finish within 30 seconds | the name lookup timed out | true |
  | `Io` kind `ConnectionRefused` | the connection was refused | true |
  | `ConnectionFailed` | the connection failed | true |
  | `Io` kind `HostUnreachable`, `NetworkUnreachable` or `NetworkDown` | the host or network was unreachable | false |
  | `Io` kind `TimedOut` or `WouldBlock` | the connection timed out | false |
  | `Io` kind `InvalidData`, and ureq's `Tls`, `Rustls` or `Pem` | the TLS handshake failed | false |
  | `Io` kind `ConnectionReset`, `BrokenPipe`, `UnexpectedEof`, `ConnectionAborted` or `NotConnected` | the connection was reset or closed | false |
  | ureq's `Protocol` or `LargeResponseHeader` | the reply was not valid HTTP | false |
  | anything else, including `Io` kind `AddrNotAvailable`, which can come from a write, and an `Io` error from ureq's own lookup | the connection failed | false |

  `ConnectionRefused` is `true` because ECONNREFUSED is set only while connecting (SYN_SENT): a write or read on an
  established socket never returns it. The build has ureq's rustls feature only, so ureq's `Der` variant, which exists only with native-tls, is not matched.
  A timeout is `Timeout`, not a transport failure.

  **Pre-flight lookup.** Before `.send()`, `exchange` resolves the endpoint's host and port with `ToSocketAddrs`, on a
  thread, and waits at most 30 seconds (`LOOKUP_LIMIT`). A lookup that fails or returns no address gives the first row
  above, a lookup still running at the limit gives the timed-out row, and ureq is not called in either case. A lookup that
  succeeds does not pin the connection: ureq resolves again when it connects, as it did before, so a call makes one more
  DNS lookup and no more connections. The lookup is counted in the attempt's time limit (`time_limit()` adds it). A lookup
  that outlives its limit keeps running on its thread and its result is dropped.

  **Lookup succeeded, ureq's lookup failed.** ureq makes its own lookup a moment later. If that lookup finds no address,
  ureq reports `HostNotFound`, which is the name row. If the operating system's lookup returns an error, ureq returns it as
  an `Io` error of the kind the operating system gave, which is usually none of the kinds above, so it reads as "the
  connection failed" and is charged the worst case. A resolver that classifies it is possible: `NextTimeout` is public in `ureq::unversioned::transport`, and
  `Agent::with_parts` accepts a custom `Resolver`. It is not used here, because it would add a second resolver to the
  attempt path and widen this change past the transport phrases. It is a follow-up.

  **Phrase in the log.** A failed attempt's outcome records its `ProviderError::phrase` as `cause` (see "Transfer log
  format"). That phrase is the transport phrase for a transport failure, and a fixed phrase for every other failure.

- **The answer's text.** `Response::text` is the answer as the provider sent it, after JSON string decoding. For a
  structured request it has passed the key check and the strict parse, and `Response::json` is the parse of it. A caller
  may parse `text` again with its own rules, and digest it with `hypertrial_contracts::Digest::of_bytes`.
- **Model echo.** A reply's `model` must equal the requested id, or an id the price table lists for that model in
  `accepted_model_ids`. Any other echo is a malformed reply, charged the worst case, since its usage has another price.
- **Request ids.** A request id is kept only if it is at most 128 characters of letters, digits, `_`, `-`, `.` and `:`, and does
  not contain `sk-ant-` or the key. Any other value is recorded as `invalid`. Error messages are scrubbed of the key. An error body is replaced by `invalid` when its raw bytes contain the key, or when it parses strictly and a decoded string or object key contains it. Any other body that does not parse strictly is replaced by a fixed phrase with no body text. A 2xx reply whose body contains the key (the raw bytes, or any decoded string, including the answer) is refused as malformed. For a streamed reply, the body is the raw stream, and the check covers it as described under "Streamed replies". It is charged from its usage, and its content is not returned. Three response headers are read: `request-id`, checked as an identifier as above, `retry-after`, parsed as whole
seconds, and `content-type`, whose media type decides whether a 200 is an event stream. A `retry-after` that is not a whole
number is ignored. No other header is read, so a key echoed in another header is not checked. An encoded or transformed key, such as base64, in a reply is not detected.
- **The schema.** A schema outside the supported subset is refused before sending. The subset is `type` (string,
  integer, boolean, object, array), `properties`, `required`, `additionalProperties`, `items`, `enum`, the constraints
  `minLength`, `maxLength`, `minItems`, `maxItems`, `minimum`, `maximum` and `multipleOf`, and annotations. A constraint of
  the wrong type, or a `multipleOf` that is not positive, is refused. Integer bounds are compared exactly, so values above
  2^53 are not rounded together. Non-integer `multipleOf` checks use a tolerance of 1e-9. The constraints are removed from
  the request, because the API rejects them, and checked against the reply here. Keywords are removed only where a schema
  is expected, so a property named `minimum` is kept.
- **Endpoint.** `ClaudeProvider::new` and `ClaudeProvider::with_credential` send only to `https://api.anthropic.com`. The
  constructors that send to a loopback stub, `with_loopback_base_url_for_tests` and
  `with_loopback_credential_for_tests`, exist only with the `loopback-test` feature. The feature trees show the
  following. `cargo tree -p hypertrial-cli --edges normal -e features` lists only the `default` feature on
  `hypertrial-model`, so a normal build has no `loopback-test`. `cargo tree -p hypertrial-cli --edges normal,dev -e features`
  lists `fake` and `loopback-test` on `hypertrial-model`, which `hypertrial-cli`'s dev-dependencies enable. `cargo tree --workspace --edges normal,dev -e features`
  lists it from this crate's own dev-dependency and from `hypertrial-cli`'s. Neither dev-dependency enables it in a normal
  build. These trees show feature sets. They do not show what a particular build compiles. The constructor accepts
  `127.0.0.1`, `::1` and `localhost`, and a name under the reserved `.invalid` domain, which should not resolve (RFC 2606),
  so a test can exercise the name lookup without reaching a host. Nothing else. A URL with userinfo, a path, a query, a fragment or a trailing-dot
  host is refused.
- **One credential header per request.** An API key is sent as `x-api-key`. The `ant` sign-in is sent as
  `authorization: Bearer <token>`. A request never carries both, and the crate sends no beta header. The `ant` token is
  fetched before each attempt, so a retry after a rate limit or an overload sends a fresh one. A token that expires
  during a call gives a 401, which is `Auth`, and auth is never retried, so that call ends with the error; the next call
  fetches a new token. The time an attempt may take includes the sign-in: with the `ant` sign-in, `time_limit` is the
  300-second attempt limit plus the sign-in limit of about 32 seconds: the 30-second command limit and the 2-second reap
  wait. Spawn retries and poll intervals are not in that figure. Every scrubbing rule in the reply and error sections applies
  to the secret the attempt was signed with, which is the key or the token fetched for that attempt. Known and not fixed:
  the scrub uses only that attempt's secret, so a reply to a later attempt that echoes an earlier attempt's token is not
  refused.
- **No redirects, no proxies.** Redirects are not followed, so the key is never resent elsewhere. Proxy environment
  variables (`ALL_PROXY`, `HTTPS_PROXY`, `NO_PROXY`) are not read.
- **Logging.** The HTTP client's debug logs print only a fixed list of non-sensitive headers, so `x-api-key` and
  `authorization` are not logged at debug level. That is not enough by itself. At trace level, `ureq-proto` logs the raw
  bytes the client writes and reads, in hex: the request head, which carries the credential header, and the request
  body, which carries the prompt. No trace-level logger may be enabled in a process that holds a credential. The crate
  installs no logger. `Debug` for a request prints lengths and digests, never the prompt, the system text or the schema.

## Secret handling

- The API key is read from the macOS Keychain (`org.hypertrial.anthropic` / `api-key`, the names v1 uses), through
  `/usr/bin/security` with the secret on its stdout, never in argv. Or it is read from an environment variable the caller
  names. Nothing is read from a file in the repository, and no variable is read unless named. The Keychain command has
  the limits below, and it also scans for `security:` the stderr read within the grace window (see below), because a diagnostic on stderr is a failure
  even with exit status zero.
- Both credential commands run through one runner. Each starts in the engine's foreground process group. A terminal
  Ctrl-C signals that whole group, so it reaches the command and its descendants. A signal sent only to the engine's own
  pid does not reach the command. It reaches any descendant that stays in that group. Stdout is read on a thread into a buffer allocated at 64 KiB + 1 byte. Stdout over
  64 KiB is refused. Stderr is kept up to 64 KiB + 1 byte, and the rest is read and discarded so the command never blocks.
  Stderr is never a refusal for its size, and the Keychain's stderr marker is a failure, as above. The 30-second limit bounds the wait for the command to exit. When it passes, the direct
  child is killed with SIGKILL and reaped, with a wait of at most 2 seconds. A child still alive 2 seconds after the
  kill is left unreaped. A grandchild that the command started is not killed. It keeps its pipe, and its reader thread
  and file descriptor, until it exits, and the crate does not claim that a grandchild is stopped. After the command
  exits, its two outputs share one 1-second window to be read. What each reader has moved into its buffer by the end of
  the window is used, and a failed read counts only if it was reported inside the window. A command that exits 0 with
  its output written therefore succeeds, even if a grandchild holds the pipe open. **Grace starvation (known, not
  fixed):** if a reader has not moved all the bytes the pipe holds by the end of the window, the result is a truncated
  prefix, and that prefix is used. For `ant`, a truncated token of at least 20 characters is sent, and the API is expected to answer
  401. That is `Auth`, which is not retried, so it is not reported as a sign-in error. For the Keychain, a diagnostic
  read after the window is not seen. The spawn is retried while the program file is busy (ETXTBSY), for at most 5 spawns
  in total.
- The `ant` sign-in is read by running `ant auth print-credentials --access-token`, with `--profile <name>` only when a
  profile is named. The command prints the bare access token on its stdout. Standard error is sent to null. `AntProfile::on_path` reads
  `PATH` once and checks the mode bits of each candidate file. Entries that are relative or empty are skipped, and the
  first `ant` that is a file with an execute bit set, in an absolute directory, is used. The current user's access is not checked, so a
  file that cannot be run is reported as one that did not start. `AntProfile::at` takes an absolute path instead, and
  reads neither `PATH` nor the file. If an Apache Ant `ant` appears earlier on `PATH` than the Anthropic CLI, it is the
  one run. It exits with a status, which is reported as `AntExit`. In that case pass the Anthropic CLI's absolute path
  with `AntProfile::at`. A profile name is 1 to 64 letters, digits, `.`, `_` or `-`, and does not start with `-`. The token is the
  trimmed stdout. It must be at least 20 characters long and made only of letters, digits and `. _ ~ + / = -`. Empty
  output, output with whitespace or a control character inside, output that starts with `{` (the whole credentials
  JSON), and any other shape are refused. The output is never shown in an error. The shape rule is the crate's guess at
  what `ant` prints, and no live call has confirmed it. A non-zero exit, or a signal, gives `CredentialError::AntExit`,
  which names the exit status when there is one. The crate never runs `ant` without `--access-token`, and it
  never reads `~/.config/anthropic`.
- A credential that cannot be read sends nothing. The attempt fails with `ProviderError::CredentialUnreadable`, which is
  charged nothing and is never retried. Its message is the `CredentialError`, which holds no secret. The attempt's intent is
  written first, as for every attempt, and its outcome is written as `"outcome":{"failed":"credential_unreadable"}`.
- `ApiKey` prints `<redacted>` in `Debug` and `Display`. It has no serializer and is not `Clone`. Its text is used only to
  set the `x-api-key` header and to scrub replies and errors. `Credential` prints `ApiKey(<redacted>)` for a key. The
  `ant` token, `AccessToken`, is handled the same way: its `Debug` prints `AccessToken(<redacted>)`, and its text is used
  only to set the `authorization` header and to scrub replies and errors.
- The reply check's refusal reason, `the reply contains the configured key`, is the same for either credential, so for an
  `ant` token it still says `key`.
- **What is cleared.** The key's and the token's text, the header value, and the output buffers of both commands are
  `zeroize` buffers, zeroed when dropped. Each stdout buffer is allocated once at its full size, so it is not reallocated
  as it grows. The result handed to the caller is a copy, taken after the window, and it is zeroed when dropped. The
  shared buffer zeroes itself when the reader thread ends and its last copy is dropped. The read buffer and the carried
  bytes of the marker check are zeroed as well. Zeroing is best effort for what is not listed here.
- **What is not cleared.** Copies this crate does not control are not cleared. These include the caller's own `&str`
  passed to `ApiKey::new`, the environment variable's value, the operating system's copies of a process's memory and
  its pipe buffers, and the copy `ureq` makes of the header value when it sends the request.
- Tests use a fake key and never call the real Keychain. The Keychain command is tested in the crate's unit tests through
  a stand-in program. The `ant` command is tested the same way, with a stand-in at an absolute path, and no test runs the
  real `ant`. The direct-child timeout tests use a foreground `exec sleep`. The grandchild tests start a background `sleep` and
  use 5-second limits. A drop guard kills the recorded grandchild even when an assertion fails, because the crate does not
  kill grandchildren. The two outlives tests also record the direct child's pid and assert that it is gone after the call.

## Wiring to orchestration

The orchestration crate's `ModelCalls` port is implemented by an adapter in the CLI crate, which this crate does not
contain. The adapter maps the port to this crate as follows.

- **Call id.** `ModelRequest::call` is the gateway's call id. The adapter sets `Request::call_id` to it. A reused id is
  refused as `CallError::DuplicateCallId`, and the reply echoes the id as `Completion::call_id`.
- **Request.** The adapter builds one `Request` from a `ModelRequest`, with one function, so the request it prices with
  `worst_case` is the request it later sends with `call`.
- **`ModelCalls::worst_case`** calls `Gateway::worst_case(&request)`. It returns the cost when the request is allowed, and
  it returns `ModelCallError::BudgetStop { spent }` when the cost is more than `gateway.budget().remaining()`, with `spent`
  from `gateway.budget().spent()`. A refusal from `Gateway::worst_case`, including an encode failure, is nothing sent.
  The adapter returns it as `ModelCallError::NotSent { call, reason }`, with the gateway's fixed phrase as `reason`. The table below maps `call` only.
- **`ModelCalls::call`** calls `Gateway::call(&request)`. On `Ok(completion)`, it returns a `ModelReply` with
  `value` set to `completion.response.json` (present for a structured request), `call` set to `completion.call_id`,
  `model` set to the echo `completion.response.model` (the gateway accepts the requested id or a listed alias), and `cost`
  set to `completion.cost`.
- **Each `CallError`** becomes one `ModelCallError`. The charge is the total the error carries across every attempt the
  call made. `Failed` and `Refused` with a charge mean the call was sent. `NotSent` and the other refusals mean nothing was sent. The one exception is a `Log` error from the first intent write, described under the table.

| `CallError` | `ModelCallError` | `charged` |
| --- | --- | --- |
| `OverBudget(_)` | `BudgetStop { spent }`, with `spent` from `gateway.budget().spent()` | none, nothing was sent |
| `InvalidRequest(_)`, `NotAllowed(_)`, `DuplicateCallId(_)`, `UnknownModel(_)`, `Pricing(_)` | `Refused { call, charged }` | `0`, nothing was sent |
| `Provider { attempts: 0, .. }`, when the request did not encode | `Refused { call, charged }` | `0`, nothing was sent |
| `Provider { error: ProviderError::Refused { .. }, cost, .. }` | `Refused { call, charged: cost }` | `cost`, the total over the attempts that were sent |
| `Provider { error: ProviderError::Transport { before_send: true, message }, attempts: 1, .. }`, a connection that could not be opened on the only attempt, and no retry was allowed: a one-attempt policy, or a retry that would pass the deadline. Nothing was sent | `NotSent { call, reason: message }`, with the transport phrase as `reason` | `0`, nothing was sent. The `attempts` guard is needed: a call with earlier attempts may have sent or been billed for them (a rate limit is charged its worst case until its status is confirmed unbilled), so `NotSent`, which claims nothing was sent and charges nothing, would drop that charge. The CLI sets no retry policy, so under the default policy a refused connection is retried, and a retry the budget cannot cover is the next row. |
| `RetryOverBudget { error: Transport { before_send: true, .. }, attempts: 1, .. }`, the retry of a connection that failed before the send was refused by the budget | `NotSent { call, reason: "the budget could not cover a retry of a connection that failed before the send" }` | `0`, nothing was sent. The budget reserves the next attempt's worst case while the failed attempt's reservation is still held, so a cap that holds exactly one worst case refuses the retry even though the failed attempt cost nothing. |
| `RetryOverBudget { .. }`, for any other error or with `attempts` above 1 | `Failed { call, reason: "the budget could not cover a retry", charged: cost }` | `cost`, the total over the attempts that were made |
| `Provider { cost, .. }`, for any other error with `attempts` of 1 or more | `Failed { call, reason, charged: cost }`, with `reason` from `ProviderError::phrase` (the transport phrase for a transport failure) | `cost`, the total over the attempts that were sent |
| `Provider { error: ProviderError::CredentialUnreadable { .. }, attempts: 1, cost: 0 }`, a credential that could not be read on the only attempt, so nothing was sent | `NotSent { call, reason }`, with the reason "its sign-in could not be read" | `0`, nothing was sent. The transfer log records the attempt with outcome `failed` and class `credential_unreadable`. `NotSent` is the port's variant for a call that was not sent, so `Failed`, which says the call was sent, is not claimed. The orchestration journals it as `not_sent` with no charge, and the stop says why. |
| `Provider { error: ProviderError::CredentialUnreadable { .. }, attempts: n, cost }`, with `n` above 1: a credential that could not be read after one or more earlier attempts | `Failed { call, reason, charged: cost }` | `cost`, the total over the attempts that were sent. It is `0` when every earlier attempt failed before its send, and then `Failed` does not say a request was sent; the rule is one attempt for `NotSent` and more for `Failed`. |
| `Provider { error: ProviderError::Auth { .. }, cost }`, a credential the provider rejected (401 or 403) | `Failed { call, reason, charged: cost }` | `cost`, the total over the attempts that were sent. The rejected attempt was sent. |
| `Log { cost, .. }` | `Failed { call, reason: "the transfer log could not be written", charged: cost }` | `cost`. The gateway refuses later calls, so the adapter must stop |
| `BoundExceeded { actual, .. }` | `Failed { call, reason: "the reply exceeded its reserved bound", charged: actual }` | `actual`, the total for the call. The budget is exhausted, so the adapter must stop. Its answer, when it has one, is discarded |

A `Log` error from the first intent write sends nothing, and its `cost` is `0`. `CallError::Log` does not say whether
anything was sent, so this table maps it to `Failed`, as the rows above do. That does not match `ports.rs`, which defines
`Failed` as a call that failed after it was sent. The mismatch is open: it needs a field on `CallError::Log` or a decision
in the port.

`reason` is a fixed phrase, never provider text. `ProviderError::phrase` gives it for every provider failure, and the
transport phrases are listed under "Transport failures".

`call` in `ModelReply` and in each error is the id the adapter was given. The adapter does not write the orchestration
journal. That is the orchestration crate's job, and the gateway's transfer log is a separate record.

## Transfer log format

The transfer log is JSON lines, one event per line: `intent` (written and synced before an attempt), `outcome` (written
after an attempt, or once for a refused call, with attempt 0) and `cap_override`. `read_log` reads it strictly, and an
unknown field is refused.

An outcome records the fields of `TransferEntry`. Three are optional, and a line written before they existed reads as
`None`: `elapsed_ms`, `cause` and `response_bytes`. `response_bytes` is the one this change adds.

- `provider_request_id`, `response_digest` and `response_bytes` are the reply facts of the attempt. They are set on
  every outcome whose exchange read an HTTP reply, whatever the outcome: accepted, refused, truncated, malformed (a
  schema mismatch, a reply that names another model, a reply cut short, or a reply over the read limit), a rejected
  status (400, 401, 403, 404, 413, 422, 429, 503, 529 or any other), and a reply above its bound. Each attempt of a
  retried call records its own reply. The provider sends the request id in its response headers. It is absent when the
  provider sent none, and a value that is not a plausible identifier (or that carries the key) is recorded as `invalid`.
  `response_digest` is the SHA-256 of the body bytes received, and `response_bytes` is their number. For a streamed reply, those bytes are the raw event stream as read, whether or not it was cut short. A body that could
  not be read whole gives the digest and length of the bytes received, so the whole body's length is then not known: a
  body cut short, a read that timed out after the headers, and a body over the read limit, for which the digest and
  length cover the first bytes up to the limit (8 MiB), and the outcome is `malformed` as before. A streamed reply whose read failed after `message_stop` can be an accepted
  answer, so its digest and length then cover only the bytes read. Nothing is set when no
  HTTP reply arrived: a transport failure before a response, a timed-out lookup, a refused connection, or a credential
  that could not be read. A refused call (attempt 0) and a budget stop have none. The raw body is not kept: the log holds
  no provider text, so a refused reply is traced by its request id in the provider's console and by its digest and length.
- `read_log` refuses a line with `response_bytes` and no `response_digest`. A line with a digest and no length reads: a
  log written before the length existed holds exactly that, for every accepted and bound-exceeded outcome, and it must
  still resume. A request id reads with or without a digest.

- `elapsed_ms` (an integer): the milliseconds from before `exchange` to its return, by the monotonic clock. It is set on
  every attempt's outcome. It is absent on an attempt-0 outcome, a refused call or a budget stop, which made no exchange. It measures the time
  inside `exchange` only. It does not say whether a request byte was sent: that is the `before_send` class of the failure.
- `cause` (a string): on an outcome whose class is `failed`, the `ProviderError::phrase` of the failure, a fixed phrase
  with no provider text. An encode failure is a `failed` outcome with attempt 0, so it carries its cause and no
  `elapsed_ms`. It is absent on every other outcome.

Both are omitted from the line when absent, so a refused call's line is the same bytes as before. A log
written by this version holds `response_bytes` on attempts that read a reply, which a build made before this version
refuses (its strict reader has no such field). The v2 engine is not released, so that is not a migration. A run written by this
build therefore cannot be resumed or capped by an older build.

The round trip is tested in `transfer.rs`: a line with the fields and a line without them each read back to the event
that wrote them. The reply facts for each outcome kind are tested in `tests/claude_wire.rs` against the loopback stub.

## Limits

- **Token bound.** The input reservation is the body's byte length plus 8,192 tokens. This assumes the tokenizer never
  produces more tokens than there are bytes. That assumption is not verified here. A reply above the bound is a bound
  violation (see above).
- **Output cap.** A request may ask for at most 16,384 output tokens (`MAX_OUTPUT_TOKENS`). This is a cap
  the crate sets so that one attempt stays within its time limit. It is not a figure taken from the API documentation.
- **Deadline.** The default overall deadline is 1,200 seconds. It is accounted, not measured. The name lookup before
  each send is in the accounted time, at its 30-second limit (see "Transport failures").
- **Streaming.** The request sends `"stream": true`, and no thinking or effort field and no tools. The reply is judged only
  once its stream has ended, and a stream that stops before `message_stop` is an error, never a partial answer. The 8 MiB reply limit applies
  to the raw stream, and the 300-second limit on an attempt covers the whole read, so a stream that goes quiet is not
  cut by its silence, only by that total time.
- **Log failure after a billed reply.** If the outcome cannot be written after a reply arrived, the reply is discarded and
  `CallError::Log` carries the cost. The intent for that attempt stays in the log, so `spend_so_far` charges it its
  reserved worst case, which is at least what was billed.
- **Allow rule.** It is lexical. It reads path text and does not resolve symbolic links, so a link inside an allowed
  directory can name a file outside it. Callers must open declared sources without following symbolic links. A `*` or
  `**` does not match a component that starts with `.` unless the pattern writes the dot.
- **Log identity.** The log file is locked for the gateway's life, and the path must name that file (its device and inode) when the gateway opens and before every write. A symbolic link at the leaf of the log path is refused. A log moved, replaced or deleted while a gateway holds it fails that gateway's next write, before anything is sent, and the gateway refuses later calls. Moving, replacing or deleting the log between runs resets the ledger: a new file starts at zero spend. This is a stated limit, not something the crate closes: the cap is enforced against the ledger at the log path, and holds only while that path is left alone by everything except the gateway. The identity check and the write are not atomic, so a rename in the instant between them is not caught. The parent directory is not checked: a symbolic link in the parent path is followed, and the identity check applies to the file it reaches. The log directory should be writable only by the user who runs the engine.
- **Lock inheritance.** The lock is an `flock` on an open file. The file is opened close-on-exec, but from the moment a process is forked until its exec, the child shares the descriptor. A gateway opened in that window (for example while the engine starts a Keychain command) can report `OpenError::Locked` just after the previous holder was dropped. The refusal is safe: nothing is read or sent, and a later open succeeds.
- **Call ids.** The gateway holds one id per call, and the set grows with the log it was built from and with each call
  it makes. Nothing bounds it. The set is the size of the log, which is small for a run.
- **Tests.** The tests that send a truncated reply use raw sockets, and they are platform-dependent.

## Before the first live call

One supervised live call is needed before the provider is trusted. It must confirm each of these, and record the answers
in the phase notes:

1. The structured-output request field, `output_config.format` with `type` `json_schema`, is accepted over raw HTTP for
   the chosen model, and the reply's JSON matches the schema.
2. The request-id response header name (`request-id`) is the one the API sends, and the value is within the pattern
   above. Otherwise the id is recorded as `invalid`.
3. Thinking blocks are accepted and skipped, and the live call must confirm the documented thinking behaviour. Per
   Anthropic's documentation, to be confirmed by the live call: the three models run adaptive thinking by default; Opus
   5.5 and Sonnet 5.5 cannot turn it off; the default display is `omitted`, so a `thinking` block has an empty `thinking`
   text and a `signature`, and a `redacted_thinking` block may appear; and thinking tokens are billed as output tokens and
   count toward `max_tokens`. The live call must confirm on the reply: the block types and fields; whether the thinking
   tokens are in `usage.output_tokens`, and so in the cost; and whether 8,192 output tokens (the orchestration prompt's
   limit, `MAX_OUTPUT_TOKENS` in `engine/crates/orchestration/src/prompt/mod.rs`) leaves room for the answer at the
   default effort. No thinking or effort field is sent, so the model's default applies. The probe's output limit is that
   same 8,192, so the probe is where this last question is answered.
4. Each model id (`claude-haiku-5-5`, `claude-sonnet-5-5`, `claude-opus-5-5`) is accepted, and the reply's `model` field
   echoes the id requested. If the API returns a dated id for an alias, list that id under `accepted_model_ids` for the
   model in the price table. Until the live call confirms it, the list is empty, and an echo other than the requested id
   is refused.
5. The measured input tokens for a request are no more than its body's byte length plus 8,192.
6. The prices in `data/prices.json` match the published list, and the cache write and read prices are confirmed. Until
   they are, a reply with cache tokens is charged the worst case.
7. The statuses the API returns for a rejected request, a rate limit, and an overload are the ones in the zero-charge
   list above, and `zero_status_confirmed` is set for a model only after this is confirmed. Until then, every such status
   is charged the worst case.
8. The streamed reply. The stream reader follows the public streaming format, and no live call has confirmed its event names,
   their order, the `content-type` of a 200, or the output count of its `message_delta` events. The probe confirms them only
   as far as its report shows: `outcome` is `completed`, `structured_answer_validated` is `true`, and `usage` gives an output
   count. The probe's error report names only the error variant. The transfer log's `cause` gives the phrase of the rule
   that failed (for example, `the reply was cut short`), so a `malformed` result is read from the log, and no second call is
   needed to learn the reason. The stream's bytes are not kept.

## Live probe

`tests/live_probe.rs` holds the one supervised live call. It is an `#[ignore]` test, so `cargo test` does not run it. It
sends one structured-output request through `Gateway`, with the production `ClaudeProvider::with_credential`, so it reaches
`https://api.anthropic.com`. `HYPERTRIAL_LIVE_PROBE_CREDENTIALS` chooses the credential: `keychain` reads the key from the
Keychain item `org.hypertrial.anthropic` / `api-key`, never from an environment variable, and `ant` runs
`ant auth print-credentials --access-token` for the owner's sign-in. It spends real money. The probe makes one attempt, so it sends one HTTP request: its gateway's
retry policy allows one attempt. `HYPERTRIAL_LIVE_PROBE_MAX_DOLLARS` is the gateway's cap. It bounds reservations, and a
reply that reports more tokens than were reserved can spend past it (see the budget rule above).

The probe panics with its reason, before it reads any credential, unless all of these are set and valid: `HYPERTRIAL_LIVE_PROBE=1`,
`HYPERTRIAL_LIVE_PROBE_MODEL` (an id in `data/prices.json`), `HYPERTRIAL_LIVE_PROBE_MAX_DOLLARS` (above 0, at most 1.00,
with at most six digits after the point), `HYPERTRIAL_LIVE_PROBE_LOG` (an absolute path in an existing directory,
which does not exist yet), and `HYPERTRIAL_LIVE_PROBE_CREDENTIALS` (`keychain` or `ant`, with no default). The gateway
creates the log, and it records what was sent and charged. `HYPERTRIAL_LIVE_PROBE_ANT_PROFILE` is optional. It may be set
only with `ant`, and it must be a valid profile name. Before anything is sent, the probe panics with its reason on a failure of the Keychain read, of the log, or of the
worst-case check, and on an `ant` that is not found on `PATH`, or a profile that is not valid. `ant` is found on `PATH`
before the call. A sign-in that fails in the first attempt is not caught by the guard. It happens after the intent is
written. This covers `ant` exiting non-zero, and `ant` printing output that is not a usable token. The probe then prints
the call error JSON, with the variant `Provider (CredentialUnreadable)` and a charge of 0, and the test panics. `ant` runs
only when the first attempt needs its token.

The request has one free-text part and names no source, so the allow rule is the default rule, which allows a request
that declares none. Its schema is an object with `answer` (`yes` or `no`) and `n` (an integer from 0 to 10). Its output
limit is 8,192 tokens, the orchestration prompt's `MAX_OUTPUT_TOKENS`, so the live call answers whether that limit leaves
room for an answer at the default effort. Thinking tokens count toward it. One call on a short prompt is one observation,
not a measure of every call.

Run it once, from `engine/`:

```text
HYPERTRIAL_LIVE_PROBE=1 \
HYPERTRIAL_LIVE_PROBE_MODEL=claude-haiku-5-5 \
HYPERTRIAL_LIVE_PROBE_MAX_DOLLARS=0.05 \
HYPERTRIAL_LIVE_PROBE_LOG=/absolute/path/to/new-probe-log.jsonl \
HYPERTRIAL_LIVE_PROBE_CREDENTIALS=keychain \
cargo test --locked -p hypertrial-model --test live_probe -- --ignored --nocapture
```

On success it prints one JSON object on stdout with these fields and no others: the outcome, the model requested and the
model echoed, the stop reason, the request id, the usage, the cost, the reserved worst case for one attempt, whether the
structured answer validated, the attempts, and the log path. The request id is `null` when the reply has no `request-id`
header, and `invalid` when the value does not match the pattern above. On a call error it prints one object with the error
variant and its charge, then fails. It never prints the key, the token, the request body, the headers or the answer. Record the
answers against the "Before the first live call" list.

## Models and prices

Model ids are configuration. The crate hard-codes no model logic: a `Request` names its model, and that model must
have a price in the table.

`data/prices.json` lists `claude-haiku-5-5`, `claude-sonnet-5-5` and `claude-opus-5-5`. Those are the ids v1 used
(`src/hypertrial/agent_claude.py`, `pricing.py`). **They are not confirmed against Anthropic's published model list**,
which could not be checked offline for this change. Confirm each id, and its prices, before a run.

The table records an effective date (`2026-12-11`) and a source. Input and output prices come from v1, which cites the
claude-api skill model table. **Cache prices are not in v1.** They are set at 1.25 times input for writes and 0.1 times
input for reads, and are unconfirmed, so every model's `cache_confirmed` is false. A caller may load another table with
`PriceTable::from_json`, may set `cache_confirmed` to true for a model whose cache prices it has checked, and may list
accepted echo ids in `accepted_model_ids`. Rates are micro-dollars per million tokens, and every rate must be positive.
`PriceTable::from_json` reads the table strictly. A key repeated at any depth, an unknown field, or nesting past 64 levels
is an error, so a duplicated rate or flag is never the one that counts.
