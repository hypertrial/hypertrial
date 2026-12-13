# Hypertrial review workspace

Hypertrial opens with an actionable inbox. A project shows sortable history, spend and state-specific actions. Starting an audit pins the selected revision and scope, discloses automatic setup and shows editable cost, time and round ceilings. A running audit exposes recorded activity and actual usage. A hold names the limiting resource and directs the operator to its recovery action. A saved human edit awaiting qualification is distinct from a lost run.

The review workspace has collapsible navigation, a focused selection and a contextual inspector. Keep the primary decision in reach, and offer keyboard search, deep links, comfortable and compact layouts and system, light and dark themes. At phone widths use sequential views, wrapping identifiers and stacked trace fields. Use Hypertrial in the UI and retain Duke where the installed launcher or developer tools use that name.

## Authority and decisions

The core owns audit facts. Inspecting evidence, pairing results and tracking progress must never run a check, call a model or change an audit. Keep the single-run constraint, existing prepare/commit decisions, stale refusals and explicit application of proposed edits. An approval starts the next run. Completing review publishes a frozen report. Progress is optional, local to Duke and keyed by audit, artifact kind and exact digest. Missing progress means unreviewed. Never reuse markers across artifact changes.

An open setup form keeps the displayed commit across background refreshes. An edit stays bound to the specification that opened its dialog. On resume, enforce the spending and time ceilings and the round ceiling for the phase being resumed. Hide obligation and settlement counts when the specification they depend on is stale or has changed.

Prioritize open questions, unknowns, inferences and changed claims. Show examples (kind, then start, action and result), the assumptions of the version (ID, version, text, justification, scope, invalidated-when and dependencies) with the assumption IDs each claim cites, dependencies, mapped files and exact cited source at the pinned commit. Separate resolved intent from open questions and specification mapping from verification coverage. Open questions are listed in Hypertrial's ranked order, each with its kind, consequence, example, affected claims and sources. Historical snapshots do not imply a complete ancestry. Chat remains one metered thread per audit with visible context.

Lead reports with outcomes, limits and mismatches. List each result's limits under Not Covered, and show its conflicting evidence with a count; each conflict opens in the evidence panel marked as conflicting and is never replayed, and the target's own test run shows its outcome, command and output. A proof shows its checked statement beside the obligation, with its assumptions, model links and checker, above its raw body. Distinguish current bugs, established observations, model-only results, gap outcomes, separate gap records and stale history. Show all evidence per obligation including proofs, reproductions, unreached steps and missing records. The mixed-audience offline export starts with outcomes followed by technical evidence. Preserve escaping, no scripts, no external resources, no embedded repository files, JSON compatibility and existing exports.

Keep the detail and its actions within the filtered list. When a trace covers multiple obligations, attribute a highlighted mismatch only to the obligations tested by that step. Keep the complete trace available for inspection.

Compare two published snapshots within one project. Prefer the linked prior audit, then the previous published audit. Pair only unique compatible obligations using content, assumptions and evidence requirements. Show changed scope and trace conditions. A manual pairing is advisory. Absence of a finding never proves a fix. Offer a prefilled audit, with explicit start only. Duke verifies that the prior audit belongs to the selected project before creating a re-audit.

## Additive protocol 3 reads

Under /api/v1/audits/:auditId use GET with validated parameters. Existing mutations and record formats stay compatible. Validate the paired bridge identity, registered project, audit, digest and record membership. Preserve session, origin, CSRF, no-store and frame limits. Return clear partial or unavailable states. All arrays below use stored snake_case record fields unless named explicitly.

- report.view at report-view takes digest, offset (default 0), limit (default 50, maximum 100). Return {digest, revision, scope, cas, fas, summary, state, total, offset, next: number|null, results, obligations, findings, gaps, missing: string[]}. Page across the concatenation of results, findings and gaps in that order. total counts those entries. Include related obligation records for returned result rows. Obligations, findings and gaps add a digest field. Reduce page size to fit frame. Fetch pages through next.
- report.evidence at evidence takes digest (report) and run (run digest). Return {run, check} as stored records including check body, or explicit unavailability. Only runs linked from the selected report are readable here.
- source.excerpt at source takes digest (CAS), path, first, last (positive integers, inclusive, at most 200 lines). Return {revision, path, first, last, total, text}. Only cited, in-scope, regular UTF-8 pinned inventory blobs with verified identity. No working tree fallback.
- cas.history at cas/history returns {versions: [{digest, version, status}], partial: boolean}. Bound results. Distinguish snapshots sharing a version. Record future CAS head updates and recover discoverable history without rewriting the store.
- audit.progress at progress returns {claims: number|null, obligations: number|null, checks: number|null, settled: number|null}. Only authoritative counts. Both audit.get and audit.list can additionally return needsRecheck: true for an idle human edit awaiting qualification.
- Duke GET and PATCH review-progress use kind (cas or report) and digest. Return {reviewed: string[], selected: string|null}. PATCH optionally sets selected and/or item plus reviewed boolean atomically. Store IDs only. Delete progress on audit deletion.
- Settings may add workspace ('classic' or 'review'), density ('compact' or 'comfortable'), sidebarCollapsed, navigationWidth, inspectorWidth and auditDefaults (full existing budget). Missing settings remain valid.

## Release and verification

Review is the default for new and existing profiles without an explicit workspace choice. Keep Classic selectable in Settings and share clients, subscriptions and mutations. Existing URLs, local projects, audit numbers and decisions must survive switching.

Baseline from waiting-queue at 1440 × 900: Audit 11 has 30 claims and its approval starts at y=7799. Audit 4 has 13 gap outcomes and its review action starts at y=4149. Audit 8 fetched 40 records and overflowed to 682px at 390px. Use sanitized fixtures only. Verify these cases, Audit 9 round exhaustion, 6 vs 8 differing scope, 8 vs 10 differing inputs, empty workspaces, long lists and missing evidence. Target at most five initial report requests for representative reports. Check keyboard, contrast, light/dark and widths 320, 390, 768, 1024, 1440 and 1920. Include an isolated server-to-browser check and the repository verification gates. No live credentials, paid operations or changes to local audits during testing.

## Interface and recovery checks

The first inbox should lead directly to connecting a repository or choosing a project for audit setup. Show pending decisions, setup needs and dismissed items independently of audit history. Never imply that a failed read is an empty result. Retry failed reads in place without repeating writes. Only the explicit Start Audit action submits an audit.

Verify that Enter in a limit field does not start a run. Check for an active audit before enabling Start Audit. Show missing Claude access even when the model list is populated. A failed session refresh must preserve work in progress without replaying submissions. Test a failed defaults save followed by an appearance change. Keep the error and the entered limits together until the user edits or retries.

At narrow content widths keep search and filters above the selectable items. Bound the long list itself so its controls cannot hide all results. Selection moves focus into the reading pane and a visible return action brings it back. Keep the decision text and action together without obscuring fields on short displays. Navigation and overflow menus must disclose their state, support keyboard dismissal and return focus. Keep pending repository confirmations open until the mutation settles. Keep drafts when changing chat context. Offline reports must remain self-contained and readable on paper.

Check both workspaces with isolated fixtures at the widths above and on short screens. Exercise empty, pending, unavailable, invalid, long and populated states, keyboard and pointer navigation, focus restoration, scope selection, retry and ambiguous submissions. Compare captures in both color schemes, run automated accessibility checks and the repository verification gate.
