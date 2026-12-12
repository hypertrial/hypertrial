// Values the web bundle reads without the schema library, so zod stays out of it.
export const defaultAuditBudget = { dollars: 10, wallClockSeconds: 7200, sclRounds: 10, ivlRounds: 30 };
// What a held audit needs from a person, as Hypertrial names it. `none` offers no action.
export const auditHoldActions = ['resume', 'raise_budget', 'edit_specification', 'new_audit', 'open_settings', 'none'] as const;
export type AuditHoldAction = (typeof auditHoldActions)[number];
// Duke's sentence for each hold action. The engine's own reason is shown only as secondary text beneath it.
export const auditHoldSentences: Record<AuditHoldAction, string> = {
  resume: 'The audit stopped before it finished. Resume it to continue.',
  raise_budget: 'The audit reached a limit in its budget. Raise the budget to continue.',
  edit_specification: 'The audit needs a change to the specification before it can continue. Edit the specification.',
  new_audit: 'This audit cannot continue with its scope. Start a new audit with a corrected scope.',
  open_settings: 'A setting the audit needs is not ready. Open Settings to fix it.',
  none: 'The audit is on hold.',
};
