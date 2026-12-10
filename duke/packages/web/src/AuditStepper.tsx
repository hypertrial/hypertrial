// The Audit steps, shared by the project page and the Audit page. `step` is where the audit stands (marks done and current), or
// unknown when the needs list has none; `page` is the step the Audit page is showing (selected). Each pill links to the Audit page step that handles it.
import { Link } from 'react-router-dom';
import type { AuditPage, AuditStep } from '@hypertrial/contracts';

const steps = [
 ['copy', 'Private Copy', 'copy'], ['rules', 'Rules', 'rules'], ['trial-run', 'Trial Run', 'rules'],
 ['approve', 'Approve Scope', 'rules'], ['run', 'Run Audit', 'run'], ['results', 'Review Results', 'results'],
] as const;
// The index of the step in progress; 'done' is past the last step, so every step is complete.
const index: Record<AuditStep, number> = { copy: 0, rules: 1, 'trial-run': 2, approve: 3, run: 4, running: 4, results: 5, done: 6 };
const pageOf: Record<AuditStep, AuditPage> = { copy: 'copy', rules: 'rules', 'trial-run': 'rules', approve: 'rules', run: 'run', running: 'run', results: 'results', done: 'results' };
const pages: AuditPage[] = ['copy', 'rules', 'run', 'results'];

// The page that opens when the URL names none. A step Duke does not know opens the copy.
export function auditPage(step?: AuditStep): AuditPage {
  return (step && pageOf[step]) || 'copy';
}

export function requestedAuditPage(value: string | null): AuditPage | undefined {
  return pages.find(page => page === value);
}

// One pill is the viewed page: on the Rules page it is the audit's step when that is a rules step, else Rules.
export function AuditStepper({ step, page, href }: { step?: AuditStep; page?: AuditPage; href: (page: AuditPage) => string }) {
  const rulesStep = step === 'rules' || step === 'trial-run' || step === 'approve';
  const viewed = page === 'rules' ? (rulesStep ? step : 'rules') : page === 'copy' ? 'copy' : page === 'run' ? 'run' : page === 'results' ? 'results' : undefined;
  const current = step ? index[step] : -1;
  return <nav aria-label="Audit steps"><ol className="audit-steps">{steps.map(([key, label, destination], position) => {
    const state = position < current ? 'done' : position === current ? 'current' : 'plain';
    const selected = key === viewed;
    return <li key={key} data-state={state}><Link to={href(destination)} className={selected ? 'selected' : undefined} aria-current={selected ? 'page' : state === 'current' ? 'step' : undefined}>{label}</Link></li>;
  })}</ol></nav>;
}
