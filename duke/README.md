# Hypertrial for Mac

Duke launches the local Hypertrial interface. Start it with `make dev` from the repository root or `make open` here. Use `make stop` to stop it. The launcher and development commands keep the Duke name.

## Review a project

1. Open **Inbox** and add a local Git repository. The inbox lists decisions, holds, active work and recent reports. Dismissals can be restored.
2. Select **Start Audit** in a project. Check the resolved commit, scope, model, and spending, time and round limits. An optional **Test Command** runs the target's own tests once in the audit's sandbox and records the result. The selected commit stays pinned if a branch moves while the form is open. Starting the audit can start the Docker runner, build missing images and spend from the budget. On a budget hold, raise the exhausted limits for the phase you are resuming.
3. Review the specification. Filter by claim kind or review status, follow dependencies and inspect cited source at the pinned revision. Compare stored versions when available. Resolve open questions and recheck saved edits. If the specification changes while you edit, review the new version before trying again. Approving the displayed version starts the next run.
4. Review the draft report. Select an outcome to inspect limits, mismatches and linked evidence. Unreached steps and historical results are identified separately. **Replay** re-runs one recorded check on its pinned revision beside the recorded run. It stores nothing, and missing replay material is shown as a gap. Completing review publishes a frozen report. New offline HTML exports include the evidence, and previous exports keep their original format.
5. Compare published reports from one project. Inspect scope, trace inputs and limits before interpreting a change. Manual pairings are advisory. **Prepare Re-Audit** carries forward the selected target's scope when available and starts at the current repository head. Review the form before starting.

**Chat** opens one metered thread per audit. A claim link opens the claim in the current specification when the stored record matches. For older citations, expand **Full Record** to inspect the original assumptions and acceptance criteria. A proposed edit requires **Apply Changes**.

Review markers and selections are local to the audit and exact artifact digest. They have no effect on approvals or evidence. Deleting an unpublished, idle audit also clears its markers.

## Before starting an audit

If Hypertrial cannot check for a running audit, select **Retry**. This repeats the check without starting a run. If Claude access is missing, open **Settings** from the model section in a new tab. Return to the setup form and confirm the model and limits. Pressing Enter in a limit field leaves the form open. Activate **Start Audit** to submit it.

If your session expires, open Duke from the Dock, then select **Refresh** in the original tab to keep your draft. Refresh only retries reads.

## Navigation and settings

- Use **⌘ K** or **Ctrl K** for projects, audits, revisions and actions. Use the arrow keys and Enter to choose a result. Escape closes search.
- Drag a divider or focus it and use Left and Right. At phone widths, select an item to move to its details and use **Back to List** to return.
- **Settings → Appearance → Workspace** switches between Review and Classic without moving projects or changing audit records. Review is the default when no preference has been saved. Theme, density, panel widths and audit defaults are saved locally.
- In **Audit Defaults**, wait for **Defaults saved**. If saving fails, the form keeps your edits and shows the error even if you change the theme. Select **Save Defaults** to try again.
- Settings also shows the runner, proof tools, Claude access and diagnostics. Use an existing `ant auth login` session or set a key in macOS Keychain.

See the [workspace specification](../docs/review-workspace.md) for read contracts, compatibility and verification. Run `make check` for types and unit tests or `make verify` for the browser suite too.
