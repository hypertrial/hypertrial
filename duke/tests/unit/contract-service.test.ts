import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it } from 'vitest';
import { EventEmitter } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DukeService } from '../../packages/server/src/service';
import type { MentatBridge } from '../../packages/server/src/bridge';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const RUN_ID = examples.evidenceExportRunResult.id;
const BASE = 'a'.repeat(40), NEXT = 'b'.repeat(40), DIGEST = 'e'.repeat(64);

const dirs: string[] = [], services: DukeService[] = [];
afterEach(() => { services.splice(0).forEach(s => s.close()); dirs.splice(0).forEach(d => rmSync(d, { recursive: true, force: true })); });

// A stand-in bridge that answers the M10 methods from the committed fixture, and writes a run bundle where Mentat would.
class Bridge extends EventEmitter {
  calls: { method: string; params: any }[] = []; specCheck: unknown = examples.specCheckChanged; onCall?: (method: string) => void;
  async call(method: string, params: any = {}) {
    if (method === 'queue.list') return { entries: [] };
    this.calls.push({ method, params });
    this.onCall?.(method);
    if (method === 'spec.check') return this.specCheck;
    if (method === 'spec.importOpenspec') return examples.openspecDraft;
    if (method === 'evidence.export') { mkdirSync(params.out); writeFileSync(join(params.out, 'manifest.json'), '{}'); return { ...examples.evidenceExportRunResult, path: params.out }; }
    if (method === 'evidence.verify') return examples.evidenceVerifyRunPass;
    throw new Error(`Unexpected bridge call ${method}`);
  }
  close() {}
}

function setup() {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-contract-'))); dirs.push(dir);
  const bridge = new Bridge();
  const s = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge });
  services.push(s);
  s.put('project', 'project', { id: 'project', name: 'exchange', path: '/project', branch: 'main', baseRevision: BASE, createdAt: '2026-12-08T09:00:00+00:00', contract: { status: 'approved', digest: DIGEST, claims: [] } });
  return { s, bridge, dir };
}

describe('M10 contract service', () => {
  it('forwards the project scope to spec.check against the approved base, and returns the change', async () => {
    const { s, bridge } = setup();
    await expect(s.contractChanges('project')).resolves.toEqual({ base: examples.specCheckChanged.base, contractDigest: examples.specCheckChanged.contract_digest, delta: examples.specCheckChanged.delta });
    expect(bridge.calls).toEqual([{ method: 'spec.check', params: { repo: '/project', base: BASE, against: 'approved' } }]);
  });

  it('returns a null delta when there is no earlier approval', async () => {
    const { s, bridge } = setup();
    bridge.specCheck = examples.specCheckFirst;
    await expect(s.contractChanges('project')).resolves.toMatchObject({ delta: null });
  });

  it('refuses a change result when the base moves during the call', async () => {
    const { s, bridge } = setup();
    bridge.onCall = method => { if (method === 'spec.check') s.put('project', 'project', { ...s.get<any>('project', 'project'), baseRevision: NEXT }); };
    await expect(s.contractChanges('project')).rejects.toMatchObject({ status: 409 });
  });

  it('refuses a change result when the contract digest moves during the call', async () => {
    const { s, bridge } = setup();
    bridge.onCall = method => { if (method === 'spec.check') s.put('project', 'project', { ...s.get<any>('project', 'project'), contract: { status: 'approved', digest: 'f'.repeat(64), claims: [] } }); };
    await expect(s.contractChanges('project')).rejects.toMatchObject({ status: 409 });
  });

  it('forwards the base to spec.importOpenspec and returns the draft', async () => {
    const { s, bridge } = setup();
    await expect(s.openspecDraft('project')).resolves.toEqual(examples.openspecDraft);
    expect(bridge.calls).toEqual([{ method: 'spec.importOpenspec', params: { repo: '/project', base: BASE } }]);
  });

  it('exports a task run into a new directory and returns its verify result', async () => {
    const { s, bridge, dir } = setup();
    s.put('task', 'task', { id: 'task', status: 'review', assurance: { runId: RUN_ID } });
    const exported = await s.exportTaskEvidence('task');
    expect(exported).toEqual({ exportId: expect.stringMatching(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/), path: join(dir, 'exports', exported.exportId), verify: examples.evidenceVerifyRunPass });
    expect(bridge.calls).toEqual([
      { method: 'evidence.export', params: { runId: RUN_ID, out: exported.path } },
      { method: 'evidence.verify', params: { path: exported.path } },
    ]);
  });

  it('refuses a task with no evidence before Mentat is called', async () => {
    const { s, bridge } = setup();
    s.put('task', 'task', { id: 'task', status: 'review', assurance: {} });
    await expect(s.exportTaskEvidence('task')).rejects.toMatchObject({ status: 409, message: 'No evidence exists for this task.' });
    expect(bridge.calls).toEqual([]);
  });
});
