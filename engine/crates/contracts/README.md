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
- **Strict parsing.** `Record::from_json` and `Record::from_value` accept exactly the fields a record kind names. Unknown
  fields, missing fields, wrong JSON types, wrong vocabulary values and out-of-rule strings are refused with a typed
  `RecordError` that names the field path. Every field is required; none is optional. Duplicate keys are refused in
  text. Numbers must be integers within ±(2^53 − 1). Floats do not occur in records.
- **Type-level facts.** A claim cannot be built without a `Basis` (V2-002). No record can be built without `Common`,
  which carries its `Provenance` (V2-020). A claim's `statement.subject` must equal its `subject`. Edge endpoints are
  typed by the edge table, so `ClaimRef` and `CheckRef` cannot be swapped in Rust code.
- **Sentences (V2-001).** Claims, assumptions and obligations carry a sentence rendered from their statement by fixed
  templates. A stored sentence is accepted only if it equals the regenerated one byte for byte. Other records carry
  no sentence, and the parser refuses one.
- **Canonical bytes and digests.** `Record::canonical_bytes` is RFC 8785 JSON, produced by `serde_json_canonicalizer`
  0.4.1, pinned in the workspace. `Record::digest` is the SHA-256 of those bytes. `Digest` displays and parses as 64
  lowercase hex digits. The canonicalizer's RFC 8785 examples are tested here.
- **Costs.** `Cost` is an integer count of micro-dollars. It is written as a decimal string with exactly six fractional
  digits (`"0.012345"`), so there is one spelling per value and no binary float.
- **Network rules.** `Network::new` refuses duplicate identifiers, dangling edge endpoints, endpoints of the wrong node
  kind, self-edges on `depends_on` and `succeeds`, and any cycle in `depends_on`. A claim therefore never depends on
  itself, directly or through other claims.
- **No I/O.** The crate takes JSON text or values and returns records or errors. It reads no file, clock, random source
  or network.

## What the crate leaves to other crates

- **Meaning of checks.** It checks the shape of a `Trace`, not what a harness does with its steps. Running `failing_control`
  (which must fail) and `witness` (which must reach the case) belongs to the harness and the `adapters` crate.
- **Sources and symbols against code.** `content_digest`, `path`, `lines` and a claim's `subject` are not compared with
  any file or symbol table. That is the `repository` crate.
- **Identity and revisions.** Carry-over, orphans, Behavior Changed, and whether a `succeeds` edge is sound are not
  checked here. The crate checks only the kinds and the self-edge.
- **Staleness.** Which results go stale when a record changes belongs to `decision` and `evidence`.
- **Approval.** `ClaimStatus` has `observed` and `corroborated` only. Approval is out of the prototype.
- **Models.** Provenance names a model and a prompt version as text. The crate does not check them against any list.
- **Result semantics.** `Coverage`, `Correspondence` and `Freshness` are recorded, not computed.
- **Digest of non-record JSON.** `canonical_bytes` is defined for records only.

## Notes

- `serde_json_canonicalizer::to_string` contains an `unsafe` block. This crate calls only its safe `to_vec`, and
  `unsafe_code` is forbidden in this crate.
- Tests: `cargo test --locked` in `engine/`. The fixture is `tests/fixtures/waiting_queue.json`, a small network at
  revision `246b8b2`, modelled on the brief's waiting-queue example.
