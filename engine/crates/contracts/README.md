# hypertrial-contracts

The record types of the v2 engine: the node and edge schema from the prototype brief (`docs/v2-prototype.md`, Records),
strict validation of JSON into records, cross-record validation of a network, RFC 8785 canonical bytes with SHA-256
digests, and sentences generated from statements (V2-001).

**The schema is unstable until the Phase 2 schema freeze** (`docs/v2-plan.md`). Until then a wire name or a field can
change, and stored records carry no compatibility promise.

## What the crate guarantees

- **Closed schema.** Thirteen record types: six nodes (`claim`, `assumption`, `source`, `obligation`, `check`,
  `result`) and seven edges (`depends_on`, `rests_on`, `cites`, `derives`, `discharges`, `evidences`, `succeeds`).
  Every closed vocabulary has fixed wire values; a value never changes meaning, and a new meaning gets a new value.
  The vocabularies are: claim `basis` `stated|inferred`; claim `status` `proposed|observed|corroborated`; source `role`
  `code|doc|test`; check and result `method` `test|trace|model_check|proof|ruling`; result `outcome` and
  `control_outcome` `passed|failed|error`; result `artifact` `model|source|mir|executable`; coverage `degree`
  `none|sampled|bounded|universal`; result `correspondence` `unknown|assumed|tested|proved`; `succeeds` `match`
  `same_subject|proposed`.
- **Strict parsing.** `Record::from_json` and `Record::from_value` accept exactly the fields a record kind names. Unknown
  fields, missing fields, wrong JSON types, wrong vocabulary values and out-of-rule strings are refused with a typed
  `RecordError` that names the field path. Every field is required; none is optional. Duplicate keys are refused in
  text. Numbers must be integers within ±(2^53 − 1). `-0` where an integer is expected is the integer zero; `-0.0`,
  `1.0` and `1e0` are refused. Floats do not occur in records. Nesting deeper than 128 levels is refused as invalid
  JSON.
- **Type-level facts.** A claim cannot be built without a `Basis` (V2-002). No record can be built without `Common`,
  which carries its `Provenance` (V2-020). A claim's `statement.subject` must equal its `subject`. Edge endpoints are
  typed by the edge table, so `ClaimRef` and `CheckRef` cannot be swapped in Rust code.
- **Sentences (V2-001).** Claims, assumptions and obligations carry a sentence rendered from their statement by fixed
  templates. A stored sentence is accepted only if it equals the regenerated one byte for byte. Other records carry
  no sentence, and the parser refuses one. Sentences are for reading. They are not injective: two different
  statements can render to the same sentence, so the statement, not the sentence, is the record's content.
- **Canonical bytes and digests.** `Record::canonical_bytes` is RFC 8785 JSON, produced by `serde_json_canonicalizer`
  0.4.1, pinned in the workspace. `Record::digest` is the SHA-256 of those bytes. `Digest` displays and parses as 64
  lowercase hex digits. The canonicalizer's RFC 8785 examples are tested here.
- **Costs.** `Cost` is an integer count of micro-dollars. It is written as a decimal string with exactly six fractional
  digits (`"0.012345"`), so there is one spelling per value and no binary float.
- **Traces (O90).** A `Trace` is a list of 1 to 200 written steps, and it makes at most 10,000 steps when it runs. A step
  is a `call` (with an optional `save` name), an `assign` of `Class.attribute`, or a `repeat` of calls and assignments, whose
  `times` is at least 1 and whose steps are never repeats. An expectation is `returns`, `raises`, or `completes` (which needs
  a `save`). An observation reads `name` (`Class.attribute`), `saved` (`name` or `name.field`) or `length` (`Class`).
  A value is a scalar, a list, a map whose keys do not start with `$`, `{"$bytes": text}` with one character per byte from
  U+0000 to U+00FF, `{"$saved": "name"}` or `{"$saved": "name.field"}`, or `{"$round": {"plus": p, "times": t}}`. A value
  is at most 16 levels deep, with a scalar at depth 0. A `$round` stands only inside a repeat and is a safe integer in every
  round. A `$saved` names a result an earlier written step keeps (a `saved` observation may name its own step).
  A name is `[a-z][a-z0-9_]*` and a field is a letter then letters, digits or `_`. A record with none of these forms keeps
  the bytes and digest it had before.
- **Strings and controls.** Trace scalars may hold control characters, since harness data is not prose. The canonical
  form escapes them, so they round-trip. `Text` (sentence and claim text) refuses them.
- **Results.** A result stores `outcome`, `control_outcome` and `witness_reached` as facts. It does not refuse a
  result whose control passed. `CheckResult::counts_as_evidence` is a pure reading: the control failed and the witness
  was reached. It ignores `outcome`.
- **Coverage.** `reached` and `gaps` are stored sorted, with no symbol repeated and no symbol in both lists. Unsorted
  or repeated input is refused, not reordered.
- **Network rules.** `Network::new` refuses:
  - duplicate identifiers;
  - records at more than one revision;
  - dangling endpoints, and endpoints of the wrong node kind, for every edge except the `to` of `succeeds`;
  - a `depends_on` edge from a record to itself;
  - a `succeeds` edge whose `to_revision` equals its own revision;
  - a second `succeeds` edge from the same claim;
  - a `depends_on` cycle, named by one claim on it;
  - an `evidences` edge whose result method differs from its check's method;
  - a `derives` edge whose obligation has a different subject from its claim.

  A claim therefore never depends on itself, directly or through other claims.
- **No I/O.** The crate takes JSON text or values and returns records or errors. It reads no file, clock, random source
  or network.

## What the crate leaves to other crates

- **Meaning of checks.** It checks the shape of a `Trace`, not what a harness does with its steps. Whether a name, a field
  or a class exists in the target, and whether a step's `$saved` is kept at run time, belong to the harness. Running `failing_control`
  (which must fail) and `witness` (which must reach the case) belongs to the harness and the `adapters` crate.
- **Sources and symbols against code.** `content_digest`, `path`, `lines` and a claim's `subject` are not compared with
  any file or symbol table. That is the `repository` crate.
- **Identity and revisions.** Carry-over, orphans, Behavior Changed, and whether a `succeeds` edge is sound are not
  checked here. A `succeeds` edge's `to` is a claim at an earlier revision, which is usually not in the network, so
  its existence is not checked. Its `to_digest` and `match` are stored and not verified.
- **Staleness and freshness.** Freshness is not stored. Which results go stale when a record changes belongs to
  `decision` and `evidence`.
- **Approval.** `ClaimStatus` has `proposed`, `observed` and `corroborated`. Approval is out of the prototype. The
  crate does not check that a `proposed` claim has no result; that is a rule for the decision crate.
- **Models.** Provenance names a model, a prompt version and a call as text. The crate does not check them against any
  list. Cost is per call: two records that name one call are not checked for equal cost, and costs are not summed here.
- **Result semantics.** `Coverage`, `Correspondence` and `Method` are recorded, not computed. The crate does not check
  that a `degree` of `none` has no `reached` symbols.
- **Digest of non-record JSON.** `canonical_bytes` is defined for records only.

## Notes

- `serde_json_canonicalizer::to_string` contains an `unsafe` block. This crate calls only its safe `to_vec`, and
  `unsafe_code` is forbidden in this crate.
- `Record::canonical_bytes` and `Record::digest` return `serde_json::Result`. They fail only if the canonicalizer's
  serializer fails, and no record that parsed or was built through the constructors makes it fail. The error is kept
  rather than unwrapped so that the crate has no panic path.
- Tests: `cargo test --locked` in `engine/`. The fixture is `tests/fixtures/waiting_queue.json`, a small network at
  revision `246b8b2`, modelled on the brief's waiting-queue example.
