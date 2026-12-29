# Hypertrial v2 claim explorer

One developer should be able to open the v2 preview on this MacBook and see what changed, which claims depend on it, and which evidence supports the conclusion. Keep the behavior, change and comparison visible together at 125% browser zoom.

## In scope

- Keep `make preview` on the real prerecorded one-claim queue. Keep `hypertrial open` on the current stored project. Both stay read-only on private loopback.
- Reuse the embedded UI. Show a focusable graph or equivalent list, a claim and evidence inspector, and a comparison history in one workspace. Use navy text, indigo selection, teal passes, rust mismatches, amber holds and a light dotted canvas. Pair color with text.
- Keep the owner interface, authenticated actions, runner, full [v2 requirements](v2-acceptance.md) and [preview checklist](python-preview-acceptance.md) intact. Work stays local. Publication requires a separate decision.

## What the example proves

| Recorded check | A · 19d57be | B · ba1d610 | C · 269f0b2 |
| --- | --- | --- | --- |
| Existing exception test | Passed | Passed | Passed |
| Draft check | Passed | Failed | Passed |
| Size after rejection | 1 | 2, expected 1 | 1 |

Keep **Observation from an unapproved draft** in view. Explain that the existing test checked the exception. The extra check also inspected size. A failed negative control is expected. Intent and source support are unresolved.

## First view

- Open at C with the repair and B’s “expected 1, observed 2” together.
- Expand the real claim, obligation, check and result into a compact evidence chain.
- Offer an example switcher only on the recording. The separate, clearly marked illustrative queue has validated branching and shared dependencies. Every illustrative claim says **Not run** and **Unapproved**. No observation carries over between examples.

## Interaction and evidence

- Keep the graph pinned to C while inspecting A or B. Label each revision. Earlier observations show only their own tests, comparison, control, witness and evidence identifiers. When full records are unavailable for that revision, explain the limit.
- Click or press Enter to inspect in place. Use **Focus** to recenter, expand prerequisites and dependents independently, and use Esc to reverse focus. Search by behavior or symbol with ⌘K. Preserve the same selection across Claims, Evidence, Changes, Graph and List.
- At 125% zoom, keep the compact inspector, current behavior, latest change and three-column comparison visible together. Scroll extra detail inside the inspector. On narrow windows use a keyboard-accessible drawer. Keep zoom, fit and pan accessible by keyboard and respect reduced motion.
- On longer histories, summarize the latest comparable change and current result. Offer the full verified timeline. A gap or changed input breaks the comparison. A stale or held history cannot establish a repair.
- Get the direct edges in one verified summary. Request evidence only for the selected claim and reuse it within this view until Refresh. Check every response against the active pins, selection and example. Drop stale results. No persistent cache or browser storage.
- Keep execution and approval separate. Distinguish people’s decisions from recorded observations. Show untested, incomplete, incomparable and unavailable states plainly. Changes may suggest downstream rechecks without labeling them failures.

## Findings before implementation

- The [recording](../engine/examples/python-queue/review.json) contains a claim, an obligation, a check and a result. The [test source](../engine/examples/python-queue/test_queue.py) explains why the exception test passed. A project receipt alone cannot explain what a test asserted.
- The [engine](../engine/crates/cli/src/review/graph.rs) indexes each validated dependency from prerequisite to dependent. Impact follows every reachable path and includes the starting claim. Use it only for highlighting. Count unique neighbors and exclude the starting claim. Missing relationships have a different meaning from a verified empty set.
- The [comparison](../engine/crates/cli/src/review/observations.rs) requires adjacent commits and matching inputs, including the check, draft, environment and tests. The synthetic recording has one claim. Stored projects can have a separate history for each claim. Earlier entries carry their own observations and pins. The graph and full evidence belong to the current revision.
- The [owner interface](../ui/app.ts) loads a fresh summary on each screen and makes two more requests on claim detail. The [read-only explorer](../ui/explorer.ts) loads one summary and only the selected claim’s detail. It reuses that detail until Refresh.

## Implementation and verification

1. Establish a read-only data contract. Return explicit recording or stored provenance and validated direct edges in the pinned summary. Validate the separate branching example with the Rust network checks. Test reversed arrows, a shared dependency, a longer indirect path, missing edges and isolation from the recorded observation.
2. Build the preview workspace with the existing TypeScript and embedded assets. Share selection, counts and typed evidence links across graph and list. Preserve claim positions and offer keyboard controls for search, expansion, focus, returning to previous focus, pan, zoom and fit.
3. Connect the inspector and history. Respect revision, network, decision log, draft and evidence pins. Clear stale details on refresh or changed selection. Show unavailable evidence with a recovery step. Keep source and trace text inert.
4. Verify the actual one-command browser experience and a stored project. Compare the UI to the CLI and recording. Inspect at 125% zoom, a short desktop window and phone width. Exercise keyboard access, reduced motion, stale replies, broken comparisons, link privacy and write refusals. Retain protected tests, add regressions, independently review and verify the frozen local revision. Run the contributor and v2 UI gates. Record skips and limits.

### Layout for the recording

```text
Prerecorded queue · Graph C       Find a claim ⌘K       Read only
┌─────────────────────────────────────────────┬───────────────────────┐
│ Claims   Evidence   Changes     Graph List  │ Claim        Evidence │
│                                             │ Reject a second item  │
│   Claim ── Obligation ── Check ── Result    │ Expected 1 · Saw 2    │
│                 Focus   −  +  Fit           │ Repaired at C         │
├─────────────────────────────────────────────┤ Draft · Intent open   │
│ History            A         B         C    │ Source unreviewed     │
│ Existing test     Pass      Pass      Pass  │                       │
│ Draft check       Pass      Fail      Pass  │                       │
│ Queue size          1         2         1   │                       │
└─────────────────────────────────────────────┴───────────────────────┘
```

These are evidence relationships. The mockup’s surrounding claims belong only in the illustrative network.

## Project overview

Start multi-claim projects in Graph with every claim present, including isolated nodes. Lay independent cards out in a responsive grid. Use only validated direct links when drawing a network. Keep the single recording on its evidence chain. Always show current project totals for claims, outcomes and draft status across views, even when inspecting one claim or a historical observation. Keep illustrative claims unrun and unapproved.

Selection opens detail without filtering. Focus explicitly narrows the graph to the selected claim and immediate neighbors. Show all restores the overview and keeps the selection. Esc reverses focus. List contains all claims. Keep graph controls clear of cards and make nearby and offscreen claims reachable with keys and search. Check six and eleven independent cards, a branching network, missing edges, mixed outcomes, focus, history, refresh and narrow layouts on a real browser at 125% zoom.

Graph and List show the current check outcome alongside any change, repair or incomparable comparison. A direct dependency stays visible even when another path connects the same two claims. Keyboard expansion keeps focus on the expansion control while more claims remain, then moves it to a newly revealed claim. Searching or restoring a selection in List brings the selected row into view.

Separate draft behaviors when they have distinct failure conditions. Group representative inputs for the same rule. Re-execute each new claim, control and witness on each revision with original native test selection and pinned sources. Keep earlier bundles intact and never transfer observations to new identities.

## Reading the review

- Open stored projects in Graph with all recorded claims discoverable. Keep totals and explicit lineage limits visible. Make card titles distinguishable, including when truncated, and keep execution distinct from draft status.
- On a narrow screen, keep each evidence label next to its own arrow. Selecting a record opens the drawer at that record. Distinguish identical filenames by their full paths in accessible names and List.
- Esc clears an active test filter before closing the inspector or restoring graph focus. Restoring focus leaves the drawer closed. Retain keyboard focus when selected evidence arrives.
- Lead with readable check steps and the cited source excerpt. Keep the exact raw records available. Let readers filter large test lists locally without changing totals or the recorded outcome. Preserve revision boundaries and unavailable states.
- Check the graph, history and inspector together at MacBook 125% zoom. Exercise the same review in list view, with keyboard input, and at narrow widths.
