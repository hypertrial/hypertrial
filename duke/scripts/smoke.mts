import { mkdtemp, realpath } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createApp } from '../packages/server/src/index.js';
import type { PreparedDecision, Project, Snapshot, Task, TaskDetail } from '@hypertrial/contracts';

const resumeIndex=process.argv.indexOf('--resume-data');
if (resumeIndex>=0 && !process.argv[resumeIndex+1]) throw new Error('--resume-data requires a preserved smoke directory.');
const dataDir = resumeIndex>=0 ? await realpath(process.argv[resumeIndex+1]) : await mkdtemp(join(tmpdir(), 'cockpit-live-smoke-'));
const runner = process.argv.includes('--docker') ? 'docker' : 'host';
const origin = 'http://127.0.0.1:4310';
const instance = createApp({ dataDir, origin, host: '127.0.0.1:4310', mentatBin: process.env.MENTAT_BIN || 'mentat', dockerContext:process.env.MENTAT_DOCKER_CONTEXT, launchToken: 'local-smoke-bootstrap-token' });
let cookie = '', csrf = '';
async function call<T>(path: string, method = 'GET', body?: unknown): Promise<T> {
  const result = await instance.app.request('/api/v1' + path, { method, headers: { host: '127.0.0.1:4310', origin, cookie, 'x-csrf-token': csrf, ...(body === undefined ? {} : { 'content-type': 'application/json' }) }, ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
  const setCookie = result.headers.get('set-cookie'); if (setCookie) cookie = setCookie.split(';')[0];
  const value = await result.json() as T & { error?: string };
  if (!result.ok) throw new Error(`${method} ${path}: ${value.error ?? result.status}`);
  return value;
}
try {
  csrf = (await call<{ csrfToken: string }>('/session', 'POST', { token: 'local-smoke-bootstrap-token' })).csrfToken;
  await call('/settings', 'PATCH', { runner });
  const previous = resumeIndex>=0 ? await call<Snapshot>('/state') : undefined;
  const project = previous?.projects.find(project=>project.demo) ?? await call<Project>('/demo', 'POST');
  const approval = await call<PreparedDecision>('/decisions/prepare', 'POST', { kind: 'contract.approval', projectId: project.id, ...(runner === 'host' ? { hostConsent: true, revision: project.baseRevision } : {}) });
  await call('/decisions/commit', 'POST', { requestId: approval.requestId, token: approval.token });
  async function settled(id: string): Promise<TaskDetail> {
    const deadline = Date.now() + 300000;
    while (Date.now() < deadline) { const detail = await call<TaskDetail>(`/tasks/${id}`); if (['review','accepted','failed','interrupted'].includes(detail.task.status) && detail.task.assurance.status !== 'running') return detail; await new Promise(resolve => setTimeout(resolve, 500)); }
    throw new Error('Smoke task did not settle within five minutes. Inspect preserved data at ' + dataDir);
  }
  if (!previous) {
    const baseline = await call<Task>(`/projects/${project.id}/baseline`, 'POST');
    if(runner==='host') await call(`/tasks/${baseline.id}/verify`, 'POST', { hostConsent: true, revision: baseline.candidateRevision });
    const failed = await settled(baseline.id);
    if (failed.task.assurance.status !== 'fail') throw new Error(`Expected original behavior violation, got ${JSON.stringify(failed.task.assurance)}`);
    console.log(`PASS: real ${runner} baseline verification finds the clamp violation.`);
  }
  if (process.argv.includes('--live-codex') || previous) {
    const snapshot = await call<Snapshot>('/state'); const model = snapshot.models.find(model => /terra/i.test(model.id));
    if (!previous && !model) throw new Error('A Terra model is required for this live smoke; no model was substituted.');
    const task = previous ? previous.tasks.find(task=>task.projectId===project.id && task.model!=='Mentat' && task.candidateRevision) : await call<Task>('/tasks', 'POST', { projectId: project.id, title: 'Repair clamp negative inputs', goal: 'Fix the clamp executable so negative integer inputs return 0. Preserve in-range values and the upper clamp. Modify the clamp executable only, do not change .mentat or Git metadata. Do not commit or publish; Cockpit captures the candidate.', model: model!.id, effort: model!.defaultEffort });
    if(!task) throw new Error('No preserved coding candidate exists in this smoke directory.');
    let result = await settled(task.id);
    if (!result.task.candidateRevision) throw new Error(`No candidate: ${result.task.error ?? result.messages.map(message => message.text).join('\n')}`);
    if(previous || runner==='host' || result.task.assurance.freshness!=='current') await call(`/tasks/${task.id}/verify`, 'POST', runner==='host'?{ hostConsent: true, revision: result.task.candidateRevision }:{}); result = await settled(task.id);
    if (result.task.assurance.status !== 'pass' || !result.task.assurance.eligible) throw new Error('Candidate did not satisfy Mentat: ' + JSON.stringify(result.task.assurance));
    const decision = await call<PreparedDecision>('/decisions/prepare', 'POST', { kind: 'acceptance', taskId: task.id, ...(runner === 'host' ? { hostConsent: true, revision: result.task.candidateRevision } : {}) }); await call('/decisions/commit', 'POST', { requestId: decision.requestId, token: decision.token });
    result = await settled(task.id); if (!result.task.assurance.accepted) throw new Error('Acceptance receipt not established.');
    await call(`/tasks/${task.id}/export`, 'POST');
    console.log(previous ? `PASS: preserved real Codex candidate reverified with current ${runner} authority, explicitly accepted and exported without another model request.` : 'PASS: real Terra/Codex repair, immutable candidate, Mentat verification, explicit acceptance and export.');
  }
  console.log('Smoke artifacts preserved at', dataDir);
} finally { instance.close(); }
