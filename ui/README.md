# Local review

A maintainer starts with one pinned change, follows a claim to its citation and executed checks, then records a reasoned decision. The review stays advisory. All dynamic text is data. No remote resources, stored browser secrets, telemetry or untrusted markup.

    Hypertrial      | repository / short revision          Refresh
    Change review   | page name                          advisory
    Decision inbox  | counts and holds
    Claim detail    | subject and condition | evidence | owner
    Trusted base    | → cited lines, obligations, checks and control
    Settings        | → decision and reason
    Ledger          | → activity at this pin

Use dark navy ink on white, a fog sidebar, indigo actions, teal for observed passes and rust for holds. Use the system typeface, with monospace for identifiers and source. Rows, aligned rules and compact labels keep a long list scannable. The navigation moves above content on narrow screens. Keyboard focus follows navigation. Never rely on color alone.

Use pnpm install --frozen-lockfile and pnpm check in this directory. Run pnpm build before rebuilding the CLI after a TypeScript change. Browser assets are committed for offline cargo builds. The tests check for stale generated output, untrusted text, empty and stale states, and keyboard operation.

## Review scope

The change review lists findings, evidence gaps, unchecked cases, missing sources and cut-off source comparisons separately. Each recorded item has a concise summary, the original record remains available, and links open a claim only when its ID exists in the current review. Missing or malformed categories stay unavailable rather than appearing empty. Cut-off comparisons can come from the main report or new checks; duplicate records appear once. These lists show stored observations and never create an approval or finding. Text from records is rendered as text.

## Confirmed findings and responses

The decision inbox presents confirmed findings supplied by the owner feedback journal. Only an unanswered finding at the current revision and network, linked to a current claim and a review with no holds, offers a response. An owner selects Fix or Not useful, supplies a reason and explicitly records active review time in seconds. The form sends the exact finding, feedback tip and decision log. The server performs fresh personal authentication and refuses stale or unauthorized actions. A failed request remains disabled until refresh so an uncertain response is not silently repeated.

The ledger displays prior finding responses separately from stored review observations and claim decisions. Earlier feedback remains historical. A response does not approve a claim, apply a fix or authorize publication. Missing or malformed feedback cannot enable a form. All names, reasons and suggested fixes are rendered as text.

## Reading and navigating records

Keep keyboard focus visible after screen changes. When a citation has no recorded line range, show its path without inventing line numbers. Check populated and missing data on the owner screens with synthetic fixtures. The read-only [explorer](../docs/claim-explorer.md) keeps all authority and evidence checks in the engine.
