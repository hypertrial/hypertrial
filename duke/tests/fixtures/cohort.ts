import type { Page } from '@playwright/test';
import { approvedScope, ex, mockAudit, workspaceId, type AuditMock } from './audit';
import { needsEmpty } from './ui';

// Browser contract doubles for the M8 cohort routes, built from the wire examples in tests/fixtures/duke-bridge-v2.json.
// As in audit.ts, the mock only reshapes them into the HTTP responses Duke returns. Cases are named by hexadecimal slots
// only: no evaluator case ID appears in the fixture, so a page that showed one could not have come from this mock.
type Json = Record<string, any>;

export const cohortId: string = ex.cohortImported.cohortId;
export const olderCohortId: string = ex.cohortList.cohorts[1].cohortId;
export const olderCohort: Json = { ...ex.cohortStopped, cohortId: olderCohortId, createdAt: ex.cohortList.cohorts[1].createdAt };
export const folder: string = ex.cohortImportRequest.params.folder;
export const obligations: string[] = ex.cohortFinished.obligations;
// The case names in cohort order, after the control.
export const hexSlots: string[] = ex.cohortRunning.cases.map((item: Json) => item.slot).filter((slot: string) => slot !== 'control');
export const caseAudit = (slot: string): string => ex.cohortRunning.cases.find((item: Json) => item.slot === slot).auditId;
// The export ID is the download's name. It is a fixed hexadecimal value, as Duke's export IDs are.
export const exportId = '0f9c2b7e4d1a4c6b8e3f5a2d7c9b1e40';
export const downloadUrl = `/api/v1/downloads/${exportId}`;

export type Stage = 'queued' | 'controlRunning' | 'running' | 'finished' | 'stopped' | 'controlIncomplete';

// Each stage is the cohort's status and cases, as Duke reports them while Mentat's runs move on.
const [control, first, second, third]: Json[] = ex.cohortRunning.cases;
const caseOf = (item: Json, fields: Json): Json => ({ slot: item.slot, revision: item.revision, auditId: item.auditId, rules: [], ...fields });
const stages: Record<Stage, { status: string; cases: Json[]; stop?: Json }> = {
  queued: { status: 'running', cases: [caseOf(control, { status: 'queued', queuePosition: 1 }), caseOf(first, { status: 'queued', queuePosition: 2 }), caseOf(second, { status: 'queued', queuePosition: 3 }), caseOf(third, { status: 'queued', queuePosition: 4 })] },
  controlRunning: { status: 'running', cases: [caseOf(control, { status: 'running', phase: 'preflight' }), caseOf(first, { status: 'queued', queuePosition: 1 }), caseOf(second, { status: 'queued', queuePosition: 2 }), caseOf(third, { status: 'queued', queuePosition: 3 })] },
  running: { status: 'running', cases: ex.cohortRunning.cases },
  finished: { status: 'finished', cases: ex.cohortFinished.cases },
  stopped: { status: 'stopped', cases: ex.cohortStopped.cases, stop: ex.cohortStopped.stop },
  controlIncomplete: { status: 'stopped', cases: [caseOf(control, { status: 'failed', exitCode: 1 }), caseOf(first, { status: 'skipped', exitCode: 130 }), caseOf(second, { status: 'skipped', exitCode: 130 }), caseOf(third, { status: 'skipped', exitCode: 130 })], stop: { reason: 'control_incomplete', detail: 'The control run did not complete.' } },
};

// The record for a stage, on top of a base record that carries the cohort's identity and start.
export const stageRecord = (stage: Stage, base: Json): Json => ({ ...base, status: stages[stage].status, cases: stages[stage].cases, stop: stages[stage].stop ?? null });

export interface CohortMock {
  audit: AuditMock;
  // Cohort results by ID, as cohort.get returns them. The list is served from these, newest first.
  cohorts: Record<string, Json>;
  // Failures for the next POST /cohorts calls, in order, before one succeeds. Each names its status and error, as Duke does.
  importFailures: { status: number; error: string }[];
  // While set, GET /cohorts/:id fails.
  failReads: boolean;
  // The verify result that an export returns with its bundle.
  verify: Json;
  // Run logs by audit ID. A case without an entry has an empty log.
  logs: Record<string, string>;
  // Every mutation this mock served, in order.
  bodies: { method: string; path: string; body?: Json }[];
}

// Moves a cohort to a stage, as Mentat's runs do. The browser sees the change on its next refetch.
export function advance(mock: CohortMock, stage: Stage, id = cohortId) {
  mock.cohorts[id] = stageRecord(stage, mock.cohorts[id]);
}

// Live mock: the scope, workspace, system and audit routes come from mockAudit. These routes serve the cohort API and its
// case logs and cancels, and they fall through to mockAudit for everything else.
export async function mockCohort(page: Page, patch: Partial<Omit<CohortMock, 'audit'>> = {}, audit: Partial<AuditMock> = {}): Promise<CohortMock> {
  const mock: CohortMock = {
    audit: await mockAudit(page, { scope: approvedScope(), ...audit }),
    cohorts: {}, importFailures: [], failReads: false, verify: ex.evidenceVerifyPass, logs: {}, bodies: [],
    ...patch,
  };
  const caseFor = (auditId: string) => Object.values(mock.cohorts).flatMap(item => item.cases).find((item: Json) => item.auditId === auditId);
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const method = request.method();
    const path = new URL(request.url()).pathname.replace('/api/v1', '');
    const body = request.postData() ? request.postDataJSON() : undefined;
    if (path === '/needs') return route.fulfill({ json: needsEmpty });
    const reply = (status: number, json: Json) => route.fulfill({ status, json });

    if (method === 'GET' && path === `/workspaces/${workspaceId}/cohorts`) {
      const cohorts = Object.values(mock.cohorts)
        .sort((a, b) => b.createdAt.localeCompare(a.createdAt))
        .map(item => ({ cohortId: item.cohortId, createdAt: item.createdAt, status: item.status, cases: item.cases.length }));
      return reply(200, { cohorts });
    }
    if (method === 'POST' && path === '/cohorts') {
      mock.bodies.push({ method, path, body });
      const failure = mock.importFailures.shift();
      if (failure) return reply(failure.status, { error: failure.error });
      // The browser names the cohort, so a retry with the same ID replays the cohort it made.
      mock.cohorts[body.cohortId] ??= { ...ex.cohortImported, cohortId: body.cohortId, workspaceId: body.workspaceId, folder: body.folder };
      return reply(201, mock.cohorts[body.cohortId]);
    }
    const cohort = /^\/cohorts\/([^/]+)(\/start)?$/.exec(path);
    if (cohort) {
      const [, id, start] = cohort;
      const current = mock.cohorts[id];
      if (!current) return reply(404, { error: 'Unknown cohort' });
      if (method === 'POST' && start) {
        mock.bodies.push({ method, path, body });
        mock.cohorts[id] = { ...current, start: { backend: body.backend, seconds: body.seconds, costCap: body.backend === 'responses' ? body.costCap : null } };
        advance(mock, 'queued', id);
        return reply(202, mock.cohorts[id]);
      }
      if (method === 'GET' && !start) {
        if (mock.failReads) return reply(500, { error: 'Duke could not read the cohort.' });
        return reply(200, current);
      }
    }
    const caseAction = /^\/audits\/([^/]+)\/(cancel|log)$/.exec(path);
    if (caseAction && caseFor(caseAction[1])) {
      const [, id, action] = caseAction;
      if (method === 'POST' && action === 'cancel') {
        mock.bodies.push({ method, path, body });
        // Duke marks the case in its cohort, which shows it as Canceling on the next read.
        for (const key of Object.keys(mock.cohorts)) {
          mock.cohorts[key] = { ...mock.cohorts[key], cases: mock.cohorts[key].cases.map((item: Json) => item.auditId === id ? { ...item, status: 'cancel_requested' } : item) };
        }
        return reply(202, { auditId: id, status: 'cancel_requested' });
      }
      if (method === 'GET' && action === 'log') {
        const text = mock.logs[id] ?? '';
        const after = new URL(request.url()).searchParams.get('after');
        const done = !['queued', 'running', 'cancel_requested'].includes(caseFor(id)!.status);
        return reply(200, { text: after === null ? text : text.slice(Number(after)), next: text.length, size: text.length, done });
      }
    }
    if (method === 'POST' && path === '/exports') {
      mock.bodies.push({ method, path, body });
      return reply(201, { downloadUrl, verify: mock.verify });
    }
    return route.fallback();
  });
  return mock;
}
