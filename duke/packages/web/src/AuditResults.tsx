import { useId, useState, type ReactNode } from 'react';
import { useMutation, useQuery, useQueryClient, type UseMutationResult } from '@tanstack/react-query';
import type { AuditList, AuditQuestion, AuditResult, AuditRule, AuditRuleDecision, CampaignGetResult } from '@hypertrial/contracts';
import { post, request, RequestError } from './api';
import { campaignCap, limits, newAuditId } from './AuditRun';
import { IntentAnswerDialog } from './TaskView';
import { Dialog, Empty, ErrorNotice, Status } from './ui';
import './audit-run.css';

// ResultsView({workspaceId, campaign, onDecideRule, onAnswerQuestion, onRunAgain}): shows the campaign's latest completed run,
// or an older one picked in the Run select. `campaign` is the campaign.get result; the parent shows loading and errors until it has one.
// `onDecideRule` receives the Gate B choice and `onAnswerQuestion` the intent answer; the parent prepares each decision and opens
// its review step. `onRunAgain` runs once the next run is accepted, so the parent can show Run.
// Query keys for invalidation after a decision: ['audits', workspaceId], ['audit-result', auditId], ['campaign', campaignId].

export type ResultQuestion = AuditQuestion & { unknownDecision?: { requestId: string } };
export type AuditResultView = Omit<AuditResult, 'questions'> & { questions?: ResultQuestion[] };
export type RuleAction = 'approve' | 'suggest' | 'unresolved';
export interface RuleDecisionRequest { auditId: string; obligationId: string; action: RuleAction; reason?: string }
export interface QuestionAnswerRequest { auditId: string; questionId: string; reason: string }
type CampaignRun = CampaignGetResult['runs'][number];

const decisionLabels: Record<AuditRuleDecision['status'], string> = { none: 'Not Decided', approve: 'Approved', suggest: 'Suggested a Change', unresolved: 'Left Unresolved' };
const choices: { action: RuleAction; label: string }[] = [{ action: 'approve', label: 'Approve' }, { action: 'suggest', label: 'Suggest a Change' }, { action: 'unresolved', label: 'Leave Unresolved' }];
const stopTitles: Record<'all_pass' | 'run_cap' | 'two_cutoffs', string> = { all_pass: 'Every Rule Passes', run_cap: 'Three Runs', two_cutoffs: 'Two Time-Limit Stops in a Row' };
const count = (value: number, noun: string) => `${value} ${noun}${value === 1 ? '' : 's'}`;

// Mentat writes one key per gap kind (audit_scope.py); unknown kinds fall back to their JSON.
export function gapLabel(gap: Record<string, unknown>): string {
  if (Array.isArray(gap.unmapped_paths)) return `Unmapped: ${gap.unmapped_paths.join(', ')}`;
  if ('unestablished_requirement' in gap) return 'Requirement Not Established';
  if (Array.isArray(gap.unestablished_dependencies)) return `Dependencies Not Established: ${gap.unestablished_dependencies.join(', ')}`;
  if (typeof gap.reason === 'string') return gap.reason;
  return JSON.stringify(gap);
}

export function ResultsView({ workspaceId, campaign, onDecideRule, onAnswerQuestion, onRunAgain }: {
  workspaceId: string;
  campaign: CampaignGetResult;
  onDecideRule: (request: RuleDecisionRequest) => void;
  onAnswerQuestion: (request: QuestionAnswerRequest) => void;
  onRunAgain: () => void;
}) {
  const client = useQueryClient();
  const selectId = useId();
  const audits = useQuery({ queryKey: ['audits', workspaceId], queryFn: () => request<AuditList>(`/workspaces/${encodeURIComponent(workspaceId)}/audits`) });
  // Run Again starts from the latest completed run; an older run can be picked to read it.
  const completed = campaign.runs.filter(run => run.status === 'completed');
  const latest = completed.at(-1);
  const [picked, setPicked] = useState<string>();
  const selected = completed.find(run => run.auditId === picked) ?? latest;
  const result = useQuery({
    queryKey: ['audit-result', selected?.auditId],
    queryFn: () => request<AuditResultView>(`/audits/${encodeURIComponent(selected!.auditId)}/result`),
    enabled: !!selected,
  });
  const reconcile = useMutation({
    mutationFn: (requestId: string) => post('/decisions/reconcile', { requestId }),
    onSettled: () => {
      void client.invalidateQueries({ queryKey: ['audit-result', selected?.auditId] });
      void client.invalidateQueries({ queryKey: ['campaign', campaign.campaignId] });
    },
  });
  // Run Again's request state is held here, not in RunAgain: a refetch that moves the latest run shows Loading results, which
  // unmounts RunAgain, and that would drop a refusal and the audit ID a retry must keep. One ID per form, as in StartAudit:
  // a 5xx keeps it so a retry cannot start a second run; a 4xx gets a new one.
  const [limit, setLimit] = useState<number>();
  const [auditId, setAuditId] = useState(newAuditId);
  const seconds = audits.data?.audits.find(item => item.auditId === latest?.auditId)?.seconds;
  const current = limit ?? seconds ?? limits[0].seconds;
  const runAgain = useMutation({
    mutationFn: (from: string) => post<{ auditId: string }>(`/audits/${encodeURIComponent(from)}/again`, { auditId, seconds: current }),
    onSuccess: () => {
      setAuditId(newAuditId());
      void client.invalidateQueries({ queryKey: ['audits', campaign.workspaceId] });
      void client.invalidateQueries({ queryKey: ['campaign', campaign.campaignId] });
      onRunAgain();
    },
    onError: error => {
      if (error instanceof RequestError && error.status < 500) setAuditId(newAuditId());
      // A refusal means the campaign changed, so its stop or active note is refetched.
      if (error instanceof RequestError && error.status === 409) void client.invalidateQueries({ queryKey: ['campaign', campaign.campaignId] });
    },
  });
  const [deciding, setDeciding] = useState<AuditRule>();
  const [answering, setAnswering] = useState<ResultQuestion>();
  if (!selected || !latest) return <Empty title="No Results Yet">Start an audit in Run to see its results.</Empty>;
  if (result.isPending) return <p className="page-description" role="status">Loading results…</p>;
  if (result.isError || !result.data) return <>
    <ErrorNotice error={result.error ?? 'The results could not be loaded.'}/>
    <button className="button secondary" onClick={() => void result.refetch()}>Retry Loading Results</button>
  </>;
  const data = result.data;
  const questions = data.questions ?? [];
  const runOf = (auditId: string) => campaign.runs.find(run => run.auditId === auditId)?.run;
  const requirementOf = (requirementId: string | null) => requirementId && (data.rules.find(rule => rule.requirementId === requirementId)?.obligationId ?? requirementId);
  return <div className="audit-results">
    <ErrorNotice error={audits.error ?? reconcile.error}/>
    <div className="audit-campaign">
      <h2>Run {selected.run} of {campaignCap}</h2>
      {completed.length > 1 && <div className="audit-start">
        <label htmlFor={selectId}>Run</label>
        <select id={selectId} value={selected.auditId} onChange={event => setPicked(event.target.value)}>
          {completed.map(run => <option key={run.auditId} value={run.auditId}>Run {run.run}</option>)}
        </select>
      </div>}
    </div>
    <h2>Rules</h2>
    <div className="audit-scroll" role="region" aria-label="Audit Rules" tabIndex={0}>
      <table className="audit-table">
        <thead><tr><th scope="col">Rule</th><th scope="col">Statement</th><th scope="col">Verdict</th><th scope="col">Gaps</th><th scope="col">Checks</th><th scope="col">Decision</th><th scope="col">Action</th></tr></thead>
        <tbody>{data.rules.map(rule => <RuleRow key={rule.obligationId} rule={rule} reconciling={reconcile.isPending} onDecide={() => setDeciding(rule)} onCheck={requestId => reconcile.mutate(requestId)}/>)}</tbody>
      </table>
    </div>
    <h2>Questions</h2>
    {questions.length
      ? <div className="audit-scroll" role="region" aria-label="Audit Questions" tabIndex={0}>
        <table className="audit-table">
          <thead><tr><th scope="col">Question</th><th scope="col">Requirement</th><th scope="col">Answer</th><th scope="col">Action</th></tr></thead>
          <tbody>{questions.map(question => <QuestionRow key={question.questionId} question={question} auditId={data.auditId} requirement={requirementOf(question.requirementId)} runOf={runOf} reconciling={reconcile.isPending} onAnswer={() => setAnswering(question)} onCheck={requestId => reconcile.mutate(requestId)}/>)}</tbody>
        </table>
      </div>
      : <p className="page-description">No questions in this run.</p>}
    <RunAgain campaign={campaign} latest={latest} selected={selected} current={current} runAgain={runAgain} setLimit={setLimit}/>
    <dl className="review-scope">
      <div><dt>Composition Digest</dt><dd>{data.compositionDigest}</dd></div>
      <div><dt>Scope Digest</dt><dd>{data.scopeDigest}</dd></div>
    </dl>
    {deciding && <RuleChoice auditId={data.auditId} rule={deciding} close={() => setDeciding(undefined)} onDecideRule={onDecideRule}/>}
    {answering && <IntentAnswerDialog auditId={data.auditId} question={answering} close={() => setAnswering(undefined)} onReview={answer => {
      onAnswerQuestion({ auditId: data.auditId, questionId: answering.questionId, reason: answer.trim() });
      setAnswering(undefined);
    }}/>}
  </div>;
}

// Run Again is on the latest completed run. It is disabled with the reason when the campaign has stopped, a run is active, an older run is selected, or rules are undecided.
function RunAgain({ campaign, latest, selected, current, runAgain, setLimit }: { campaign: CampaignGetResult; latest: CampaignRun; selected: CampaignRun; current: number; runAgain: UseMutationResult<{ auditId: string }, Error, string>; setLimit: (seconds: number) => void }) {
  const limitId = useId();
  const noteId = useId();
  const carries = campaign.again.carries;
  const carriedFrom = campaign.runs.find(run => run.auditId === carries?.fasFrom)?.run;
  const active = campaign.runs.find(run => run.status === 'queued' || run.status === 'running' || run.status === 'cancel_requested');
  const note: ReactNode = active ? `Run ${active.run} is in progress. Follow it in Run.`
    : campaign.stop ? <><strong>Campaign Finished: {stopTitles[campaign.stop.reason]}</strong> Edit and approve the scope to start a new campaign.</>
    : selected !== latest ? 'Run Again is available from the latest run.'
    : !carries ? 'Decide every rule above to run again.'
    : `Run Again starts run ${latest.run + 1} of ${campaignCap} with a fresh state. It carries ${count(carries.suggestions, 'suggestion')}, ${count(carries.answers, 'answer')}${carriedFrom ? ` and the reviewed file mappings from run ${carriedFrom}` : ''}.`;
  return <div className="audit-again">
    <p id={noteId} role="status">{note}</p>
    {carries && <div className="audit-start">
      <label htmlFor={limitId}>Time Limit</label>
      <select id={limitId} value={current} disabled={runAgain.isPending} onChange={event => setLimit(Number(event.target.value))}>
        {limits.map(item => <option key={item.seconds} value={item.seconds}>{item.label}</option>)}
      </select>
    </div>}
    <ErrorNotice error={runAgain.error}/>
    <div className="section-actions">
      <button className="button primary" aria-describedby={noteId} disabled={selected !== latest || !carries || runAgain.isPending} onClick={() => runAgain.mutate(latest.auditId)}>Run Again</button>
    </div>
  </div>;
}

function RuleRow({ rule, reconciling, onDecide, onCheck }: { rule: AuditRule; reconciling: boolean; onDecide: () => void; onCheck: (requestId: string) => void }) {
  const unknown = rule.unknownDecision;
  return <tr>
    <td><code>{rule.obligationId}</code></td>
    <td>{rule.statement}</td>
    <td><Status value={rule.status}/></td>
    <td>{rule.gaps.length ? <ul className="audit-list">{rule.gaps.map((gap, index) => <li key={index}>{gapLabel(gap)}</li>)}</ul> : 'None'}</td>
    <td>{rule.checks.length ? <ul className="audit-list">{rule.checks.map((check, index) => <li key={index}><code>{check.command.join(' ')}</code> <Status value={check.status}/></li>)}</ul> : 'None'}</td>
    <td>{unknown ? <span className="status status-unconfirmed"><span className="status-dot"/>Decision Unconfirmed</span> : decisionLabels[rule.decision.status]}</td>
    <td>{unknown
      ? <button className="button secondary" disabled={reconciling} onClick={() => onCheck(unknown.requestId)}>Check Decision</button>
      : rule.decision.status === 'none' || rule.decision.status === 'unresolved'
        ? <button className="button secondary" onClick={onDecide}>{rule.decision.status === 'none' ? 'Decide Rule' : 'Change Decision'}</button>
        : 'Recorded'}
    </td>
  </tr>;
}

// An answer is recorded once per run, so an answer from an earlier run is shown but does not count as recorded here.
function QuestionRow({ question, auditId, requirement, runOf, reconciling, onAnswer, onCheck }: { question: ResultQuestion; auditId: string; requirement?: string | null; runOf: (auditId: string) => number | undefined; reconciling: boolean; onAnswer: () => void; onCheck: (requestId: string) => void }) {
  const answer = question.answer;
  const here = answer.status === 'answered' && answer.auditId === auditId;
  const unknown = question.unknownDecision;
  return <tr>
    <td>{question.question}</td>
    <td>{requirement ? <code>{requirement}</code> : 'None'}</td>
    <td>{answer.status === 'answered' ? <>{answer.entry.reason}{!here && <span className="audit-note"> From run {runOf(answer.auditId)}</span>}</> : 'Not Answered'}</td>
    <td>{unknown
      ? <button className="button secondary" disabled={reconciling} onClick={() => onCheck(unknown.requestId)}>Check Decision</button>
      : here ? 'Recorded' : <button className="button secondary" onClick={onAnswer}>Answer Question</button>}
    </td>
  </tr>;
}

// Gate B, choose step. The review step (DecisionDialog) is opened by the parent through onDecideRule.
function RuleChoice({ auditId, rule, close, onDecideRule }: { auditId: string; rule: AuditRule; close: () => void; onDecideRule: (request: RuleDecisionRequest) => void }) {
  const group = useId();
  const feedbackId = useId();
  const [action, setAction] = useState<RuleAction>();
  const [feedback, setFeedback] = useState('');
  const reason = feedback.trim();
  const ready = !!action && (action !== 'suggest' || reason.length > 0);
  return <Dialog title="Decide Rule" close={close}>
    <p className="dialog-copy"><code>{rule.obligationId}</code> {rule.statement}</p>
    <fieldset className="audit-choice">
      <legend>Decision</legend>
      {choices.map((choice, index) => <label key={choice.action} className="audit-radio">
        <input type="radio" name={group} value={choice.action} checked={action === choice.action} onChange={() => setAction(choice.action)} data-autofocus={index === 0 ? true : undefined}/>
        {choice.label}
      </label>)}
    </fieldset>
    {action === 'suggest' && <>
      <label htmlFor={feedbackId}>Feedback</label>
      <textarea id={feedbackId} className="audit-feedback" required maxLength={2000} rows={5} value={feedback} onChange={event => setFeedback(event.target.value)}/>
    </>}
    <div className="dialog-actions">
      <button className="button secondary" onClick={close}>Cancel</button>
      <button className="button primary" disabled={!ready} onClick={() => {
        if (!action) return;
        onDecideRule({ auditId, obligationId: rule.obligationId, action, ...(action === 'suggest' ? { reason } : {}) });
        close();
      }}>Review Decision</button>
    </div>
  </Dialog>;
}
