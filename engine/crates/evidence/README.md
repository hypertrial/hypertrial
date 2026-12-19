# hypertrial-evidence

Results with the five evidence dimensions, freshness derived from the revision and what changed, and the gap listing
(V2-012). The crate is pure: it reads a `Network` and plain data, and returns plain data. It does no I/O and reads no
clock, randomness, threads or model.

Specification: `docs/v2-prototype.md` (Scope V2-012; Records; Verification, Gaps and the coverage measure) and
`docs/v2-plan.md` (Phase 1, `evidence`).

## Inputs

- **`Network`** (`hypertrial-contracts`): the records at one revision. Every claim, obligation, check, result and edge
  of that revision is in it.
- **`Changes`**: what changed since the revision the results were made at, as two plain sets.
  - `records`: the ids of records whose content changed. The caller lists an id when the record's content differs from
    the previous revision's record with that id. A change to `status` alone is not a content change, so the caller
    must not list it: corroborating a claim must not make its own results stale.
  - `symbols`: the qualified symbols whose code changed.
  - The caller computes both by comparing the two revisions. The crate does not diff networks, because a diff needs
    the previous network and this crate only needs the two sets.
- **`inventory`**: every symbol of the target, as a sorted set. The repository crate produces it. Without it the crate
  cannot say which code no trace reaches.

## Rules implemented

**V2-012 dimensions.** Every result view carries the five dimensions the brief requires: `artifact`, `method`,
`coverage` (degree, reached, gaps), `correspondence` and `freshness`. It also carries the run's own `outcome`,
`control_outcome` and `witness_reached`, and `counts_as_evidence`, which is `CheckResult::counts_as_evidence` from the
contracts crate. The two are reported separately: a result whose check passed can still not count, and the view says
so. Artifact and correspondence are plain fields of the view, so no view can be built without them.

**Freshness, derived and not stored.** A result is `Current` unless one of these holds, in which case it is `Stale` and
lists every reason:

1. `RevisionDiffers`: the result's revision is not the network's revision. `Network::new` already requires one revision
   for every record in a network, so this guards against results spliced in from another revision.
2. `ChangedRecord(id)`: a claim the result is for, or a record that claim depends on, changed. The record can be the
   claim itself, a `depends_on` edge, a `rests_on` or `cites` edge and its target, or the edge's own id.
3. `ChangedSymbol(symbol)`: the claim's subject changed, or a symbol the result reached changed.
4. `DependsOnStale(claim)`: a claim the result's claim depends on through `depends_on` is stale.

Staleness propagates along `depends_on` only. It is a fixed point: a claim is stale when it has its own reason, or when
a `depends_on` target is stale. `depends_on` is acyclic in a valid network, so the fixed point ends.

A result is for every claim that derives an obligation the result's check discharges.

**Gap listing (V2-012).** The gaps are:

- `UnreachedSymbol(symbol)`: a symbol in the inventory that no current (fresh) result reaches in its `coverage.reached`.
  Stale results do not count as reaching anything. Symbols listed only in some result's `gaps` are reached by nothing
  and are listed here too.
- `ObligationWithoutCheck(obligation)`: no check discharges it.
- `CheckWithoutResult(check)`: no result evidences it.
- `ClaimWithoutObligation(claim)`: the claim derives no obligation.

**Ordering.** Every list is sorted: claims by id, obligations and checks in their claim's order by id, results by id, gaps
by their derived order (variant, then identifier or symbol).

## Left to other crates

- Computing `Changes` from two revisions, and the symbol inventory: `repository`.
- Running checks and filling `coverage`: `adapters` and `runner`. This crate reads what a run recorded.
- Whether a result's outcome is acceptable as corroboration, self-judging, and the status rule: `decision`.
- Whether a gap is a finding: `decision`.
- Deciding whether a stale result must be rerun: `orchestration`.
