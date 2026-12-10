import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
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
// `left` counts the rules that changed between opening the dialog and confirming it, so they were not recorded.
type Batch = { auditId: string; round: number; rules: AuditRule[]; left: number; recorded: number; running: boolean; stopping: boolean; failed?: { rule: AuditRule; error: unknown } };

const decisionLabels: Record<AuditRule['decision']['status'], string> = { none: 'Not Decided', approve: 'Approved', suggest: 'Suggested a Change', unresolved: 'Left Unresolved' };
const sourceLabels: Record<AuditQuestion['source'], string> = { agent: 'Agent asked', deferral: 'Deferred requirement', uncertain_requirement: 'Uncertain requirement' };
const stopTitles: Record<'all_pass' | 'run_cap' | 'two_cutoffs', string> = { all_pass: 'Every Rule Passes', run_cap: 'Three Rounds', two_cutoffs: 'Two Time-Limit Stops in a Row' };
const count = (value: number, noun: string) => `${value} ${noun}${value === 1 ? '' : 's'}`;
const undecidedRule = (rule: AuditRule) => rule.decision.status === 'none' || rule.decision.status === 'unresolved';
// Approve All Passed records only passing rules with no decision and no unknown outcome.
const batchable = (rule: AuditRule) => rule.status === 'pass' && rule.decision.status === 'none' && !rule.unknownDecision;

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
  if (rule.status === 'pass') return rule.checks.length ? 'Every check passes.' : 'No check ran for this rule.';
  const failed = rule.checks.find(check => check.failedLine)?.failedLine;
  if (rule.status === 'violation' && failed) return `The check failed: ${failed.replace(/^FAILED\s+/, '')}`;
  if (rule.gaps.length) return gapLabel(rule.gaps[0]);
  return rule.status === 'violation' ? 'Mentat found a violation of this rule.' : 'Mentat could not finish checking this rule.';
}

// Prepares and commits one decision with no review step, for answers and Approve All Passed. A failed commit may be unknown:
// the refetched results then carry unknownDecision, and that row shows Check Decision.
async function recordDecision(body: object) {
  // Time-boxed so a hung request cannot keep the page locked. A commit that times out may still have been recorded.
  const review = await post<PreparedDecision>('/decisions/prepare', body, { signal: AbortSignal.timeout(30_000) });
  await post('/decisions/commit', { requestId: review.requestId, token: review.token }, { signal: AbortSignal.timeout(30_000) });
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
  // Approve All Passed runs here, so its state locks every row, answer, the round select and Run Another Round while it records.
  const [batchRunning, setBatchRunning] = useState(false);
  if (!selected || !latest) return <Empty title="No Results Yet">Run Audit to see its results.</Empty>;
  if (result.isPending) return <p className="page-description" role="status">Loading results…</p>;
  if (result.isError || !result.data) return <>
    <ErrorNotice error={result.error ?? 'The results could not be loaded.'}/>
    <button className="button secondary" onClick={() => void result.refetch()}>Retry Loading Results</button>
  </>;
  const data = result.data;
  const questions = data.questions ?? [];
  const locked = readOnly || busy || batchRunning;
  const answeredHere = (question: ResultQuestion) => question.answer.status === 'answered' && question.answer.auditId === data.auditId;
  const unanswered = questions.filter(question => !answeredHere(question));
  const answered = questions.filter(answeredHere);
  const undecided = data.rules.filter(undecidedRule);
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
        <select id={selectId} value={selected.auditId} disabled={batchRunning} onChange={event => setPicked(event.target.value)}>
          {completed.map(run => <option key={run.auditId} value={run.auditId}>{`Round ${run.run}`}</option>)}
        </select>
      </div>}
    </div>
    <p role="status">{status}</p>
    <h2>Questions</h2>
    {questions.length === 0 && <p className="page-description">No questions in this run.</p>}
    {unanswered.length > 0 && <ul className="console-list">{unanswered.map(question => {
      const earlier = question.answer.status === 'answered' ? { reason: question.answer.entry.reason ?? '', run: runOf(question.answer.auditId) } : undefined;
      return <QuestionCard key={`${data.auditId}:${question.questionId}`} question={question} auditId={data.auditId} affects={affects(question)} earlier={earlier} locked={locked} reconciling={reconcile.isPending} onCheck={requestId => reconcile.mutate(requestId)} onRecorded={refresh}/>;
    })}</ul>}
    {answered.length > 0 && <details className="console-disclosure">
      <summary>{`Answered (${answered.length})`}</summary>
      <ul className="console-list">{answered.map(question => <li key={`${data.auditId}:${question.questionId}`}>
        <strong>{question.question}</strong>
        <p className="audit-note">{sourceLine(question, affects(question))}</p>
        {question.answer.status === 'answered' && <p>{question.answer.entry.reason}</p>}
        {question.unknownDecision && <UnknownOutcome requestId={question.unknownDecision.requestId} label={question.question} disabled={locked || reconcile.isPending} onCheck={requestId => reconcile.mutate(requestId)}/>}
      </li>)}</ul>
    </details>}
    {groups.map(([title, rules]) => rules.length > 0 && <section key={title} aria-label={title}>
      <h2>{`${title} (${rules.length})`}</h2>
      {title === 'Passed' && <AcceptAllPassed auditId={data.auditId} round={selected.run} rules={data.rules} locked={locked} readOnly={readOnly} onRunning={setBatchRunning} refresh={refresh}/>}
      <ul className="console-list">{rules.map(rule => <RuleRow key={`${data.auditId}:${rule.obligationId}`} rule={rule} why={whyRule(rule)} locked={locked} reconciling={reconcile.isPending} onDecide={(action, reason) => onDecideRule({ auditId: data.auditId, obligationId: rule.obligationId, action, ...(reason !== undefined ? { reason } : {}) })} onCheck={requestId => reconcile.mutate(requestId)}/>)}</ul>
    </section>)}
    <RunAgain campaign={campaign} latest={latest} selected={selected} current={current} locked={locked} runAgain={runAgain} setLimit={setLimit}/>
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
function RunAgain({ campaign, latest, selected, current, locked, runAgain, setLimit }: { campaign: CampaignGetResult; latest: CampaignRun; selected: CampaignRun; current: number; locked: boolean; runAgain: UseMutationResult<{ auditId: string }, Error, string>; setLimit: (seconds: number) => void }) {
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
      <select id={limitId} value={current} disabled={locked || runAgain.isPending} onChange={event => setLimit(Number(event.target.value))}>
        {limits.map(item => <option key={item.seconds} value={item.seconds}>{item.label}</option>)}
      </select>
    </div>}
    <ErrorNotice error={runAgain.error}/>
    <div className="section-actions">
      <button className="button primary" aria-describedby={noteId} disabled={locked || selected !== latest || !carries || runAgain.isPending} onClick={() => runAgain.mutate(latest.auditId)}>Run Another Round</button>
    </div>
  </div>;
}

// A decision whose outcome Mentat could not confirm. Check Decision reads the journal; it never records the decision again.
function UnknownOutcome({ requestId, label, disabled, onCheck }: { requestId: string; label: string; disabled: boolean; onCheck: (requestId: string) => void }) {
  return <>
    <span className="status status-unconfirmed"><span className="status-dot"/>Decision Unconfirmed</span>
    <div className="section-actions"><button className="button secondary" aria-label={`Check Decision: ${label}`} disabled={disabled} onClick={() => onCheck(requestId)}>Check Decision</button></div>
  </>;
}

// The question's source in plain words, then the rule it affects, or the raw requirement ID when no rule matches.
const sourceLine = (question: ResultQuestion, affects?: string) => `${sourceLabels[question.source]}${affects ? ` · Affects: ${affects}` : question.requirementId ? ` · Requirement ${question.requirementId}` : ''}`;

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
    catch (error) { setFailure(error); setSending(false); }
    // A recorded answer keeps the card disabled until the refetch moves the question to Answered.
    onRecorded();
  };
  return <li>
    <strong>{question.question}</strong>
    <p className="audit-note">{sourceLine(question, affects)}</p>
    {earlier && <p className="audit-note">{`Answered${earlier.run ? ` in Round ${earlier.run}` : ''}: ${earlier.reason}`}</p>}
    {unknown ? <UnknownOutcome requestId={unknown.requestId} label={question.question} disabled={locked || reconciling} onCheck={onCheck}/> : <>
      <label htmlFor={fieldId}>Your Answer</label>
      <textarea id={fieldId} className="audit-feedback" maxLength={2000} rows={3} value={answer} disabled={sending} onChange={event => setAnswer(event.target.value)}/>
      {failure instanceof RequestError && failure.status === 409 && <p className="notice">The answer was not recorded. If the report changed, answer the question again from the current run.</p>}
      <ErrorNotice error={failure}/>
      <div className="section-actions">
        <button className="button primary" aria-label={`Answer: ${question.question}`} disabled={locked || sending || !reason || reason.includes('\0')} onClick={() => void submit()}>Answer</button>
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
    {unknown ? <UnknownOutcome requestId={unknown.requestId} label={rule.statement} disabled={locked || reconciling} onCheck={onCheck}/> : <>
      {rule.decision.status !== 'none' && <p>{decisionLabels[rule.decision.status]}</p>}
      {undecided && <div className="section-actions">
        <button className="button secondary" aria-label={`Approve: ${rule.statement}`} disabled={locked} onClick={() => onDecide('approve')}>Approve</button>
        <button className="button secondary" aria-label={`Suggest a Change: ${rule.statement}`} disabled={locked} aria-expanded={suggesting} onClick={() => setSuggesting(open => !open)}>Suggest a Change</button>
        <button className="button secondary" aria-label={`Leave Unresolved: ${rule.statement}`} disabled={locked} onClick={() => onDecide('unresolved')}>Leave Unresolved</button>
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

// Approve All Passed: one dialog lists the passed rules with no decision, then each is prepared and committed in turn, each as its own
// journal entry. It stops at the first failure or when Stop is pressed, and reports what was recorded. The dialog cannot be dismissed while it records.
function AcceptAllPassed({ auditId, round, rules, locked, readOnly, onRunning, refresh }: { auditId: string; round: number; rules: AuditRule[]; locked: boolean; readOnly: boolean; onRunning: (running: boolean) => void; refresh: () => void }) {
  const [batch, setBatch] = useState<Batch>();
  // Read by the loop between rules, so Stop ends the batch after the rule in flight.
  const stop = useRef(false);
  // The batch also ends after the rule in flight if Duke goes offline or the person leaves the page: nothing records unseen.
  const offline = useRef(readOnly);
  offline.current = readOnly;
  useEffect(() => () => { stop.current = true; }, []);
  const candidates = rules.filter(batchable);
  const open = () => {
    stop.current = false;
    setBatch({ auditId, round, rules: candidates, left: 0, recorded: 0, running: false, stopping: false });
  };
  const accept = async () => {
    if (!batch || batch.auditId !== auditId) return;
    // Each rule is checked against the current data: one that is no longer passed and undecided is left out and counted.
    const ready = batch.rules.filter(rule => { const live = rules.find(item => item.obligationId === rule.obligationId); return !!live && batchable(live); });
    let recorded = 0;
    let failed: Batch['failed'];
    setBatch({ ...batch, rules: ready, left: batch.rules.length - ready.length, running: true });
    onRunning(true);
    for (const rule of ready) {
      if (stop.current || offline.current) break;
      try {
        await recordDecision({ kind: 'rule.decision', auditId, obligationId: rule.obligationId, action: 'approve' });
        recorded++;
        setBatch(current => current && { ...current, recorded });
      } catch (error) {
        failed = { rule, error };
        break;
      }
    }
    onRunning(false);
    setBatch(current => current && { ...current, running: false, recorded, failed, stopping: current.stopping || (!failed && recorded < ready.length) });
    refresh();
  };
  const total = batch?.rules.length ?? 0;
  const roundChanged = !!batch && batch.auditId !== auditId;
  const finished = !!batch && !batch.running && (batch.recorded === total || !!batch.failed || batch.stopping);
  const notRecorded = batch ? batch.rules.slice(batch.recorded + (batch.failed ? 1 : 0)) : [];
  return <>
    {candidates.length >= 2 && <div className="section-actions audit-batch">
      <button className="button secondary" disabled={locked} onClick={open}>{`Approve All Passed (${candidates.length})`}</button>
    </div>}
    {batch && <Dialog title="Approve All Passed" locked={batch.running} close={() => setBatch(undefined)}>
      <p className="dialog-copy">{`Round ${batch.round} of ${campaignCap}. Each rule below is recorded as approved, one at a time. Recording stops at the first failure.`}</p>
      {roundChanged && <p className="notice">The round changed after this list opened. Nothing was recorded. Close this and open Approve All Passed again.</p>}
      {batch.left > 0 && <p className="notice">{`${count(batch.left, 'rule')} changed since this list opened and ${batch.left === 1 ? 'was' : 'were'} left out.`}</p>}
      <ul className="audit-list">{batch.rules.map(rule => <li key={rule.obligationId}>{rule.statement}</li>)}</ul>
      <p role="status">{`${batch.recorded} of ${total} recorded`}</p>
      {batch.stopping && !batch.running && !batch.failed && batch.recorded < total && <p className="notice">Stopped. The rules after the one in progress were not recorded.</p>}
      {batch.failed && <>
        <ErrorNotice error={batch.failed.error}/>
        <p>Recorded:</p>
        <ul className="audit-list">{batch.rules.slice(0, batch.recorded).map(rule => <li key={rule.obligationId}>{rule.statement}</li>)}</ul>
        <p>Not Confirmed:</p>
        <ul className="audit-list"><li>{batch.failed.rule.statement}</li></ul>
        <p className="audit-note">If this rule shows Decision Unconfirmed, use Check Decision on its row before approving it again.</p>
      </>}
      {!batch.running && (batch.failed || batch.stopping) && notRecorded.length > 0 && <>
        <p>Not Recorded:</p>
        <ul className="audit-list">{notRecorded.map(rule => <li key={rule.obligationId}>{rule.statement}</li>)}</ul>
      </>}
      <div className="dialog-actions">
        {batch.running
          ? <button className="button secondary" disabled={batch.stopping} onClick={() => { stop.current = true; setBatch(current => current && { ...current, stopping: true }); }}>Stop</button>
          : <button className="button secondary" onClick={() => setBatch(undefined)}>{finished ? 'Close' : 'Cancel'}</button>}
        {!batch.running && !finished && !roundChanged && total > 0 && <button className="button primary" disabled={locked} onClick={() => void accept()}>{`Approve ${total} ${total === 1 ? 'Rule' : 'Rules'}`}</button>}
      </div>
    </Dialog>}
  </>;
}
