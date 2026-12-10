import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it } from 'vitest';
import { EventEmitter } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DukeService } from '../../packages/server/src/service';
import { MentatError, type MentatBridge } from '../../packages/server/src/bridge';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const { cohortId, workspaceId, folder } = examples.cohortImportRequest.params;
const campaignId = examples.evidenceExportCampaignRequest.params.campaignId;

const dirs: string[] = [], services: DukeService[] = [];
afterEach(() => { services.splice(0).forEach(s => s.close()); dirs.splice(0).forEach(d => rmSync(d, { recursive: true, force: true })); });

// A stand-in bridge that answers the M8 methods from the committed fixture, and writes a bundle where Mentat would.
class Bridge extends EventEmitter {
  calls: { method: string; params: any }[] = []; refuse?: { method: string; error: MentatError }; violating = new Set<string>(); misplaced?: string;
  async call(method: string, params: any = {}) {
    this.calls.push({ method, params });
    if (method === 'queue.list') return { entries: [] };
    if (this.refuse?.method === method) throw this.refuse.error;
    if (method === 'cohort.list') return examples.cohortList;
    if (method === 'cohort.import') return examples.cohortImported;
    if (method === 'cohort.get' || method === 'cohort.start') return examples.cohortRunning;
    if (method === 'evidence.export') {
      mkdirSync(params.out); writeFileSync(join(params.out, 'manifest.json'), '{}');
      if (params.campaignId) { this.violating.add(params.out); return { path: params.out, kind: 'campaign', id: campaignId, manifestDigest: 'd'.repeat(64), files: 1 }; }
      return { ...examples.evidenceExportCohortResult, path: this.misplaced ?? params.out };
    }
    if (method === 'evidence.verify') return this.violating.has(params.path) ? examples.evidenceVerifyViolation : examples.evidenceVerifyPass;
    throw new Error(`Unexpected bridge call ${method}`);
  }
  close() {}
}

function setup() {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-cohort-'))); dirs.push(dir);
  const bridge = new Bridge();
  const s = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge });
  services.push(s);
  bridge.calls.length = 0;
  return { s, bridge, dir };
}

describe('M8 cohort service', () => {
  it('forwards the exact cohort params to Mentat and returns the validated results', async () => {
    const { s, bridge } = setup();
    await expect(s.listCohorts(workspaceId)).resolves.toEqual(examples.cohortList);
    await expect(s.importCohort({ cohortId, workspaceId, folder })).resolves.toMatchObject({ cohortId, status: 'imported' });
    await expect(s.getCohort(cohortId)).resolves.toMatchObject({ cohortId, status: 'running' });
    await s.startCohort(cohortId, { backend: 'responses', seconds: 1800, costCap: 2 });
    await s.startCohort(cohortId, { backend: 'codex' });
    expect(bridge.calls).toEqual([
      { method: 'cohort.list', params: { workspaceId } },
      { method: 'cohort.import', params: { cohortId, workspaceId, folder } },
      { method: 'cohort.get', params: { cohortId } },
      { method: 'cohort.start', params: { cohortId, backend: 'responses', seconds: 1800, costCap: 2 } },
      { method: 'cohort.start', params: { cohortId, backend: 'codex' } },
    ]);
    expect(Object.keys(bridge.calls[4].params)).toEqual(['cohortId', 'backend']);
  });

  it('passes a Mentat conflict through as a conflict', async () => {
    const { s, bridge } = setup();
    bridge.refuse = { method: 'cohort.start', error: new MentatError('Cohort is already started with other parameters.', 'conflict') };
    await expect(s.startCohort(cohortId, { backend: 'codex' })).rejects.toMatchObject({ code: 'conflict', message: 'Cohort is already started with other parameters.' });
  });

  it('exports a cohort or a campaign into a new directory and returns its verify result', async () => {
    const { s, bridge, dir } = setup();
    const cohort = await s.exportEvidence({ cohortId });
    expect(cohort).toEqual({ exportId: expect.stringMatching(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/), path: join(dir, 'exports', cohort.exportId), verify: examples.evidenceVerifyPass });
    expect(readFileSync(join(cohort.path, 'manifest.json'), 'utf8')).toBe('{}');
    expect(bridge.calls).toEqual([
      { method: 'evidence.export', params: { cohortId, out: cohort.path } },
      { method: 'evidence.verify', params: { path: cohort.path } },
    ]);

    bridge.calls.length = 0;
    const campaign = await s.exportEvidence({ campaignId });
    expect(campaign.verify).toEqual(examples.evidenceVerifyViolation);
    expect(campaign.path).not.toBe(cohort.path);
    expect(bridge.calls).toEqual([
      { method: 'evidence.export', params: { campaignId, out: campaign.path } },
      { method: 'evidence.verify', params: { path: campaign.path } },
    ]);
  });

  it('refuses a bundle that Mentat wrote outside the export directory, before it is verified or archived', async () => {
    const { s, bridge, dir } = setup();
    bridge.misplaced = dir;
    await expect(s.exportEvidence({ cohortId })).rejects.toThrow('Mentat wrote the evidence bundle outside the export directory.');
    expect(bridge.calls.map(call => call.method)).toEqual(['evidence.export']);
  });
});
