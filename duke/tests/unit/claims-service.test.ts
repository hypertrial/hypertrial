import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it } from 'vitest';
import { EventEmitter } from 'node:events';
import { mkdtempSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DukeService, ServiceError } from '../../packages/server/src/service';
import { MentatError, type MentatBridge } from '../../packages/server/src/bridge';

const dirs: string[] = [], services: DukeService[] = [];
afterEach(() => { services.splice(0).forEach(s => s.close()); dirs.splice(0).forEach(d => rmSync(d, { recursive: true, force: true })); });
const base = 'a'.repeat(40), operationId = '2d6b1c3e-4f5a-4b7c-8d9e-0f1a2b3c4d5e', page = 'https://www.notion.so/Claims-Spec-4f2d9b1e7c3a4e5f8a6b9c0d1e2f3a4b';
const token = 'ntn_a1B2c3D4e5F6g7H8i9J0';
const pass = { local: 'pass', notion: 'pass', pageId: '4f2d9b1e-7c3a-4e5f-8a6b-9c0d1e2f3a4b', detail: 'Notion Claims Spec is in sync' };
const render = { base, digest: 'c'.repeat(64), claims: 2, inSync: true, markdown: '# Claims\n' };

// A stand-in bridge. Claims starts answer with the operation they name; answers and receipts are set by each test.
class Bridge extends EventEmitter {
  calls: { method: string; params: any }[] = []; answers = new Map<string, unknown>(); receipts = new Map<string, unknown>(); errors = new Map<string, Error>();
  async call(method: string, params: any = {}) {
    this.calls.push({ method, params });
    const queued = this.errors.get(method); if (queued) { this.errors.delete(method); throw queued; }
    if (method === 'claims.check' || method === 'claims.publish') return { operationId: params.operationId };
    if (method === 'operation.get') { const receipt = this.receipts.get(params.operationId); if (!receipt) throw new MentatError('Operation not found.', 'not_found'); return receipt; }
    if (this.answers.has(method)) return this.answers.get(method);
    throw new Error(`Unexpected bridge call ${method}`);
  }
  close() {}
}

function setup() {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-claims-'))); dirs.push(dir);
  const bridge = new Bridge();
  const s = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge });
  services.push(s);
  s.put('project', 'p', { id: 'p', name: 'application', path: dir, branch: 'main', baseRevision: base, createdAt: '2026-12-08T09:00:00+00:00', contract: { status: 'approved', digest: 'b'.repeat(64), claims: [] } });
  return { s, bridge, project: s.get<{ path: string }>('project', 'p')! };
}

describe('M12 claims service', () => {
  it('renders the claims on the project base and reports the saved page', async () => {
    const { s, bridge, project } = setup();
    bridge.answers.set('claims.render', render);
    expect(await s.claimsRender('p')).toEqual({ ...render, page: null });
    expect(bridge.calls.at(-1)).toEqual({ method: 'claims.render', params: { repo: project.path, base } });
    await s.startClaims('claims.check', 'p', page);
    expect(await s.claimsRender('p')).toMatchObject({ page });
  });

  it('saves the page only after Mentat accepts a check or publish, with a server-made operation ID', async () => {
    const { s, bridge, project } = setup();
    const started = await s.startClaims('claims.check', 'p', page);
    expect(started.operationId).toMatch(/^[0-9a-f-]{36}$/);
    expect(bridge.calls.find(call => call.method === 'claims.check')?.params).toEqual({ operationId: started.operationId, repo: project.path, base, notion: page });
    expect(s.get<{ claimsPage?: string }>('project', 'p')?.claimsPage).toBe(page);
    bridge.errors.set('claims.publish', new MentatError('Set the Notion token in Setup.', 'invalid_request'));
    await expect(s.startClaims('claims.publish', 'p', 'https://www.notion.so/other')).rejects.toThrow('Set the Notion token in Setup.');
    expect(s.get<{ claimsPage?: string }>('project', 'p')?.claimsPage).toBe(page);
  });

  it('answers a completed claims receipt with its parsed result and marks an inconsistent one incomplete', async () => {
    const { s, bridge } = setup();
    bridge.receipts.set(operationId, { operationId, kind: 'claims.publish', status: 'completed', result: pass });
    expect(await s.operation(operationId)).toMatchObject({ status: 'completed', kind: 'claims.publish', result: pass });
    bridge.receipts.set(operationId, { operationId, kind: 'claims.publish', status: 'completed', result: { ...pass, notion: null } });
    expect(await s.operation(operationId)).toMatchObject({ status: 'incomplete' });
  });

  it('answers only runner, image, workspace, scope and claims operations', async () => {
    const { s, bridge } = setup();
    bridge.receipts.set(operationId, { operationId, kind: 'audit.start', status: 'running' });
    await expect(s.operation(operationId)).rejects.toThrow(ServiceError);
  });

  it('sets and clears the Notion token, answering only {set, last4}', async () => {
    const { s, bridge } = setup();
    bridge.answers.set('settings.setNotionToken', { set: true, last4: 'i9J0' });
    bridge.answers.set('settings.clearNotionToken', { set: false, last4: null });
    expect(await s.setNotionToken(token)).toEqual({ set: true, last4: 'i9J0' });
    expect(bridge.calls.at(-1)).toEqual({ method: 'settings.setNotionToken', params: { token } });
    expect(await s.clearNotionToken()).toEqual({ set: false, last4: null });
    expect(JSON.stringify(s.db.prepare('SELECT value FROM records').all())).not.toContain(token);
  });

  it('refuses a Mentat token answer that carries more than {set, last4}', async () => {
    const { s, bridge } = setup();
    bridge.answers.set('settings.setNotionToken', { set: true, last4: 'i9J0', token });
    await expect(s.setNotionToken(token)).rejects.toThrow();
  });
});
