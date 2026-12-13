import { afterEach, describe, expect, it } from 'vitest';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DukeService } from '../../packages/server/src/service.js';
import type { CoreBridge } from '../../packages/server/src/bridge.js';
import { detail, auditId } from '../fixtures/audit.js';
import { project } from '../fixtures/ui.js';

// Any accidental run, chat or model call fails the test.
class ReadOnlyCore extends EventEmitter {
  audit = detail({ status: 'drafting_cas', needsRecheck: true });
  calls: string[] = [];
  async call(method: string, params: Record<string, unknown> = {}) {
    this.calls.push(method);
    if (method === 'audit.get') return { ...this.audit, id: params.auditId };
    if (method === 'cas.get' || method === 'report.view') return {};
    if (method === 'audit.delete') return null;
    throw new Error(`Unexpected core operation: ${method}`);
  }
  async close() {}
}
const dirs: string[] = [];
const services: DukeService[] = [];
function setup() {
  const dir = mkdtempSync(join(tmpdir(), 'duke-review-test-'));
  dirs.push(dir);
  const core = new ReadOnlyCore();
  const open = () => {
    const service = new DukeService({ dataDir: dir, coreBin: '/not-used', bridge: core as unknown as CoreBridge });
    services.push(service);
    return service;
  };
  const service = open();
  service.put('project', project.id, project);
  return { service, core, open };
}
afterEach(async () => {
  while (services.length) await services.pop()!.close();
  while (dirs.length) rmSync(dirs.pop()!, { recursive: true, force: true });
});
const d1 = '1'.repeat(64),
  d2 = '2'.repeat(64);

describe('review progress', () => {
  it('uses the verified head for current markers and checks membership for historical ones', async () => {
    const { service, core } = setup();
    core.audit.head.cas = d1;
    core.audit.head.report = d2;
    core.audit.report = { digest: d2, state: 'draft' };
    await service.reviewProgress(auditId, 'cas', d1);
    await service.updateReviewProgress(auditId, 'report', d2, { selected: 'o1@1' });
    expect(core.calls).toEqual(['audit.get', 'audit.get']);
    await service.reviewProgress(auditId, 'cas', d2);
    await service.reviewProgress(auditId, 'report', d1);
    expect(core.calls.slice(2)).toEqual(['audit.get', 'cas.get', 'audit.get', 'report.view']);
  });
  it('persists IDs across restart and isolates audit, artifact kind and exact digest', async () => {
    const { service, open, core } = setup();
    expect(await service.reviewProgress(auditId, 'cas', d1)).toEqual({ reviewed: [], selected: null });
    expect(await service.updateReviewProgress(auditId, 'cas', d1, { item: 'c1', reviewed: true, selected: 'c1' })).toEqual({
      reviewed: ['c1'],
      selected: 'c1',
    });
    await service.updateReviewProgress(auditId, 'cas', d1, { item: 'c2', reviewed: true });
    await service.updateReviewProgress(auditId, 'cas', d1, { item: 'c1', reviewed: false });
    for (const [id, kind, digest] of [
      [auditId, 'cas', d2],
      [auditId, 'report', d1],
      ['audit-other', 'cas', d1],
    ] as const) {
      expect(await service.reviewProgress(id, kind, digest)).toEqual({ reviewed: [], selected: null });
    }
    await service.close();
    services.pop();
    const reopened = open();
    expect(await reopened.reviewProgress(auditId, 'cas', d1)).toEqual({ reviewed: ['c2'], selected: 'c1' });
    expect(core.calls.every((method) => ['audit.get', 'cas.get', 'report.view'].includes(method))).toBe(true);
  });
  it('removes all progress for the deleted audit without deleting another audit’s markers', async () => {
    const { service } = setup();
    await service.updateReviewProgress(auditId, 'cas', d1, { item: 'c1', reviewed: true });
    await service.updateReviewProgress(auditId, 'report', d2, { selected: 'o1' });
    await service.updateReviewProgress('audit-other', 'cas', d1, { item: 'c2', reviewed: true });
    await service.deleteAudit(auditId);
    expect(await service.reviewProgress(auditId, 'cas', d1)).toEqual({ reviewed: [], selected: null });
    expect(await service.reviewProgress(auditId, 'report', d2)).toEqual({ reviewed: [], selected: null });
    expect(await service.reviewProgress('audit-other', 'cas', d1)).toEqual({ reviewed: ['c2'], selected: null });
  });
  it('refuses an audit from an unregistered project before reading or storing progress', async () => {
    const { service, core } = setup();
    core.audit.repo = '/unregistered';
    await expect(service.updateReviewProgress(auditId, 'cas', d1, { item: 'c1', reviewed: true })).rejects.toMatchObject({
      status: 404,
    });
    expect(core.calls).toEqual(['audit.get']);
    expect(service.all('review-progress')).toEqual([]);
  });
});
describe('idle edit presentation', () => {
  it('keeps an edit awaiting recheck distinct from an interrupted run', async () => {
    const { service, core } = setup();
    expect(await service.audit(auditId)).toMatchObject({ status: 'drafting_cas', needsRecheck: true, holdAction: 'none' });
    core.audit.needsRecheck = false;
    expect(await service.audit(auditId)).toMatchObject({
      status: 'interrupted',
      holdAction: 'resume',
      meter: { resumeFrom: 'drafting_cas' },
    });
  });
});
