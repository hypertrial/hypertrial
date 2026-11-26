import { afterEach, expect, it } from 'vitest';
import { EventEmitter } from 'node:events';
import { mkdtempSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { CockpitService } from '../../packages/server/src/service';
import type { MentatBridge } from '../../packages/server/src/bridge';

const dirs: string[] = [], services: CockpitService[] = [];
afterEach(() => { services.splice(0).forEach(s => s.close()); dirs.splice(0).forEach(d => rmSync(d, {recursive:true, force:true})); });
const base = 'a'.repeat(40), revision = 'b'.repeat(40), runId = 'c'.repeat(32), digest = 'd'.repeat(64);
const scope = {repo:'/repo', base, runner:'docker', contract_digest:digest};
const evaluation = {runId, revision, manifest:'e'.repeat(64), scope, approval:{...scope, approved_at:'2026-11-26T00:00:00Z'}};
class Bridge extends EventEmitter {
  calls: string[] = []; requestId = ''; lost = false;
  async call(method: string, params: any = {}) {
    this.calls.push(method);
    if (method === 'initialize') return {instanceId:'instance', capabilities:['reviewDecision.prepare','reviewDecision.commit','reviewDecision.get']};
    if (method === 'reviewDecision.prepare') { this.requestId = params.requestId; return {token:'test-token-123456789', kind:'reviewDecision', scope, evaluation, action:params.action, reason:params.reason, requestId:params.requestId, expiresAt:'2099-01-01T00:00:00Z'}; }
    const receipt = {requestId:this.requestId, action:'defer', reason:'later', actor:'cockpit_local_operator', evaluation, committedAt:'2026-11-26T00:00:00Z'};
    if (method === 'reviewDecision.commit') { if (this.lost) throw new Error('reply lost'); return {receipt}; }
    if (method === 'reviewDecision.get') return {receipt};
    if (method === 'runs.get') return {assurance:{status:'fail',eligible:false,accepted:false,freshness:'current',runId,revision,base,contractDigest:digest,claims:[],reviewDecision:{status:'defer',receipt}},record:{kind:'project-verification',run_id:runId,revision,repo:scope.repo,base,runner:scope.runner,contract_digest:digest,approval:evaluation.approval}};
    throw new Error(method);
  }
  close() {}
}
function setup() {
 const dir=realpathSync(mkdtempSync(join(tmpdir(),'cockpit-review-'))); dirs.push(dir);
 const bridge=new Bridge();
 const create=()=>{const s=new CockpitService({dataDir:dir,mentatBin:'/missing',bridge:bridge as unknown as MentatBridge}); services.push(s);return s;};
 const s=create(); s.put('project','project',{id:'project',path:'/repo',baseRevision:base,contract:{runner:'docker',status:'approved',digest,claims:[]}});
 s.put('task','task',{id:'task',projectId:'project',status:'review',baseRevision:base,candidateRevision:revision,assurance:{status:'fail',eligible:false,accepted:false,freshness:'current',runId,revision,contractDigest:digest,claims:[],reviewDecision:{status:'pending'}}});
 return {s,bridge,create};
}
it('persists unknown commit and reconciles the same request after restart without replaying the write', async () => {
 const {s,bridge,create}=setup(); bridge.lost=true;
 const prepared=await s.prepareReviewDecision('task','defer','later');
 await expect(s.commitReviewDecision('task',prepared.token)).rejects.toThrow('reply lost');
 expect(s.get<any>('reviewDecision','task:'+bridge.requestId)).toMatchObject({outcome:'unknown',runId});
 s.close(); services.splice(services.indexOf(s),1); const restarted=create();
 await expect(restarted.prepareReviewDecision('task','defer','later')).rejects.toThrow('unknown');
 expect((await restarted.reconcileReviewDecision('task',bridge.requestId)).receipt.requestId).toBe(bridge.requestId);
 expect(bridge.calls.filter(x=>x==='reviewDecision.commit')).toHaveLength(1);
 expect(restarted.get<any>('reviewDecision','task:'+bridge.requestId).outcome).toBe('confirmed');
});
it('rejects stale task scope before committing', async () => {
 const {s,bridge}=setup(); const prepared=await s.prepareReviewDecision('task','defer','later');
 const task=s.get<any>('task','task'); task.candidateRevision='f'.repeat(40); s.put('task','task',task);
 await expect(s.commitReviewDecision('task',prepared.token)).rejects.toThrow();
 expect(bridge.calls).not.toContain('reviewDecision.commit');
});
it('does not accept a receipt for a different evaluation', async () => {
 const {s,bridge}=setup(); bridge.lost=true;
 const prepared=await s.prepareReviewDecision('task','defer','later');
 await expect(s.commitReviewDecision('task',prepared.token)).rejects.toThrow();
 const original=bridge.call.bind(bridge);
 bridge.call=async (method, params) => method === 'reviewDecision.get'
  ? {receipt:{requestId:bridge.requestId,action:'defer',reason:'later',actor:'cockpit_local_operator',evaluation:{...evaluation,manifest:'f'.repeat(64)},committedAt:'2026-11-26T00:00:00Z'}}
  : original(method,params);
 await expect(s.reconcileReviewDecision('task',bridge.requestId)).rejects.toThrow('mismatched receipt');
 expect(s.get<any>('reviewDecision','task:'+bridge.requestId).outcome).toBe('unknown');
});

it('does not apply assurance from a mismatched producer record', async () => {
 const {s,bridge}=setup(); const original=bridge.call.bind(bridge);
 bridge.call=async (method, params) => { const result=await original(method,params); if (method === 'runs.get') result.record.repo='/other'; return result; };
 const prepared=await s.prepareReviewDecision('task','defer','later');
 await s.commitReviewDecision('task',prepared.token);
 expect(s.get<any>('task','task').assurance.reviewDecision.status).toBe('pending');
 expect(s.get<any>('reviewDecision','task:'+bridge.requestId).outcome).toBe('confirmed');
});

it('leaves an overlapping acceptance locked when a review receipt finishes refreshing', async () => {
 const {s,bridge}=setup(); const original=bridge.call.bind(bridge);
 const refreshing=Promise.withResolvers<void>(), refreshed=Promise.withResolvers<void>();
 const accepting=Promise.withResolvers<void>(), accepted=Promise.withResolvers<void>();
 bridge.call=async (method, params) => {
  if (method === 'runs.get') { refreshing.resolve(); await refreshed.promise; }
  if (method === 'acceptance.prepare') return {token:'acceptance-token', kind:'acceptance', scope:{repo:scope.repo, base, revision, digest, runner:'docker'}, expiresAt:'2099-01-01T00:00:00Z'};
  if (method === 'acceptance.commit') { accepting.resolve(); await accepted.promise; throw new Error('Acceptance refused'); }
  return original(method, params);
 };
 const acceptance=await s.prepare('acceptance','task');
 const review=await s.prepareReviewDecision('task','defer','later');
 const decision=s.commitReviewDecision('task',review.token);
 await refreshing.promise;
 const outcome=expect(s.decide('acceptance','task',acceptance.token)).rejects.toThrow('Acceptance refused');
 try {
  await accepting.promise;
  refreshed.resolve();
  await decision;
  await expect(s.prepare('acceptance','task')).rejects.toThrow('idle captured candidate');
 } finally {
  refreshed.resolve();
  accepted.resolve();
  await outcome;
 }
});

it('does not dispatch if a previous review becomes uncertain during initialization', async () => {
 const {s,bridge}=setup(); const original=bridge.call.bind(bridge);
 const waiting=Promise.withResolvers<void>(), ready=Promise.withResolvers<void>();
 let pauseNext=false;
 bridge.lost=true;
 bridge.call=async (method, params) => {
  if (method === 'initialize' && pauseNext) { pauseNext=false; waiting.resolve(); await ready.promise; }
  const result=await original(method, params);
  return method === 'reviewDecision.prepare' ? {...result, token:`review-${result.requestId}`} : result;
 };
 const first=await s.prepareReviewDecision('task','defer','later');
 const second=await s.prepareReviewDecision('task','defer','later');
 pauseNext=true;
 const queued=s.commitReviewDecision('task',second.token).catch(error => error);
 await waiting.promise;
 try {
  await expect(s.commitReviewDecision('task',first.token)).rejects.toThrow('reply lost');
 } finally {
  ready.resolve();
 }
 expect(await queued).toMatchObject({status:409});
 expect(bridge.calls.filter(method => method === 'reviewDecision.commit')).toHaveLength(1);
});
