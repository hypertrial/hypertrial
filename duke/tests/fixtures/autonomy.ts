import type { Page } from '@playwright/test';
import { approvedScope, ex, mockAudit, type AuditMock } from './audit';
import { needsEmpty } from './ui';

// Browser contract doubles for the M9 autonomy routes, built from the wire examples in tests/fixtures/duke-bridge-v2.json.
// As in cohort.ts, the mock only reshapes them into the HTTP responses Duke returns. It holds what Mentat would hold: the
// project's runs (newest first), one session with its ledger, and the run logs. A test moves them with setRun, setSession or
// Object.assign, then calls notify, as Mentat's watcher tells the browser through the event stream.
type Json = Record<string, any>;
type Failure = { status: number; error: string };
export type Resource = 'claims' | 'requirements' | 'findings' | 'evidence' | 'jobs' | 'inventory';
export type Stage = 'start' | 'queued' | 'running' | 'stopping' | 'paused' | 'blocked' | 'completed' | 'invalidated' | 'failed' | 'interrupted';

export const projectId = 'p1';
// One run moves through the stages, so every preset names the same run and session.
export const runId: string = ex.autonomyRunning.runId;
export const sessionId: string = ex.autonomyStatus.sessionId;
export const launchPath = `/projects/${projectId}/autonomy/runs`;
export const pullRequest = 'https://github.com/example/application/pull/12';
export const startAgain = 'The repository changed after the run was queued; start again';
export const resumeError = 'Restart the Runner in Setup, then resume';

const head: string = ex.autonomyStatus.head;
const runWith = (example: Json, fields: Json = {}): Json => ({ ...example, runId, ...fields });
const sessionAt = (status: string, fields: Json = {}): Json => ({ ...ex.autonomyStatus, status, blockedBy: [], publications: [], merges: [], ...fields });
const completedRun = runWith(ex.autonomyCompletedBlocked, { sessionStatus: 'completed', exitCode: 0, exit: { code: 0, status: 'completed', stop: null, sessionStatus: 'completed' } });

// The runs and session of each stage, as Mentat holds them when the browser reads them.
const presets: Record<Stage, { runs: Json[]; session: Json | null }> = {
  start: { runs: [], session: null },
  queued: { runs: [runWith(ex.autonomyQueued)], session: null },
  running: { runs: [runWith(ex.autonomyRunning)], session: sessionAt('running') },
  stopping: { runs: [runWith(ex.autonomyRunning, { status: 'cancel_requested' })], session: sessionAt('running') },
  paused: { runs: [runWith(ex.autonomyCanceledPaused)], session: sessionAt('paused') },
  blocked: { runs: [runWith(ex.autonomyCompletedBlocked)], session: sessionAt('blocked', { blockedBy: ['failed_jobs', 'gap_findings'] }) },
  completed: {
    runs: [completedRun],
    session: sessionAt('completed', { publications: [{ head, status: 'succeeded', url: pullRequest }, { head, status: 'unknown' }], merges: [{ head, status: 'succeeded' }, { head, status: 'failed' }] }),
  },
  invalidated: { runs: [runWith(ex.autonomyCompletedBlocked)], session: sessionAt('invalidated') },
  failed: { runs: [runWith(ex.autonomyRunning, { status: 'failed', phase: null, jobs: [], usage: null, error: startAgain })], session: sessionAt('paused') },
  interrupted: { runs: [runWith(ex.autonomyRunning, { status: 'interrupted', phase: null, jobs: [], usage: null })], session: sessionAt('running') },
};

// A clone of a stage's runs and session, for Object.assign or the mock's patch.
export const stage = (name: Stage): { runs: Json[]; session: Json | null } => structuredClone(presets[name]);

// A session paused at its time limit: the run completed with exit code 3, and the stop note names the limit.
export const pausedAtTimeLimit = (): { runs: Json[]; session: Json } => ({
  runs: [runWith(ex.autonomyCompletedBlocked, { status: 'completed', sessionStatus: 'paused', stop: 'time limit', exitCode: 3, exit: { code: 3, status: 'completed', stop: 'time limit', sessionStatus: 'paused' } })],
  session: sessionAt('paused'),
});

// A queued run whose cancel is requested before its runner started, and a queued run canceled after its session was paused.
export const cancelingQueued = (): { runs: Json[]; session: null } => ({ runs: [runWith(ex.autonomyQueued, { status: 'cancel_requested' })], session: null });
export const canceledQueuedAfterPause = (): { runs: Json[]; session: Json } => ({ runs: [runWith(ex.autonomyQueued, { status: 'canceled' })], session: sessionAt('paused') });

// Numbered records, for the tabs whose contents the example does not give.
export const numbered = (label: string, total: number): Json[] => Array.from({ length: total }, (_, index) => ({ id: String(index + 1).padStart(32, '0'), statement: `${label} ${index + 1}`, status: 'current' }));
const defaultRecords = (): Record<Resource, Json[]> => ({
  claims: numbered('Claim', ex.autonomyStatus.counts.claims),
  requirements: numbered('Requirement', ex.autonomyStatus.counts.requirements),
  findings: ex.autonomyRecordsPage.items,
  evidence: numbered('Evidence', ex.autonomyStatus.counts.evidence),
  jobs: numbered('Job', ex.autonomyStatus.counts.jobs),
  inventory: Array.from({ length: ex.autonomyStatus.counts.inventory }, (_, index) => ({ path: `src/module-${index + 1}.py`, status: 'unmapped', reason: 'Initial inventory; mapping has not been assessed.' })),
});

const activeStatus = (status: string) => ['queued', 'running', 'cancel_requested'].includes(status);
const summaryOmits = ['phase', 'jobs', 'usage', 'queuePosition', 'logTail', 'exit'];

export interface AutonomyMock {
  audit: AuditMock;
  initialized: boolean;
  configCommitted: boolean;
  // The project's runs, newest first, as Mentat's receipts list them.
  runs: Json[];
  // The session the ledger holds, as autonomy.status returns it. Null when the repository has none.
  session: Json | null;
  records: Record<Resource, Json[]>;
  logs: Record<string, string>;
  // Reads of a run's snapshot, so a test can see the browser refetch it.
  runReads: number;
  // Every mutation this mock served, in order.
  bodies: { method: string; path: string; body?: Json }[];
  // Failures for the next calls to each route, in order, before one succeeds.
  initFailures: Failure[];
  launchFailures: Failure[];
  feedbackFailures: Failure[];
}

function listOf(mock: AutonomyMock): Json {
  const runs = mock.runs.map(run => Object.fromEntries(Object.entries(run).filter(([key]) => !summaryOmits.includes(key))));
  const sessions = mock.session ? [{ ...ex.autonomyList.sessions[0], sessionId: mock.session.sessionId, status: mock.session.status }] : [];
  return { initialized: mock.initialized, configCommitted: mock.configCommitted, policy: mock.initialized ? ex.autonomyList.policy : null, policyError: null, runs, sessions };
}

function statusOf(mock: AutonomyMock): Json {
  const counts = Object.fromEntries(Object.entries(mock.records).map(([resource, items]) => [resource, items.length]));
  return { ...mock.session, counts: { ...counts, decisions: ex.autonomyStatus.counts.decisions } };
}

// A records page as Duke returns it: 25 items, `next` is the following offset or null, and `revision` is the ledger's.
function pageOf(mock: AutonomyMock, resource: Resource, offset: number): Json {
  const items = mock.records[resource] ?? [];
  return { resource, offset, total: items.length, next: offset + 25 < items.length ? offset + 25 : null, revision: mock.session!.revision, items: items.slice(offset, offset + 25) };
}

// Mentat's run moves to a snapshot: replaced in place, or added as the newest run.
export function setRun(mock: AutonomyMock, run: Json) {
  mock.runs = mock.runs.some(item => item.runId === run.runId) ? mock.runs.map(item => item.runId === run.runId ? run : item) : [run, ...mock.runs];
}

export function setSession(mock: AutonomyMock, fields: Json) {
  mock.session = { ...mock.session!, ...fields };
}

// Tells the browser about a run, as the watcher's autonomy.updated does. The stream must be connected first.
export async function notify(mock: AutonomyMock, id = runId) {
  const run = mock.runs.find(item => item.runId === id)!;
  await mock.audit.emit(['autonomy', { runId: id, projectId, sessionId: run.sessionId, status: run.status, progressBytes: 2048, logBytes: (mock.logs[id] ?? '').length }]);
}

// Live mock: the scope, system, events and the rest of the project come from mockAudit. These routes serve the autonomy API and
// fall through to mockAudit for everything else. The audit options (theme, apiKey) pass through.
export async function mockAutonomy(page: Page, patch: Partial<Omit<AutonomyMock, 'audit'>> = {}, audit: Partial<AuditMock> = {}): Promise<AutonomyMock> {
  const mock: AutonomyMock = {
    audit: await mockAudit(page, { scope: approvedScope(), ...audit }),
    initialized: true, configCommitted: true, runs: [], session: null, records: defaultRecords(), logs: {}, runReads: 0, bodies: [],
    initFailures: [], launchFailures: [], feedbackFailures: [],
    ...patch,
  };
  const project = `/projects/${projectId}/autonomy`;
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const method = request.method();
    const url = new URL(request.url());
    const path = url.pathname.replace('/api/v1', '');
    const body = request.postData() ? request.postDataJSON() : undefined;
    if (path === '/needs') return route.fulfill({ json: needsEmpty });
    const reply = (status: number, json: Json) => route.fulfill({ status, json });

    if (path === project && method === 'GET') return reply(200, listOf(mock));

    if (path === `${project}/init` && method === 'POST') {
      mock.bodies.push({ method, path, body });
      const refused = mock.initFailures.shift();
      if (refused) return reply(refused.status, { error: refused.error });
      // Mentat pins the repository and writes its configuration file, which the user commits outside Duke.
      mock.initialized = true;
      mock.configCommitted = false;
      return reply(200, { ...ex.autonomyInitialized, configCommitted: false });
    }

    if (path === `${project}/runs` && method === 'POST') {
      mock.bodies.push({ method, path, body });
      const refused = mock.launchFailures.shift();
      if (refused) return reply(refused.status, { error: refused.error });
      const started = {
        ...ex.autonomyQueued, runId: body.runId, mode: body.sessionId ? 'resume' : 'run', sessionId: body.sessionId ?? null, seconds: body.seconds,
        backend: body.backend, costCap: body.backend === 'responses' ? body.costCap : null, queuePosition: 1,
      };
      mock.runs = [started, ...mock.runs];
      return reply(202, started);
    }

    const run = /^\/autonomy\/runs\/([0-9a-f]{32})(\/log|\/cancel)?$/.exec(path);
    if (run) {
      const [, id, action] = run;
      const current = mock.runs.find(item => item.runId === id);
      if (!current) return reply(404, { error: 'Run not found' });
      if (action === '/log' && method === 'GET') {
        const text = mock.logs[id] ?? '';
        const after = url.searchParams.get('after');
        return reply(200, { text: after === null ? text : text.slice(Number(after)), next: text.length, size: text.length, done: !activeStatus(current.status) });
      }
      if (action === '/cancel' && method === 'POST') {
        mock.bodies.push({ method, path, body });
        const canceled = { ...current, status: 'cancel_requested' };
        mock.runs = mock.runs.map(item => item === current ? canceled : item);
        return reply(200, canceled);
      }
      if (!action && method === 'GET') {
        mock.runReads++;
        return reply(200, current);
      }
    }

    const session = new RegExp(`^/projects/${projectId}/autonomy/sessions/([0-9a-f]{32})(/records|/feedback)?$`).exec(path);
    if (session) {
      const [, id, action] = session;
      if (!mock.session || mock.session.sessionId !== id) return reply(404, { error: 'Session not found' });
      if (!action && method === 'GET') return reply(200, statusOf(mock));
      if (action === '/records' && method === 'GET') {
        // A page after the first is pinned to the revision it was read at; a changed ledger refuses it.
        const revision = url.searchParams.get('revision');
        if (revision !== null && Number(revision) !== mock.session.revision) return reply(409, { error: 'The session changed; reload from the first page' });
        return reply(200, pageOf(mock, url.searchParams.get('resource') as Resource, Number(url.searchParams.get('offset') ?? 0)));
      }
      if (action === '/feedback' && method === 'POST') {
        mock.bodies.push({ method, path, body });
        const refused = mock.feedbackFailures.shift();
        if (refused) return reply(refused.status, { error: refused.error });
        return reply(200, ex.autonomyFeedbackRecorded);
      }
    }

    return route.fallback();
  });
  return mock;
}
