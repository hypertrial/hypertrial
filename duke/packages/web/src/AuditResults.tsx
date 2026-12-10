import { useId, useState, type ReactNode } from 'react';
import { useMutation, useQuery, useQueryClient, type UseMutationResult } from '@tanstack/react-query';
import type { AuditList, AuditQuestion, AuditResult, AuditRule, CampaignGetResult, PreparedDecision } from '@hypertrial/contracts';
import { post, request, RequestError } from './api';
import { campaignCap, limits, newAuditId } from './AuditRun';
import { Dialog, Empty, ErrorNotice, Status } from './ui';
import './audit-run.css';

// ResultsView({workspaceId, campaign, readOnly, busy, onDecideRule, onRunAgain}): shows the campaign's latest completed round,
// or an older one picked in the Round select. `campaign` is the campaign.get result; the parent shows loading and errors until it has one.
// Questions are answered here in one step (prepare, then commit). Rule decisions go to the parent through `onDecideRule`, which prepares
// each and opens its review step. `onRunAgain` runs once the next round is accepted, so the parent can show Run Audit.
// Query keys for invalidation after a decision: ['audits', workspaceId], ['audit-result', auditId], ['campaign', campaignId].

export type ResultQuestion = AuditQuestion & { unknownDecision?: { requestId: string } };
export type AuditResultView = Omit<AuditResult, 'questions'> & { questions?: ResultQuestion[] };
export type RuleAction = 'approve' | 'suggest' | 'unresolved';
export interface RuleDecisionRequest { auditId: string; obligationId: string; action: RuleAction; reason?: string }
type CampaignRun = CampaignGetResult['runs'][number];
type Batch = { rules: AuditRule[]; recorded: number; running: boolean; failed?: { rule: AuditRule; error: unknown } };

const decisionLabels: Record<AuditRule['decision']['status'], string> = { none: 'Not Decided', approve: 'Approved', suggest: 'Suggested a Change', unresolved: 'Left Unresolved' };
const stopTitles: Record<'all_pass' | 'run_cap' | 'two_cutoffs', string> = { all_pass: 'Every Rule Passes', run_cap: 'Three Rounds', two_cutoffs: 'Two Time-Limit Stops in a Row' };
const count = (value: number, noun: string) => `${value} ${noun}${value === 1 ? '' : 's'}`;
const undecidedRule = (rule: AuditRule) => rule.decision.status === 'none' || rule.decision.status === 'unresolved';

// Mentat writes one key per gap kind (audit_scope.py); unknown kinds fall back to their JSON.
export function gapLabel(gap: Record<string, unknown>): string {
  if (Array.isArray(gap.unmapped_paths)) return `Unmapped: ${gap.unmapped_paths.join(', ')}`;
  if ('unestablished_requirement' in gap) return 'Requirement Not Established';
  if (Array.isArray(gap.unestablished_dependencies)) return `Dependencies Not Established: ${gap.unestablished_dependencies.join(', ')}`;
  if (typeof gap.reason === 'string') return gap.reason;
  return JSON.stringify(gap);
}

// One plain sentence on why a rule is not passed, from what Mentat reported. Passing rules say their checks pass.
function whyRule(rule: AuditRule): string | undefined {
  if (rule.status === 'pass') return rule.checks.length ? 'Every check passes.' : undefined;
  const failed = rule.checks.find(check => check.failedLine)?.failedLine;
  if (rule.status === 'violation' && failed) return `The check failed on this line: ${failed}`;
  if (rule.gaps.length) return gapLabel(rule.gaps[0]);
  return rule.status === 'violation' ? 'Mentat found a violation of this rule.' : 'Mentat could not finish checking this rule.';
}

// Prepares and commits one decision with no review step, for answers and Accept All Passed. A failed commit may be unknown:
// the refetched results then carry unknownDecision, and that row shows Check Decision.
async function recordDecision(body: object) {
  const review = await post<PreparedDecision>('/decisions/prepare', body);
  await post('/decisions/commit', { requestId: review.requestId, token: review.token });
}

export function ResultsView({ workspaceId, campaign, readOnly, busy, onDecideRule, onRunAgain }: {
  workspaceId: string;
  campaign: CampaignGetResult;
  readOnly: boolean;
  busy: boolean;
  onDecideRule: (request: RuleDecisionRequest) => void;
  onRunAgain: () => void;
}) {
  const client = useQueryClient();
  const selectId = useId();
  const audits = useQuery({ queryKey: ['audits', workspaceId], queryFn: () => request<AuditList>(`/workspaces/${encodeURIComponent(workspaceId)}/audits`) });
  // Run Another Round starts from the latest completed round; an older round can be picked to read it.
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
  // Run Another Round's request state is held here, not in RunAgain: a refetch that moves the latest round shows Loading results, which
  // unmounts RunAgain, and that would drop a refusal and the audit ID a retry must keep. One ID per form, as in StartAudit:
  // a 5xx keeps it so a retry cannot start a second round; a 4xx gets a new one.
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
  if (!selected || !latest) return <Empty title="No Results Yet">Run Audit to see its results.</Empty>;
  if (result.isPending) return <p className="page-description" role="status">Loading results…</p>;
  if (result.isError || !result.data) return <>
    <ErrorNotice error={result.error ?? 'The results could not be loaded.'}/>
    <button className="button secondary" onClick={() => void result.refetch()}>Retry Loading Results</button>
  </>;
  const data = result.data;
  const questions = data.questions ?? [];
  const locked = readOnly || busy;
  const answeredHere = (question: ResultQuestion) => question.answer.status === 'answered' && question.answer.auditId === data.auditId;
  const unanswered = questions.filter(question => !answeredHere(question));
  const answered = questions.filter(answeredHere);
  const undecided = data.rules.filter(undecidedRule);
  // Accept All Passed takes the undecided passing rules that have no unknown outcome; a rule with one needs its Check Decision first.
  const batch = data.rules.filter(rule => rule.status === 'pass' && undecidedRule(rule) && !rule.unknownDecision);
  const pending = [
    undecided.length ? `${count(undecided.length, 'rule')} ${undecided.length === 1 ? 'needs' : 'need'} your decision` : '',
    unanswered.length ? `${count(unanswered.length, 'question')} ${unanswered.length === 1 ? 'needs' : 'need'} an answer` : '',
  ].filter(Boolean);
  const status = pending.length ? `${pending.join(', ')}.` : 'Every rule is decided.';
  const runOf = (auditId: string) => campaign.runs.find(run => run.auditId === auditId)?.run;
  const affects = (question: ResultQuestion) => data.rules.find(rule => rule.requirementId === question.requirementId)?.statement;
  // Refreshes what a decision changes, so an unknown outcome shows Check Decision on its row.
  const refresh = () => {
    void client.invalidateQueries({ queryKey: ['audits', workspaceId] });
    void client.invalidateQueries({ queryKey: ['audit', data.auditId] });
    void client.invalidateQueries({ queryKey: ['audit-result', data.auditId] });
    void client.invalidateQueries({ queryKey: ['campaign', campaign.campaignId] });
  };
  const groups: [string, AuditRule[]][] = [
    ['Violated', data.rules.filter(rule => rule.status === 'violation')],
    ['Could Not Finish', data.rules.filter(rule => rule.status === 'incomplete')],
    ['Passed', data.rules.filter(rule => rule.status === 'pass')],
  ];
  return <div className="audit-results">
    <ErrorNotice error={audits.error ?? reconcile.error}/>
    <div className="audit-campaign">
      <h2>{`Round ${selected.run} of ${campaignCap}`}</h2>
      {completed.length > 1 && <div className="audit-start">
        <label htmlFor={selectId}>Round</label>
        <select id={selectId} value={selected.auditId} onChange={event => setPicked(event.target.value)}>
          {completed.map(run => <option key={run.auditId} value={run.auditId}>{`Round ${run.run}`}</option>)}
        </select>
      </div>}
    </div>
    <p role="status">{status}</p>
    <h2>Questions</h2>
    {questions.length === 0 && <p className="page-description">No questions in this run.</p>}
    {unanswered.length > 0 && <ul className="console-list">{unanswered.map(question => {
      const earlier = question.answer.status === 'answered' ? { reason: question.answer.entry.reason ?? '', run: runOf(question.answer.auditId) } : undefined;
      return <QuestionCard key={question.questionId} question={question} auditId={data.auditId} affects={affects(question)} earlier={earlier} locked={locked} reconciling={reconcile.isPending} onCheck={requestId => reconcile.mutate(requestId)} onRecorded={refresh}/>;
    })}</ul>}
    {answered.length > 0 && <details className="console-disclosure">
      <summary>{`Answered (${answered.length})`}</summary>
      <ul className="console-list">{answered.map(question => <li key={question.questionId}>
        <strong>{question.question}</strong>
        {question.answer.status === 'answered' && <p>{question.answer.entry.reason}</p>}
      </li>)}</ul>
    </details>}
    {groups.map(([title, rules]) => rules.length > 0 && <section key={title} aria-label={title}>
      <h2>{`${title} (${rules.length})`}</h2>
      {title === 'Passed' && <AcceptAllPassed auditId={data.auditId} rules={batch} disabled={locked} refresh={refresh}/>}
      <ul className="console-list">{rules.map(rule => <RuleRow key={rule.obligationId} rule={rule} why={whyRule(rule)} locked={locked} reconciling={reconcile.isPending} onDecide={(action, reason) => onDecideRule({ auditId: data.auditId, obligationId: rule.obligationId, action, ...(reason !== undefined ? { reason } : {}) })} onCheck={requestId => reconcile.mutate(requestId)}/>)}</ul>
    </section>)}
    <RunAgain campaign={campaign} latest={latest} selected={selected} current={current} runAgain={runAgain} setLimit={setLimit}/>
    <details className="console-disclosure">
      <summary>Details</summary>
      <dl className="review-scope">
        <div><dt>Composition Digest</dt><dd>{data.compositionDigest}</dd></div>
        <div><dt>Scope Digest</dt><dd>{data.scopeDigest}</dd></div>
      </dl>
    </details>
  </div>;
}

// Run Another Round is on the latest completed round. It is disabled with the reason when the campaign has stopped, a round is active, an older round is selected, or rules are undecided.
function RunAgain({ campaign, latest, selected, current, runAgain, setLimit }: { campaign: CampaignGetResult; latest: CampaignRun; selected: CampaignRun; current: number; runAgain: UseMutationResult<{ auditId: string }, Error, string>; setLimit: (seconds: number) => void }) {
  const limitId = useId();
  const noteId = useId();
  const carries = campaign.again.carries;
  const carriedFrom = campaign.runs.find(run => run.auditId === carries?.fasFrom)?.run;
  const active = campaign.runs.find(run => run.status === 'queued' || run.status === 'running' || run.status === 'cancel_requested');
  const note: ReactNode = active ? `Round ${active.run} is in progress. Follow it in Run Audit.`
    : campaign.stop ? <><strong>No More Rounds: {stopTitles[campaign.stop.reason]}</strong> Edit and approve the scope to start over.</>
    : selected !== latest ? 'Run Another Round is available from the latest round.'
    : !carries ? 'Decide every rule above to run another round.'
    : `Run Another Round starts round ${latest.run + 1} of ${campaignCap} with a fresh state. It carries ${count(carries.suggestions, 'suggestion')}, ${count(carries.answers, 'answer')}${carriedFrom ? ` and the reviewed file mappings from round ${carriedFrom}` : ''}.`;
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
      <button className="button primary" aria-describedby={noteId} disabled={selected !== latest || !carries || runAgain.isPending} onClick={() => runAgain.mutate(latest.auditId)}>Run Another Round</button>
    </div>
  </div>;
}

// One question: a text field and Answer, which records the answer at once. Answers are replies, so there is no review step.
function QuestionCard({ question, auditId, affects, earlier, locked, reconciling, onCheck, onRecorded }: {
  question: ResultQuestion; auditId: string; affects?: string; earlier?: { reason: string; run?: number }; locked: boolean; reconciling: boolean; onCheck: (requestId: string) => void; onRecorded: () => void;
}) {
  const fieldId = useId();
  const [answer, setAnswer] = useState('');
  const [sending, setSending] = useState(false);
  const [failure, setFailure] = useState<unknown>();
  const unknown = question.unknownDecision;
  const reason = answer.trim();
  const submit = async () => {
    setSending(true);
    setFailure(undefined);
    try { await recordDecision({ kind: 'intent.answers', auditId, questionId: question.questionId, reason }); }
    catch (error) { setFailure(error); }
    finally { setSending(false); onRecorded(); }
  };
  return <li>
    <strong>{question.question}</strong>
    {affects && <small>{`Affects: ${affects}`}</small>}
    {earlier && <p className="audit-note">{`Answered${earlier.run ? ` in Round ${earlier.run}` : ''}: ${earlier.reason}`}</p>}
    {unknown ? <>
      <span className="status status-unconfirmed"><span className="status-dot"/>Decision Unconfirmed</span>
      <div className="section-actions"><button className="button secondary" disabled={reconciling} onClick={() => onCheck(unknown.requestId)}>Check Decision</button></div>
    </> : <>
      <label htmlFor={fieldId}>Your Answer</label>
      <textarea id={fieldId} className="audit-feedback" maxLength={2000} rows={3} value={answer} disabled={sending} onChange={event => setAnswer(event.target.value)}/>
      {failure instanceof RequestError && failure.status === 409 && <p className="notice">The answer was not recorded. If the report changed, answer the question again from the current run.</p>}
      <ErrorNotice error={failure}/>
      <div className="section-actions">
        <button className="button primary" disabled={locked || sending || !reason || reason.includes('\0')} onClick={() => void submit()}>Answer</button>
      </div>
    </>}
  </li>;
}

// One rule: its statement, why it is not passed, and its decision. Undecided rules offer the three decisions here; each opens the one review step.
function RuleRow({ rule, why, locked, reconciling, onDecide, onCheck }: {
  rule: AuditRule; why?: string; locked: boolean; reconciling: boolean; onDecide: (action: RuleAction, reason?: string) => void; onCheck: (requestId: string) => void;
}) {
  const fieldId = useId();
  const [suggesting, setSuggesting] = useState(false);
  const [feedback, setFeedback] = useState('');
  const unknown = rule.unknownDecision;
  const undecided = undecidedRule(rule);
  return <li>
    <strong>{rule.statement}</strong>
    {why && <p className="audit-note">{why}</p>}
    {unknown ? <>
      <span className="status status-unconfirmed"><span className="status-dot"/>Decision Unconfirmed</span>
      <div className="section-actions"><button className="button secondary" disabled={reconciling} onClick={() => onCheck(unknown.requestId)}>Check Decision</button></div>
    </> : <>
      {rule.decision.status !== 'none' && <p>{decisionLabels[rule.decision.status]}</p>}
      {undecided && <div className="section-actions">
        <button className="button secondary" disabled={locked} onClick={() => onDecide('approve')}>Approve</button>
        <button className="button secondary" disabled={locked} aria-expanded={suggesting} onClick={() => setSuggesting(open => !open)}>Suggest a Change</button>
        <button className="button secondary" disabled={locked} onClick={() => onDecide('unresolved')}>Leave Unresolved</button>
      </div>}
      {undecided && suggesting && <>
        <label htmlFor={fieldId}>Feedback</label>
        <textarea id={fieldId} className="audit-feedback" maxLength={2000} rows={3} value={feedback} onChange={event => setFeedback(event.target.value)}/>
        <div className="section-actions"><button className="button primary" disabled={locked || !feedback.trim()} onClick={() => onDecide('suggest', feedback.trim())}>Review Suggestion</button></div>
      </>}
    </>}
    <details className="console-disclosure">
      <summary>Details</summary>
      <dl className="review-scope">
        <div><dt>Rule ID</dt><dd><code>{rule.obligationId}</code></dd></div>
        {rule.checks.length > 0 && <div><dt>Checks</dt><dd><ul className="audit-list">{rule.checks.map((check, index) => <li key={index}><code>{check.command.join(' ')}</code> <Status value={check.status}/>{check.exitCode !== null && <small> Exit {check.exitCode}</small>}{check.failedLine && <small> {check.failedLine}</small>}</li>)}</ul></dd></div>}
        {rule.gaps.length > 0 && <div><dt>Gaps</dt><dd><ul className="audit-list">{rule.gaps.map((gap, index) => <li key={index}>{gapLabel(gap)}</li>)}</ul></dd></div>}
      </dl>
    </details>
  </li>;
}

// Accept All Passed: one dialog lists the passed rules, then each is prepared and committed in turn, each as its own journal entry.
// It stops at the first failure or unknown outcome and reports what was recorded. The trigger shows only for two or more rules.
function AcceptAllPassed({ auditId, rules, disabled, refresh }: { auditId: string; rules: AuditRule[]; disabled: boolean; refresh: () => void }) {
  const [batch, setBatch] = useState<Batch>();
  const accept = async () => {
    if (!batch) return;
    const list = batch.rules;
    let recorded = 0;
    let failed: Batch['failed'];
    setBatch({ ...batch, running: true });
    for (const rule of list) {
      try {
        await recordDecision({ kind: 'rule.decision', auditId, obligationId: rule.obligationId, action: 'approve' });
        recorded++;
        setBatch(current => current && { ...current, recorded });
      } catch (error) {
        failed = { rule, error };
        break;
      }
    }
    setBatch(current => current && { ...current, running: false, recorded, failed });
    refresh();
  };
  const total = batch?.rules.length ?? 0;
  return <>
    {rules.length >= 2 && <div className="section-actions">
      <button className="button secondary" disabled={disabled} onClick={() => setBatch({ rules, recorded: 0, running: false })}>{`Accept All Passed (${rules.length})`}</button>
    </div>}
    {batch && <Dialog title="Accept All Passed" close={() => { if (!batch.running) setBatch(undefined); }}>
      <p className="dialog-copy">Each rule below is recorded as approved, one at a time. Recording stops at the first rule that fails.</p>
      <ul className="audit-list">{batch.rules.map(rule => <li key={rule.obligationId}>{rule.statement}</li>)}</ul>
      <p role="status">{`${batch.recorded} of ${total} recorded`}</p>
      {batch.failed && <>
        <ErrorNotice error={batch.failed.error}/>
        <p>Recorded:</p>
        <ul className="audit-list">{batch.rules.slice(0, batch.recorded).map(rule => <li key={rule.obligationId}>{rule.statement}</li>)}</ul>
        <p>Not recorded:</p>
        <ul className="audit-list">{batch.rules.slice(batch.recorded).map(rule => <li key={rule.obligationId}>{rule.statement}</li>)}</ul>
        <p className="audit-note">A rule that shows Decision Unconfirmed needs Check Decision before it is recorded again.</p>
      </>}
      <div className="dialog-actions">
        <button className="button secondary" disabled={batch.running} onClick={() => setBatch(undefined)}>{batch.recorded === total || batch.failed ? 'Close' : 'Cancel'}</button>
        {!batch.failed && batch.recorded < total && <button className="button primary" disabled={batch.running} onClick={() => void accept()}>{batch.running ? 'Recording…' : `Approve ${total} Rules`}</button>}
      </div>
    </Dialog>}
  </>;
}
