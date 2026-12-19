# hypertrial-evidence

Results with the five evidence dimensions (V2-012), freshness derived from the revision and from what changed, and the gap
listing. Pure: no I/O, no clock, no randomness, no threads, no model calls. Every list it returns is sorted.

## Inputs

- `recorded`: the network the results are in. The view's structure (claims, obligations, checks, results and edges) is
  this network's.
- `current`: the network the results are judged against. Its revision is the one freshness is judged at.
- `symbols`: `SymbolChanges` from the recorded revision to the current one, with `Same`, `Changed` or `Unknown` per symbol.
  A symbol that is not listed is `Unknown`, and `Unknown` is treated as changed. The revisions must match the two networks,
  or the call fails with `SymbolRevisions`.
- `inventory`: the symbols of the target, so code no result reaches can be named.

## Record changes (computed here)

`RecordChanges::between(from, to)` lists the records that changed, were added or were removed, by digest. Two
normalisations apply before digests are compared:

- The revision is ignored. A new revision alone changes no record.
- A claim's status is ignored. Corroborating a claim changes no content.

The caller does not supply changes between networks. Only symbol changes are supplied.

## Five dimensions (V2-012, V2-010)

Each `ResultView` carries Artifact, Method, Coverage (degree, reached and gaps), Correspondence and Freshness, together with
the run's outcome, control outcome and witness. `counts_as_evidence` is true when the control failed and the witness reached
the case (V2-010). The outcome and the count are reported separately.

## Freshness

A result is stale when at least one reason holds. Every reason is listed, sorted:

- `RevisionDiffers(r)`: the result was made at a revision other than the current one.
- `ChangedRecord(id)`: a record the result depends on changed. This covers the claim, the check the result evidences, the
  obligation that check discharges, the `derives` or `discharges` edge joining them, the claim's own `depends_on`,
  `rests_on` and `cites` edges, and the targets of its `rests_on` and `cites` edges. A changed `depends_on` target makes the
  claim stale through `DependsOnStale`, not here (brief, Records section).
- `ChangedSymbol(s)`: the claim's subject, or a symbol the result reached, changed or is `Unknown`.
- `DependsOnStale(id)`: a claim the result's claim depends on through `depends_on` is stale. Staleness follows `depends_on`
  to a fixed point.

## Gap listing (V2-012)

`Evidence::gaps` is a listing, not a finding. It lists:

- `UnreachedSymbol(s)`: a symbol of the inventory that no current result that counts as evidence reaches. A result that does
  not count, or that is stale, reaches nothing.
- `ObligationWithoutCheck(o)`: an obligation no check discharges.
- `CheckWithoutResult(c)`: a check no result evidences.
- `ClaimWithoutObligation(c)`: a claim that derives no obligation. Such a claim cannot be checked, so nothing can make it fail.

## Ordering and leftovers

Claims, results, gaps and every target list are sorted by identifier. The view does not depend on the order of records.

Not determined by the brief, and left as stated here:

- The view's structure comes from `recorded`. `current` contributes its revision, its records for changes, and the
  symbol changes. A current network without results is valid, because results belong to runs.
- A result of the recorded revision is listed with `RevisionDiffers` when the current revision differs. It is not dropped.
