import { afterEach, describe, expect, it, vi } from 'vitest';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { createApp } from '../src/index';
import { MentatError, expectedMentatPin, inTreeMentat } from '../src/bridge';
import { CodexClient } from '../src/codex';
import { ClaudeClient } from '../src/claude';
import { DukeService } from '../src/service';
import { EventEmitter } from 'node:events';
import { fileURLToPath } from 'node:url';

const directories:string[]=[];
// Stands in for the real Claude client: Claude reads as unavailable and no `ant` or SDK call is made.
const fakeClaude=({inspect:async()=>({models:[],authenticated:false,sandboxSupported:false,version:'test',detail:'Claude is not used by this test.'})}) as unknown as typeof ClaudeClient;
// Readiness reports only a paired Mentat build, so these tests stand in for a bridge that answers initialize with the pinned identity.
const pairedBridge=(service:DukeService)=>vi.spyOn((service as any).bridge,'call').mockImplementation(async(method)=>{if(method!=='initialize')throw new Error(`Unexpected ${method}`);return {protocol:2,instanceId:'test',mentat:{version:'0.1.3.dev0',packageDigest:'a'.repeat(64),codex:'0.174.0'}};});
// Readiness runs a Mentat binary only after it reports the expected identity, so each fake answers that probe with the expected build (uv sync --locked).
// Reading the pin starts the in-tree Mentat (Python), so it is read once per file, not once per fake binary.
let pinJson:string|undefined;
const identityProbe=()=>{pinJson??=JSON.stringify(expectedMentatPin());return `if [ "$1" = --version ]; then printf '%s' '${pinJson}'; exit 0; fi\n`;};
function temp(){const path=mkdtempSync(join(tmpdir(),'duke-test-'));directories.push(path);return path;}
afterEach(()=>{vi.restoreAllMocks();for(const path of directories.splice(0))rmSync(path,{recursive:true,force:true});});
function setup(dataDir=temp()){vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:false,sandboxSupported:false,version:'test',detail:'Test fixture: native runtime unavailable.'});vi.spyOn(ClaudeClient,'inspect').mockResolvedValue({models:[],authenticated:false,sandboxSupported:false,version:'test',detail:'Test fixture: Claude unavailable.'});const server=createApp({dataDir,origin:'http://127.0.0.1:4310',host:'127.0.0.1:4310',mentatBin:'/missing/mentat'});const req=(path:string,init:RequestInit={})=>server.app.request(path,{...init,headers:{host:'127.0.0.1:4310',...init.headers}});return {server,req};}
async function login(server:ReturnType<typeof setup>['server'],req:ReturnType<typeof setup>['req']){const response=await req('/api/v1/launch',{method:'POST',headers:{origin:'http://127.0.0.1:4310','content-type':'application/json'},body:JSON.stringify({nonce:server.sessions.issueNonce()})});return {cookie:response.headers.get('set-cookie')!.split(';')[0],csrf:(await response.json() as {csrfToken:string}).csrfToken};}
describe('local API',()=>{
  it('requires a sign-in nonce, exact host and CSRF on mutations',async()=>{const {server,req}=setup();try{expect((await req('/api/v1/state')).status).toBe(401);const {cookie,csrf}=await login(server,req);expect((await req('/api/v1/launch',{method:'POST',headers:{origin:'http://127.0.0.1:4310','content-type':'application/json'},body:JSON.stringify({nonce:'unknown'})})).status).toBe(401);expect((await req('/api/v1/state',{headers:{host:'localhost:4310',cookie}})).status).toBe(403);expect((await req('/api/v1/settings',{method:'PATCH',headers:{cookie,origin:'http://127.0.0.1:4310','content-type':'application/json'},body:'{}'})).status).toBe(403);expect((await req('/api/v1/settings',{method:'PATCH',headers:{cookie,origin:'http://127.0.0.1:4310','x-csrf-token':csrf,'content-type':'application/json'},body:'{"concurrency":3}'})).status).toBe(200);}finally{server.close();}});
  it('registers a real repository and refuses task execution without a verified sandbox',async()=>{const repo=temp();const git=(...args:string[])=>execFileSync('git',['-C',repo,...args],{env:{...process.env,GIT_CONFIG_GLOBAL:'/dev/null',GIT_CONFIG_NOSYSTEM:'1'},stdio:'pipe'});git('init');git('config','user.name','Test');git('config','user.email','test@example.com');writeFileSync(join(repo,'file'),'fixture');git('add','file');git('commit','-m','initial');const {server,req}=setup();try{const {cookie,csrf}=await login(server,req);const headers={cookie,origin:'http://127.0.0.1:4310','x-csrf-token':csrf,'content-type':'application/json'};const response=await req('/api/v1/projects',{method:'POST',headers,body:JSON.stringify({path:repo})});expect(response.status).toBe(201);const project=await response.json() as {id:string};const task=await req('/api/v1/tasks',{method:'POST',headers,body:JSON.stringify({projectId:project.id,title:'Example',goal:'Do work'})});expect(task.status).toBe(503);expect((await task.json() as {error:string}).error).toBeTruthy();expect(server.service.all('task')).toEqual([]);expect(git('status','--porcelain').toString()).toBe('');}finally{server.close();}});
  it('authenticates readiness and rejects invalid or stale baseline scopes without saving a task',async()=>{
    const {server,req}=setup(); try {
      const base='a'.repeat(40), digest='b'.repeat(64), project={id:'p',path:temp(),baseRevision:base,contract:{status:'approved',digest,claims:[]}};
      server.service.put('project','p',project);
      vi.spyOn(server.service as any,'refreshProject').mockResolvedValue(project); pairedBridge(server.service);
      expect((await req('/api/v1/projects/p/readiness')).status).toBe(401);
      const {cookie,csrf}=await login(server,req);
      expect(await (await req('/api/v1/projects/p/readiness',{headers:{cookie}})).json()).toMatchObject({status:'blocked',base,digest});
      const baseline=(body:string)=>req('/api/v1/projects/p/baseline',{method:'POST',headers:{cookie,origin:'http://127.0.0.1:4310','x-csrf-token':csrf},body});
      expect((await baseline(' \n ')).status).toBe(400);
      const response=await baseline(JSON.stringify({base,digest:'c'.repeat(64)}));
      expect(response.status).toBe(409);expect(server.service.all('task')).toEqual([]);
    } finally {server.close();}
  });
  it('does not report Mentat ready when the bridge is not the paired build',async()=>{
    const {server,req}=setup(); try {
      const base='a'.repeat(40), digest='b'.repeat(64), project={id:'p',path:temp(),baseRevision:base,contract:{status:'approved',digest,claims:[]}};
      server.service.put('project','p',project); vi.spyOn(server.service as any,'refreshProject').mockResolvedValue(project);
      vi.spyOn((server.service as any).bridge,'call').mockRejectedValue(new Error('Mentat bridge is not the paired build.'));
      const {cookie}=await login(server,req);
      const body=await (await req('/api/v1/projects/p/readiness',{headers:{cookie}})).json();
      expect(body.status).toBe('blocked'); expect(body.detail).toMatch(/not the paired build/);
    } finally {server.close();}
  });
  it.skipIf(!existsSync(inTreeMentat))('accepts only scoped doctor results and handles failed or malformed output',async()=>{
    const dir=temp(), bin=join(dir,'mentat'), args=join(dir,'args'), base='a'.repeat(40), digest='b'.repeat(64), repo=temp();
    const project={id:'p',path:repo,baseRevision:base,contract:{status:'needs-approval',digest,claims:[]}};
    const service=new DukeService({dataDir:temp(),mentatBin:bin,claude:fakeClaude}); pairedBridge(service);
    // The fake records its argv and refuses any flag the doctor does not accept.
    // The eager bridge connection runs the same binary, so only a doctor run records its argv.
    const output=(value:unknown,code=0)=>{writeFileSync(bin,`#!/bin/sh\n${identityProbe()}case " $* " in *" doctor "*) printf '%s\\n' "$@" > '${args}';; esac\nwhile [ $# -gt 0 ]; do case "$1" in --state|--repo|--base) shift 2;; doctor|--json) shift;; *) echo "unrecognized arguments: $1" >&2; exit 2;; esac; done\nprintf '%s' '${JSON.stringify(value)}'\nexit ${code}\n`);chmodSync(bin,0o700);};
    try {
      service.put('project','p',project);vi.spyOn(service as any,'refreshProject').mockResolvedValue(project);
      const report={schema_version:2,status:'pass',repo,base,contract_digest:digest,runtime:{},tools:{}};
      output(report);expect(await service.projectReadiness('p')).toMatchObject({status:'ready'});
      expect(readFileSync(args,'utf8').trim().split('\n')).toEqual(['--state',expect.stringContaining('assurance'),'doctor','--repo',repo,'--base',base,'--json']);
      output({...report,tools:{z3:{error:'missing'}}});expect(await service.projectReadiness('p')).toMatchObject({status:'blocked'});
      output({...report,contract_digest:'c'.repeat(64)});expect(await service.projectReadiness('p')).toMatchObject({status:'unknown'});
      output({...report,status:'incomplete',detail:'Install Docker\nthen retry'},2);expect(await service.projectReadiness('p')).toMatchObject({status:'blocked',detail:'Install Docker then retry'});
      output({schema_version:2,status:'incomplete',detail:'Docker unavailable'},2);expect(await service.projectReadiness('p')).toMatchObject({status:'unknown',detail:'Mentat returned an invalid or stale readiness result.'});
      writeFileSync(bin,`#!/bin/sh\n${identityProbe()}echo "unrecognized arguments: --runner" >&2\nexit 2\n`);chmodSync(bin,0o700);
      expect(await service.projectReadiness('p')).toMatchObject({status:'unknown',detail:'unrecognized arguments: --runner'});
      writeFileSync(bin,`#!/bin/sh\n${identityProbe()}printf broken\n`);chmodSync(bin,0o700);expect(await service.projectReadiness('p')).toMatchObject({status:'unknown'});
    } finally {service.close();}
  });
  it.skipIf(!existsSync(inTreeMentat))('lets the active Mentat doctor clean up when Duke stops',async()=>{
    const dir=temp(), bin=join(dir,'mentat'), marker=join(dir,'signal');
    const project={id:'p',path:temp(),baseRevision:'a'.repeat(40),contract:{status:'needs-approval',digest:'b'.repeat(64),claims:[]}};
    writeFileSync(bin,`#!/usr/bin/env node
const { writeFileSync } = require('node:fs');
const marker = ${JSON.stringify(marker)};
if (process.argv.includes('--version')) { console.log(${JSON.stringify(JSON.stringify(expectedMentatPin()))}); process.exit(0); }
process.on('SIGINT', () => { writeFileSync(marker, 'interrupted'); process.exit(130); });
// The eager bridge connection runs this binary too; only the doctor run is marked.
if (process.argv.includes('doctor')) writeFileSync(marker, 'started');
setInterval(() => {}, 1000);
`,{mode:0o700});
    const service=new DukeService({dataDir:temp(),mentatBin:bin,claude:fakeClaude}); pairedBridge(service);
    try {
      service.put('project','p',project);vi.spyOn(service as any,'refreshProject').mockResolvedValue(project);
      const readiness=service.projectReadiness('p');
      await vi.waitFor(()=>expect(readFileSync(marker,'utf8')).toBe('started'),{timeout:10000});
      service.close();
      await expect(readiness).resolves.toMatchObject({status:'unknown'});
      await vi.waitFor(()=>expect(readFileSync(marker,'utf8')).toBe('interrupted'));
    } finally {service.close();}
  });
  it.skipIf(!existsSync(inTreeMentat))('does not run the doctor from a binary that is not the paired build',async()=>{
    const dir=temp(), bin=join(dir,'mentat'), args=join(dir,'args'), repo=temp();
    const project={id:'p',path:repo,baseRevision:'a'.repeat(40),contract:{status:'needs-approval',digest:'b'.repeat(64),claims:[]}};
    const other={...expectedMentatPin(),packageDigest:'c'.repeat(64)};
    // The eager bridge connection runs the same binary as `bridge --stdio`; only a doctor run is recorded.
    writeFileSync(bin,`#!/bin/sh\nif [ "$1" = --version ]; then printf '%s' '${JSON.stringify(other)}'; exit 0; fi\ncase " $* " in *" doctor "*) printf run > '${args}';; esac\nprintf '{}'\n`);chmodSync(bin,0o700);
    const service=new DukeService({dataDir:temp(),mentatBin:bin,claude:fakeClaude}); pairedBridge(service);
    try {
      service.put('project','p',project);vi.spyOn(service as any,'refreshProject').mockResolvedValue(project);
      expect(await service.projectReadiness('p')).toMatchObject({status:'blocked',detail:expect.stringContaining('is not the paired Mentat build')});
      expect(existsSync(args)).toBe(false);
    } finally {service.close();}
  });
  it('returns the same in-flight baseline for simultaneous requests for the same scope',async()=>{
    const {server}=setup();
    const service=server.service, base='a'.repeat(40), digest='b'.repeat(64);
    const project={id:'p',name:'Fixture',path:temp(),baseRevision:base,contract:{status:'approved',digest,claims:[]}};
    try {
      service.put('project','p',project);
      vi.spyOn(service as any,'refreshProject').mockResolvedValue(project);
      const bridge=vi.spyOn(service.bridge,'call').mockImplementation(async method=>{
        if(method==='project.inspect') return project.contract;
        if(method==='initialize') return {protocol:2,instanceId:'fixture',mentat:{version:'test',packageDigest:'a'.repeat(64)}};
        if(method==='verification.start') return {};
        throw new Error(`Unexpected ${method}`);
      });
      const scope={base,digest};
      const [first, second]=await Promise.all([service.baseline('p',scope),service.baseline('p',scope)]);
      expect(first.id).toBe(second.id);
      expect(bridge.mock.calls.filter(([method])=>method==='verification.start')).toHaveLength(1);
      expect(service.all('task')).toMatchObject([{id:first.id,baselineScope:scope,status:'verifying'}]);
    } finally {server.close();}
  });
  it('ends event streams and releases their subscriptions when the app closes',async()=>{
    const {server,req}=setup();const {cookie}=await login(server,req);
    const response=await req('/api/v1/events',{headers:{cookie}});const reader=response.body!.getReader();
    try {
      expect((await reader.read()).done).toBe(false);
      server.close();
      const result=await Promise.race([reader.read(),new Promise<{done:boolean}>(resolve=>setTimeout(()=>resolve({done:false}),300))]);
      expect(result.done).toBe(true);
      expect((await req('/api/v1/events',{headers:{cookie}})).status).toBe(503);
      server.close();
    } finally { await reader.cancel();server.close(); }
  });

  it('reads requirements only from the registered commit and reports unmatched claims', async()=>{
    const repo=temp(); const git=(...args:string[])=>execFileSync('git',['-C',repo,...args],{env:{...process.env,GIT_CONFIG_GLOBAL:'/dev/null',GIT_CONFIG_NOSYSTEM:'1'},stdio:'pipe'}).toString().trim();
    git('init'); git('config','user.name','Test'); git('config','user.email','test@example.com'); mkdirSync(join(repo,'.mentat'));
    const fas={schema_version:1,requirements:[{id:'r',area:'functional',statement:'Committed',origin:'observed',spec_path:'spec.md',citations:[{path:'README.md',revision:'a'.repeat(40),source:'overview'}],status:'unattempted'}],claims:[{id:'fas-claim',statement:'Claim',requirement_ids:['r']}]};
    const mapping={schema_version:1,path:'.mentat/contract.json',claims:[{id:'active',statement:'Active',requirement_ids:['r'],gap:'Partial overlap only.',expected_outcome:{malformed:true},assumptions:'invalid'}]};
    writeFileSync(join(repo,'.mentat/project-contract-links.json'),JSON.stringify(mapping));
    writeFileSync(join(repo,'.mentat/fas.json'),JSON.stringify(fas)); git('add','.'); git('commit','-m','initial'); const base=git('rev-parse','HEAD');
    const {server,req}=setup(); try { const {cookie}=await login(server,req); server.service.put('project','p',{id:'p',path:repo,baseRevision:base,contract:{claims:[{id:'active',statement:'Active',assumptions:[]}]}});
      writeFileSync(join(repo,'.mentat/fas.json'),'uncommitted');
      writeFileSync(join(repo,'.mentat/project-contract-links.json'),'uncommitted');
      const response=await req(`/api/v1/projects/p/requirements?base=${base}`,{headers:{cookie}}); expect(response.status).toBe(200);
      expect(await response.json()).toMatchObject({status:'available',base,requirements:[{statement:'Committed',claims:[{id:'fas-claim',active:false},{id:'active',active:true,gap:'Partial overlap only.'}]}],unmatchedClaims:[{id:'fas-claim'}]});
      expect((await req(`/api/v1/projects/p/requirements?base=${'b'.repeat(40)}`,{headers:{cookie}})).status).toBe(409);
    } finally {server.close();}
  });
  it('rejects a stale acceptance when the run changes on the same candidate',async()=>{
    const {server}=setup(); try { const service=server.service; const revision='a'.repeat(40), runId='a'.repeat(32), digest='d'.repeat(64); const assurance={status:'pass',eligible:true,accepted:false,freshness:'current',claims:[],runId,revision,contractDigest:digest};
      service.put('project','p',{id:'p',path:'/repo',baseRevision:revision,contract:{digest,claims:[]}});
      service.put('task','t',{id:'t',projectId:'p',status:'review',baseRevision:revision,candidateRevision:revision,assurance});
      const subject={runId,manifest:'4'.repeat(64),revision,scope:{repo:'/repo',base:revision,contract_digest:digest},approval:{repo:'/repo',base:revision,contract_digest:digest,approved_at:'2026-11-26T00:00:00Z'}};
      const call=vi.spyOn(service.bridge,'call').mockResolvedValue({token:'token-123456789012345',kind:'acceptance',subject,subjectDigest:'e'.repeat(64),choice:'accept',detail:'review',expiresAt:'2999-01-01T00:00:00Z'});
      const review=await service.prepareDecision({kind:'acceptance',taskId:'t'}); const task=service.get<any>('task','t'); task.assurance.runId='b'.repeat(32); service.put('task','t',task);
      await expect(service.commitDecision(review.requestId,review.token)).rejects.toThrow('scope changed'); expect(call).toHaveBeenCalledTimes(1);
    } finally {server.close();}
  });

  it('records interrupts once and refuses stale or conflicting intent',async()=>{
    const {server}=setup(); try { const service=server.service; service.put('task','t',{id:'t',projectId:'p',status:'queued',baseRevision:'a'.repeat(40)});
      const input={requestId:'request-1',expectedStatus:'queued' as const}; const receipt=await service.interrupt('t',input);
      expect(receipt).toMatchObject({outcome:'confirmed',target:{status:'queued'}}); expect(await service.interrupt('t',input)).toEqual(receipt);
      await expect(service.interrupt('t',{requestId:'request-1',expectedStatus:'running'})).rejects.toThrow('different interrupt intent');
      await expect(service.interrupt('t',{requestId:'request-2',expectedStatus:'queued'})).rejects.toThrow('operation changed');
    } finally {server.close();}
  });
  it('refuses delayed cancellation from an earlier queue entry on the same task', async()=>{
    const {server}=setup();
    try {
      const service=server.service, revision='a'.repeat(40);
      service.put('project','p',{id:'p',path:temp(),contract:{}});
      service.put('settings','settings',{concurrency:1});
      service.put('task','occupied',{id:'occupied',status:'running'});
      const task={id:'queued',projectId:'p',status:'review',baseRevision:revision,candidateRevision:revision};
      service.put('task','queued',task);
      await service.verify('queued');
      const target=(await service.detail('queued')).controlTarget!;
      await service.interrupt('queued',{expectedIdentity:target.identity,requestId:'first'});
      service.put('task','queued',task);
      await service.verify('queued');
      const newer=(await service.detail('queued')).controlTarget!;
      expect(newer.identity).not.toBe(target.identity);
      await expect(service.interrupt('queued',{expectedIdentity:target.identity,requestId:'delayed'})).rejects.toThrow('operation changed');
      expect(service.get('task','queued')).toMatchObject({status:'queued'});
      expect(await service.interrupt('queued',{expectedIdentity:newer.identity,requestId:'second'})).toMatchObject({outcome:'confirmed'});
    } finally {server.close();}
  });

  it.each(['review', 'accepted'] as const)('restores a %s candidate after canceling queued verification', async status => {
    const {server}=setup();
    try {
      const service=server.service, revision='a'.repeat(40);
      service.put('project','p',{id:'p',path:temp(),contract:{}});
      service.put('settings','settings',{concurrency:1});
      service.put('task','occupied',{id:'occupied',status:'running'});
      service.put('task','t',{id:'t',projectId:'p',status,baseRevision:revision,candidateRevision:revision});
      await service.verify('t');
      const target=(await service.detail('t')).controlTarget!;
      expect(service.get('verifyIntent','t')).toMatchObject({priorStatus:status});
      expect(await service.interrupt('t',{requestId:'cancel',expectedIdentity:target.identity})).toMatchObject({outcome:'confirmed'});
      expect(service.get('verifyIntent','t')).toBeUndefined();
      expect(service.get('task','t')).toMatchObject({status,candidateRevision:revision});
      await expect(service.verify('t')).resolves.toMatchObject({status:'queued',candidateRevision:revision});
      expect(service.get('verifyIntent','t')).toMatchObject({priorStatus:status});
    } finally {server.close();}
  });

  it('rejects an initial coding queue identity after a completed turn and queued follow-up', async()=>{
    const repo=realpathSync(temp()), dataDir=temp();
    const git=(...args:string[])=>execFileSync('git',['-C',repo,...args],{env:{...process.env,GIT_CONFIG_GLOBAL:'/dev/null',GIT_CONFIG_NOSYSTEM:'1'},stdio:'pipe'}).toString().trim();
    git('init'); git('config','user.name','Test'); git('config','user.email','test@example.com');
    writeFileSync(join(repo,'file'),'fixture'); git('add','file'); git('commit','-m','initial'); const revision=git('rev-parse','HEAD');
    const clients: any[]=[];
    class FixtureCodex {
      static async inspect(){return {models:[{id:'fixture',efforts:['medium'],defaultEffort:'medium'}],authenticated:true,sandboxSupported:true,detail:'fixture'};}
      constructor(public options:any){clients.push(this);}
      async start(){return {threadId:'thread',turnId:'turn'};}
      close(){}
    }
    class FixtureBridge extends EventEmitter {async call(){return {status:'unconfigured',claims:[]};} close(){}}
    const service=new DukeService({dataDir,mentatBin:'/missing/mentat',codex:FixtureCodex as any,claude:class{static async inspect(){return {models:[],authenticated:false,sandboxSupported:false,version:'test',detail:'Not used by this test.'};}} as any,bridge:new FixtureBridge() as any});
    try {
      service.put('project','p',{id:'p',name:'fixture',path:repo,branch:git('branch','--show-current'),baseRevision:revision,contract:{status:'approved',claims:[]}});
      service.put('settings','settings',{model:'fixture',effort:'medium',concurrency:1});
      service.put('task','occupied',{id:'occupied',status:'running'});
      const task=await service.createTask({backend:'codex',projectId:'p',title:'Fixture',goal:'First turn'});
      const old=(await service.detail(task.id)).controlTarget!;
      service.put('task','occupied',{id:'occupied',status:'review'});
      await (service as any).drain();
      await vi.waitFor(()=>expect(service.get<any>('task',task.id)?.turnId).toBe('turn'));
      clients[0].options.onCompleted({status:'completed'});
      await vi.waitFor(()=>expect(service.get<any>('task',task.id)?.status).toBe('review'));
      service.put('task','occupied',{id:'occupied',status:'running'});
      await service.message(task.id,'Follow up');
      const current=(await service.detail(task.id)).controlTarget!;
      expect(current.identity).not.toBe(old.identity);
      await expect(service.interrupt(task.id,{requestId:'stale',expectedIdentity:old.identity,expectedStatus:old.status})).rejects.toThrow('operation changed');
      expect(service.get('task',task.id)).toMatchObject({status:'queued'});
      await expect(service.interrupt(task.id,{requestId:'current',expectedIdentity:current.identity})).resolves.toMatchObject({outcome:'confirmed'});
    } finally {service.close();}
  });

  it('preserves an unknown cancellation outcome and does not replay it',async()=>{
    const {server}=setup(); try { const service=server.service; service.put('task','t',{id:'t',projectId:'p',status:'verifying'}); service.put('operation','t','op-1');
      const call=vi.spyOn(service.bridge,'call').mockRejectedValue(new Error('connection lost'));
      const input={requestId:'request-1',expectedStatus:'verifying' as const,expectedOperationId:'op-1'};
      expect(await service.interrupt('t',input)).toMatchObject({outcome:'unknown',target:{operationId:'op-1'}});
      expect(await service.interrupt('t',input)).toMatchObject({outcome:'unknown'});
      await expect(service.interrupt('t',{...input,requestId:'another-browser'})).rejects.toThrow('already recorded for this operation');
      expect(call).toHaveBeenCalledTimes(1);
    } finally {server.close();}
  });

  it('keeps the accepted historical run when a later verification replaces the current result', async()=>{
    const {server}=setup();
    try {
      const service=server.service, revision='a'.repeat(40), repo=temp(), runId='c'.repeat(32), digest='d'.repeat(64);
      const assurance={status:'pass',eligible:true,accepted:false,freshness:'current',claims:[],runId,revision,base:revision,contractDigest:digest,review:{status:'pending'}};
      service.put('project','p',{id:'p',path:repo,baseRevision:revision,contract:{digest,claims:[]}});
      service.put('task','t',{id:'t',projectId:'p',status:'review',baseRevision:revision,candidateRevision:revision,assurance});
      const scope={repo,base:revision,contract_digest:digest}, approval={...scope,approved_at:'2026-11-26T00:00:00Z'};
      const subject={runId,manifest:'4'.repeat(64),revision,scope,approval};
      const record={kind:'project-verification',run_id:runId,revision,repo,base:revision,contract_digest:digest,approval};
      vi.spyOn(service.bridge,'call').mockImplementation(async (method, params) => {
        if(method==='decision.prepare') return {token:'token-123456789012345',kind:'acceptance',subject,subjectDigest:'e'.repeat(64),choice:'accept',detail:'review',expiresAt:'2999-01-01T00:00:00Z'};
        if(method==='decision.commit') return {entry:{seq:1,prev:'0'.repeat(64), digest: '1'.repeat(64),at:'2026-11-26T00:00:00Z',kind:'acceptance',subject,subjectDigest:'e'.repeat(64),choice:'accept',requestId:params?.requestId,actor:'duke_local_operator'}};
        if(method==='runs.get') return {assurance:{...assurance,accepted:true,acceptance:{seq:1,prev:'0'.repeat(64), digest: '1'.repeat(64),at:'2026-11-26T00:00:00+00:00',kind:'acceptance',subject,subjectDigest:'e'.repeat(64),choice:'accept',requestId:'accepted-1',actor:'duke_local_operator'}},record};
        throw new Error(`Unexpected ${method}`);
      });
      const prepared=await service.prepareDecision({kind:'acceptance',taskId:'t'});
      await service.commitDecision(prepared.requestId,prepared.token);
      service.put('task','t',{id:'t',projectId:'p',status:'review',baseRevision:revision,candidateRevision:revision,assurance:{...assurance,runId:'later-run',status:'fail'}});
      expect((await service.detail('t')).runHistory).toMatchObject([{runId,revision,accepted:true,acceptance:{actor:'duke_local_operator'}}]);
    } finally {server.close();}
  });

  it('binds projected evidence to the exact run, candidate and project',async()=>{
    const {server}=setup(); try { const service=server.service; const revision='a'.repeat(40), base='b'.repeat(40); const assurance={status:'pass',eligible:true,accepted:false,freshness:'current',claims:[],runId:'run',revision};
      service.put('project','p',{id:'p',path:'/repo'}); service.put('task','t',{id:'t',projectId:'p',baseRevision:base,candidateRevision:revision,assurance});
      const record={kind:'project-verification',run_id:'run',revision,base,repo:'/repo',status:'pass',runner:'docker',artifacts:{'report.md':'digest'},tools:{z3:{version:'1',executable:'/private'}},secret:'private'};
      const call=vi.spyOn(service.bridge,'call').mockResolvedValue({assurance,record});
      const value=await service.evidence('t'); expect(value).toMatchObject({status:'available',record:{runner:'docker',artifactNames:['report.md'],toolVersions:[{name:'z3',version:'1'}]}}); expect(JSON.stringify(value)).not.toContain('/private');
      call.mockResolvedValue({assurance,record:{...record,run_id:'other'}}); expect(await service.evidence('t')).toMatchObject({status:'invalid'});
      call.mockRejectedValue(new Error('unavailable')); expect(await service.evidence('t')).toMatchObject({status:'unavailable'});
    } finally {server.close();}
  });

});

// Setup routes stand in for the paired bridge: each test answers the methods it exercises and fails on any other.
const bridgeAnswers=(service:DukeService,answer:(method:string,params:any)=>unknown)=>vi.spyOn((service as any).bridge as {call(method:string,params:any):unknown},'call').mockImplementation(async(method:string,params:any)=>answer(method,params));
const runnerStatus={state:'running',mounts:'unshared',resources:{cpu:4,memory:8,disk:60},versions:{colima:'0.10.3',docker:'29.5.2',buildx:'0.36.1'},detail:'Runner is running.',next:'none'};
describe('sign-in routes',()=>{
  const origin='http://127.0.0.1:4310';
  const launch=(req:ReturnType<typeof setup>['req'],nonce:unknown,headers:Record<string,string>={origin,'content-type':'application/json'})=>req('/api/v1/launch',{method:'POST',headers,body:JSON.stringify({nonce})});
  afterEach(()=>vi.useRealTimers());
  it('exchanges a nonce once for a session',async()=>{
    const {server,req}=setup(); try {
      const nonce=server.sessions.issueNonce(), first=await launch(req,nonce);
      expect(first.status).toBe(200);expect(await first.json()).toMatchObject({csrfToken:expect.any(String)});
      expect((await launch(req,nonce)).status).toBe(401);
      expect((await launch(req,'x'.repeat(43))).status).toBe(401);
    } finally {server.close();}
  });
  it('accepts a nonce at 14.9 seconds and refuses it at 15.1 seconds',async()=>{
    vi.useFakeTimers({toFake:['Date']});
    const {server,req}=setup(); try {
      const start=Date.now(), early=server.sessions.issueNonce();
      vi.setSystemTime(start+14_900);
      expect((await launch(req,early)).status).toBe(200);
      const late=server.sessions.issueNonce();
      vi.setSystemTime(start+14_900+15_100);
      expect((await launch(req,late)).status).toBe(401);
    } finally {server.close();}
  });
  it('refuses another Host or Origin before the nonce is used',async()=>{
    const {server,req}=setup(); try {
      const nonce=server.sessions.issueNonce(), json={'content-type':'application/json'};
      expect((await launch(req,nonce,{origin:'http://localhost:4310',...json})).status).toBe(403);
      expect((await launch(req,nonce,json)).status).toBe(403);
      expect((await launch(req,nonce,{host:'localhost:4310',origin,...json})).status).toBe(403);
      expect((await launch(req,nonce,{host:'127.0.0.1:4311',origin,...json})).status).toBe(403);
      expect((await launch(req,nonce)).status).toBe(200);
    } finally {server.close();}
  });
  it('requires the CSRF token on state-changing routes',async()=>{
    const {server,req}=setup(); try {
      const {cookie,csrf}=await login(server,req);
      const patch=(headers:Record<string,string>)=>req('/api/v1/settings',{method:'PATCH',headers:{cookie,origin,'content-type':'application/json',...headers},body:'{"concurrency":3}'});
      expect((await patch({})).status).toBe(403);
      expect((await patch({'x-csrf-token':'wrong'})).status).toBe(403);
      expect((await patch({'x-csrf-token':csrf})).status).toBe(200);
    } finally {server.close();}
  });
  it('sets the session cookie HttpOnly, SameSite=Strict, Path=/ and a 12 hour Max-Age',async()=>{
    const {server,req}=setup(); try {
      const cookie=(await launch(req,server.sessions.issueNonce())).headers.get('set-cookie')!;
      expect(cookie).toMatch(/^duke_session=[^;]+/);
      for(const attribute of ['HttpOnly','SameSite=Strict','Path=/','Max-Age=43200']) expect(cookie).toContain(attribute);
    } finally {server.close();}
  });
  it('re-sets the cookie at most once a minute while the session is used',async()=>{
    vi.useFakeTimers({toFake:['Date']});
    const {server,req}=setup(); try {
      const start=Date.now(), {cookie}=await login(server,req);
      vi.setSystemTime(start+30_000);
      expect((await req('/api/v1/state',{headers:{cookie}})).headers.get('set-cookie')).toBeNull();
      vi.setSystemTime(start+61_000);
      expect((await req('/api/v1/state',{headers:{cookie}})).headers.get('set-cookie')).toContain('duke_session=');
    } finally {server.close();}
  });
  it('answers an unsigned GET /api/v1/session with a short message',async()=>{
    const {server,req}=setup(); try {
      const response=await req('/api/v1/session');
      expect(response.status).toBe(401);expect(await response.json()).toEqual({error:'Not signed in.'});
    } finally {server.close();}
  });
});
const systemStatus={mentat:{version:'0.1.3.dev0',packageDigest:'a'.repeat(64),codex:'0.174.0'},claude:{installed:true,signedIn:true,model:'claude-haiku-5-5',detail:'Signed in with your Anthropic account.'},codex:{required:'0.174.0',found:'0.174.0',login:'chatgpt',ready:true,detail:'Codex is ready.',next:'none'},runner:runnerStatus,apiKey:{set:false,last4:null},lean:{version:'4.35.0',imageId:null,next:'build_lean_image'},notionToken:{set:false,last4:null},queue:{length:0}};
describe('Setup routes',()=>{
  it('serves system status behind the session and probes the bridge at most once per five seconds',async()=>{
    const {server,req}=setup(); try {
      const answer=bridgeAnswers(server.service,method=>{if(method==='system.status')return systemStatus;throw new Error(`Unexpected ${method}`);});
      expect((await req('/api/v1/system')).status).toBe(401);
      const {cookie}=await login(server,req);
      expect(await (await req('/api/v1/system',{headers:{cookie}})).json()).toEqual(systemStatus);
      expect(await (await req('/api/v1/system',{headers:{cookie}})).json()).toEqual(systemStatus);
      expect(answer.mock.calls.filter(([method])=>method==='system.status')).toHaveLength(1);
    } finally {server.close();}
  });
  it('starts, recreates and stops the runner through bridge operations',async()=>{
    const {server,req}=setup(); try {
      const calls:[string,any][]=[];
      bridgeAnswers(server.service,(method,params)=>{calls.push([method,params]);if(method==='runner.start')return {operationId:params.operationId};if(method==='runner.stop')return runnerStatus;if(method==='operation.get')return {operationId:params.operationId,kind:'runner.start',status:'completed'};throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin:'http://127.0.0.1:4310','x-csrf-token':csrf,'content-type':'application/json'};
      expect((await req('/api/v1/runner/start',{method:'POST',headers,body:JSON.stringify({recreate:'yes'})})).status).toBe(400);
      const started=await req('/api/v1/runner/start',{method:'POST',headers,body:JSON.stringify({recreate:true})});
      expect(started.status).toBe(202);
      const {operationId}=await started.json() as {operationId:string};
      expect(calls[0]).toEqual(['runner.start',{operationId,recreate:true}]);
      expect(await (await req('/api/v1/runner/stop',{method:'POST',headers})).json()).toEqual(runnerStatus);
      expect(calls.at(-1)?.[0]).toBe('runner.stop');
    } finally {server.close();}
  });
  it('builds a project image at its base and returns a complete receipt',async()=>{
    const {server,req}=setup(); try {
      const base='a'.repeat(40), path=temp(), imageId=`sha256:${'c'.repeat(64)}`;
      server.service.put('project','p',{id:'p',path,baseRevision:base,contract:{status:'approved',digest:'b'.repeat(64),claims:[]}});
      const calls:[string,any][]=[];
      bridgeAnswers(server.service,(method,params)=>{calls.push([method,params]);if(method==='runner.image.build')return {operationId:params.operationId};if(method==='operation.get')return {operationId:params.operationId,kind:'runner.image.build',status:'completed',result:{imageId,dockerfileSha256:'d'.repeat(64),revision:base,logTail:'Successfully built'}};throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const started=await req('/api/v1/projects/p/image',{method:'POST',headers:{cookie,origin:'http://127.0.0.1:4310','x-csrf-token':csrf}});
      expect(started.status).toBe(202);
      const {operationId}=await started.json() as {operationId:string};
      expect(calls[0]).toEqual(['runner.image.build',{operationId,repo:path,revision:base,pin:true}]);
      expect(await (await req(`/api/v1/operations/${operationId}`,{headers:{cookie}})).json()).toMatchObject({status:'completed',result:{imageId,logTail:'Successfully built'}});
      expect((await req('/api/v1/operations/not-an-operation',{headers:{cookie}})).status).toBe(400);
    } finally {server.close();}
  });
  it('reports the runner and the pinned Codex version in readiness',async()=>{
    const {server}=setup(); try {
      vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:true,sandboxSupported:true,version:'codex-cli 0.174.0',detail:'verified'});
      vi.spyOn(ClaudeClient,'inspect').mockResolvedValue({models:[{id:'claude-haiku-5-5',name:'Claude Haiku 5.5',efforts:['xhigh'],defaultEffort:'xhigh'}],authenticated:true,sandboxSupported:true,version:'claude-agent-sdk 0.3.337',detail:'Native sandbox probe passed with the task configuration.'});
      bridgeAnswers(server.service,(method)=>{if(method==='initialize')return {protocol:2,instanceId:'test',mentat:systemStatus.mentat};if(method==='system.status')return {...systemStatus,runner:{...runnerStatus,state:'stopped',detail:'The runner VM is stopped.',next:'start_runner'}};throw new Error(`Unexpected ${method}`);});
      const snapshot=await server.service.snapshot();
      expect(snapshot.readiness).toEqual(expect.arrayContaining([
        {id:'codex',label:'Codex',status:'ready',detail:'Signed in · pinned Codex 0.174.0',next:'none'},
        {id:'claude',label:'Claude',status:'ready',detail:'Signed in · claude-agent-sdk 0.3.337'},
        {id:'claude-sandbox',label:'Claude Bounded Execution',status:'ready',detail:'Native sandbox probe passed with the task configuration.'},
        {id:'runner',label:'Runner',status:'missing',detail:'The runner VM is stopped.',next:'start_runner'},
      ]));
    } finally {server.close();}
  });
  it('reports the runner as unknown while the bridge cannot answer',async()=>{
    vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:false,sandboxSupported:false,version:'test',detail:'Test fixture.'});
    const {server}=setup(); try {
      bridgeAnswers(server.service,(method)=>{if(method==='initialize')throw new Error('Mentat bridge is disconnected.');if(method==='system.status')throw new Error('Mentat bridge is disconnected.');throw new Error(`Unexpected ${method}`);});
      const snapshot=await server.service.snapshot();
      expect(snapshot.readiness.find(check=>check.id==='runner')).toEqual({id:'runner',label:'Runner',status:'unknown',detail:'Runner status is unavailable. Mentat bridge is disconnected.'});
    } finally {server.close();}
  });
  it('expires the system status after five seconds and after a runner change',async()=>{
    const {server}=setup(); try {
      const now=vi.spyOn(Date,'now').mockReturnValue(1000);
      const answer=bridgeAnswers(server.service,method=>{if(method==='system.status')return systemStatus;if(method==='runner.stop')return runnerStatus;throw new Error(`Unexpected ${method}`);});
      const reads=()=>answer.mock.calls.filter(([method])=>method==='system.status').length;
      await server.service.system(); await server.service.system();expect(reads()).toBe(1);
      now.mockReturnValue(6000);await server.service.system();expect(reads()).toBe(2);
      await server.service.stopRunner();await server.service.system();expect(reads()).toBe(3);
    } finally {server.close();}
  });
  it('refuses Setup mutations without the CSRF token or from another origin',async()=>{
    const {server,req}=setup(); try {
      const answer=bridgeAnswers(server.service,()=>{throw new Error('Mentat must not be reached.');});
      const {cookie,csrf}=await login(server,req);
      for(const path of ['/api/v1/runner/start','/api/v1/runner/stop','/api/v1/projects/p/image']) {
        expect((await req(path,{method:'POST',headers:{cookie,origin:'http://127.0.0.1:4310'}})).status).toBe(403);
        expect((await req(path,{method:'POST',headers:{cookie,origin:'http://evil.example','x-csrf-token':csrf}})).status).toBe(403);
      }
      expect(answer).not.toHaveBeenCalled();
    } finally {server.close();}
  });
  it('reports an invalid receipt as incomplete and answers only runner or image operations',async()=>{
    const {server,req}=setup(); try {
      const bad='11111111-1111-4111-8111-111111111111', other='22222222-2222-4222-8222-222222222222';
      bridgeAnswers(server.service,(method,params)=>{if(method==='operation.get'&&params.operationId===bad)return {operationId:bad,kind:'runner.start',status:'banana'};if(method==='operation.get'&&params.operationId===other)return {operationId:other,kind:'verification.start',status:'running'};throw new Error(`Unexpected ${method}`);});
      const {cookie}=await login(server,req);
      const incomplete=await (await req(`/api/v1/operations/${bad}`,{headers:{cookie}})).json() as {status:string;error:string};
      expect(incomplete).toMatchObject({operationId:bad,status:'incomplete'});expect(incomplete.error).toContain('invalid operation receipt');
      expect((await req(`/api/v1/operations/${other}`,{headers:{cookie}})).status).toBe(404);
    } finally {server.close();}
  });
  it('keeps following a runner operation after a failed read',async()=>{
    const {server}=setup(); try {
      const listener=vi.fn(); server.service.subscribe(listener); listener.mockClear();
      let reads=0;
      bridgeAnswers(server.service,(method,params)=>{if(method==='runner.start')return {operationId:params.operationId};if(method==='operation.get'){reads++;if(reads===1)throw new Error('Mentat bridge restarting.');return {operationId:params.operationId,kind:'runner.start',status:'completed'};}throw new Error(`Unexpected ${method}`);});
      await server.service.startRunner(false);
      await vi.waitFor(()=>expect(reads).toBeGreaterThanOrEqual(2),{timeout:5000});
      await vi.waitFor(()=>expect(listener.mock.calls.length).toBeGreaterThan(0),{timeout:2000});
    } finally {server.close();}
  });
  it('attaches to the operation Mentat names when a runner start conflicts',async()=>{
    const {server}=setup(); try {
      const running='44444444-4444-4444-8444-444444444444';
      const reads:string[]=[];
      bridgeAnswers(server.service,(method,params)=>{if(method==='runner.start')throw new MentatError('A runner operation is already running.','conflict',running);if(method==='operation.get'){reads.push(params.operationId);return {operationId:running,kind:'runner.start',status:'completed'};}throw new Error(`Unexpected ${method}`);});
      expect(await server.service.startRunner(true)).toEqual({operationId:running});
      await vi.waitFor(()=>expect(reads).toContain(running),{timeout:3000});
    } finally {server.close();}
  });
  it('does not wait on a hung runner status read and serves the last known status',async()=>{
    const {server}=setup(); try {
      const now=vi.spyOn(Date,'now').mockReturnValue(1000);
      let hang=false;
      bridgeAnswers(server.service,(method)=>{if(method==='initialize')return {protocol:2,instanceId:'test',mentat:systemStatus.mentat};if(method==='system.status'){if(hang)return new Promise(()=>{});return systemStatus;}throw new Error(`Unexpected ${method}`);});
      const first=await server.service.snapshot();
      expect(first.readiness.find(check=>check.id==='runner')).toMatchObject({status:'ready',next:'none'});
      now.mockReturnValue(7000);hang=true;
      const started=Date.now();const second=await server.service.snapshot();
      expect(Date.now()-started).toBeLessThan(2000);
      expect(second.readiness.find(check=>check.id==='runner')).toMatchObject({status:'ready'});
      now.mockRestore();
    } finally {server.close();}
  });
  it('stores and reads only the current settings keys',async()=>{
    const {server,req}=setup(); try {
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin:'http://127.0.0.1:4310','x-csrf-token':csrf,'content-type':'application/json'};
      expect((await req('/api/v1/settings',{method:'PATCH',headers,body:JSON.stringify({runner:'host'})})).status).toBe(400);
      expect((await req('/api/v1/settings',{method:'PATCH',headers,body:JSON.stringify({theme:'dark'})})).status).toBe(200);
      server.service.put('settings','settings',{theme:'light',runner:'host',model:'',effort:'',concurrency:2});
      expect(server.service.settings()).toEqual({theme:'light',model:'',effort:'',concurrency:2});
    } finally {server.close();}
  });
  it('publishes runner operation progress as revisions',async()=>{
    const {server}=setup(); try {
      const listener=vi.fn(); server.service.subscribe(listener); listener.mockClear();
      bridgeAnswers(server.service,(method,params)=>{if(method==='runner.start')return {operationId:params.operationId};if(method==='operation.get')return {operationId:params.operationId,kind:'runner.start',status:'completed'};throw new Error(`Unexpected ${method}`);});
      await server.service.startRunner(false);
      await vi.waitFor(()=>expect(listener).toHaveBeenCalled(),{timeout:4000});
    } finally {server.close();}
  });
});
describe('S1 exchange routes',()=>{
  const origin='http://127.0.0.1:4310', workspaceId='5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70', auditId='9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b';
  const scopeForm={summary:'Exchange order book',plan:[['sh','scripts/run-suite.sh']],manifest:{version:1,notes_path:'openspec/specs/exchange/spec.md',components:[{id:'engine',paths:['src/engine.rs']}],obligations:[]},requirements:[]};
  const withProject=(service:DukeService)=>service.put('project','p',{id:'p',path:temp(),baseRevision:'a'.repeat(40),contract:{status:'approved',digest:'b'.repeat(64),claims:[]}});
  const queued=(id:string,seconds=1800)=>({auditId:id,workspaceId,status:'queued',createdAt:'2026-12-07T09:30:00+00:00',seconds,backend:'codex',costCap:null,phase:'waiting_for_runner',jobs:[],usage:null,approval:{requestId:'scope-approval-1',entryDigest:'a'.repeat(64),subjectDigest:'b'.repeat(64)},campaignId:'c'.repeat(64),run:1,againOf:null});
  const mutations:[string,string][]=[['/api/v1/projects/p/workspace',JSON.stringify({template:'rust'})],[`/api/v1/workspaces/${workspaceId}/scope`,JSON.stringify(scopeForm)],[`/api/v1/workspaces/${workspaceId}/scope/draft`,''],[`/api/v1/workspaces/${workspaceId}/scope/dry-run`,''],['/api/v1/audits',JSON.stringify({auditId,workspaceId,backend:'codex'})],[`/api/v1/audits/${auditId}/cancel`,'']];
  it('requires the session, CSRF and an exact origin on every S1 route',async()=>{
    const {server,req}=setup(); try {
      withProject(server.service); const call=bridgeAnswers(server.service,()=>{throw new Error('Bridge must not be reached.');});
      const {cookie,csrf}=await login(server,req);
      for(const [path,body] of mutations){
        expect((await req(path,{method:'POST',headers:{origin,'content-type':'application/json'},body})).status,path).toBe(401);
        expect((await req(path,{method:'POST',headers:{cookie,origin,'content-type':'application/json'},body})).status,path).toBe(403);
        expect((await req(path,{method:'POST',headers:{cookie,origin:'http://evil.example','x-csrf-token':csrf,'content-type':'application/json'},body})).status,path).toBe(403);
      }
      for(const path of ['/api/v1/projects/p/workspace',`/api/v1/workspaces/${workspaceId}/scope`,`/api/v1/workspaces/${workspaceId}/audits`,`/api/v1/audits/${auditId}`,`/api/v1/audits/${auditId}/result`,`/api/v1/audits/${auditId}/log`,'/api/v1/queue']) expect((await req(path)).status,path).toBe(401);
      expect(call).not.toHaveBeenCalled();
    } finally {server.close();}
  });
  it('bounds the body of every S1 mutation',async()=>{
    const {server,req}=setup(); try {
      withProject(server.service); const call=bridgeAnswers(server.service,()=>{throw new Error('Bridge must not be reached.');});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'}, pad='x'.repeat(70000);
      expect((await req('/api/v1/projects/p/workspace',{method:'POST',headers:{...headers,'content-length':'70000'},body:JSON.stringify({template:'rust',pad})})).status).toBe(413);
      expect((await req('/api/v1/projects/p/workspace',{method:'POST',headers,body:JSON.stringify({template:'rust',pad})})).status).toBe(413);
      expect((await req(`/api/v1/workspaces/${workspaceId}/scope`,{method:'POST',headers,body:JSON.stringify({...scopeForm,pad})})).status).toBe(413);
      expect((await req('/api/v1/audits',{method:'POST',headers,body:JSON.stringify({workspaceId,pad})})).status).toBe(413);
      for(const path of [`/api/v1/workspaces/${workspaceId}/scope/draft`,`/api/v1/workspaces/${workspaceId}/scope/dry-run`]) expect((await req(path,{method:'POST',headers:{...headers,'content-length':'70000'}})).status,path).toBe(413);
      expect(call).not.toHaveBeenCalled();
    } finally {server.close();}
  });
  it('rejects malformed S1 bodies and path IDs before Mentat is called',async()=>{
    const {server,req}=setup(); try {
      withProject(server.service); const call=bridgeAnswers(server.service,()=>{throw new Error('Bridge must not be reached.');});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'};
      const post=(path:string,value:unknown)=>req(path,{method:'POST',headers,body:JSON.stringify(value)});
      expect((await post('/api/v1/projects/p/workspace',{template:'go'})).status).toBe(400);
      expect((await post('/api/v1/projects/p/workspace',{template:'rust',repo:'/tmp/x'})).status).toBe(400);
      expect((await post(`/api/v1/workspaces/${workspaceId}/scope`,{...scopeForm,extra:true})).status).toBe(400);
      expect((await post(`/api/v1/workspaces/${workspaceId}/scope`,{...scopeForm,summary:'two\nlines'})).status).toBe(400);
      const {requirements:_omitted,...threeKeys}=scopeForm;
      expect((await post(`/api/v1/workspaces/${workspaceId}/scope`,threeKeys)).status).toBe(400);
      expect((await post(`/api/v1/workspaces/${workspaceId}/scope`,{...scopeForm,requirements:[{area:'security',statement:'Orders settle.',origin:'intended'}]})).status).toBe(400);
      expect((await req('/api/v1/workspaces/not-a-uuid/scope/draft',{method:'POST',headers})).status).toBe(400);
      expect((await req('/api/v1/workspaces/not-a-uuid/scope/dry-run',{method:'POST',headers})).status).toBe(400);
      expect((await post('/api/v1/audits',{workspaceId:'not-a-uuid'})).status).toBe(400);
      expect((await post('/api/v1/audits',{workspaceId,seconds:30})).status).toBe(400);
      expect((await post('/api/v1/audits',{workspaceId,auditId})).status).toBe(400);
      expect((await post('/api/v1/audits',{auditId,workspaceId,backend:'openai'})).status).toBe(400);
      expect((await post('/api/v1/audits',{auditId,workspaceId,backend:'codex',costCap:2})).status).toBe(400);
      expect((await post('/api/v1/audits',{auditId,workspaceId,backend:'claude',costCap:60})).status).toBe(400);
      expect((await post('/api/v1/audits',{auditId,workspaceId,backend:'claude',costCap:0.5})).status).toBe(400);
      expect((await post('/api/v1/audits',{auditId,workspaceId,backend:'responses',costCap:60})).status).toBe(400);
      expect((await post('/api/v1/audits',{auditId,workspaceId,backend:'codex',seconds:600,extra:true})).status).toBe(400);
      expect((await post('/api/v1/decisions/prepare',{kind:'scope.approval',workspaceId:'not-a-uuid'})).status).toBe(400);
      expect((await post('/api/v1/decisions/prepare',{kind:'rule.decision',auditId,obligationId:'XCHG-002',action:'suggest'})).status).toBe(400);
      expect((await req('/api/v1/audits/not-hex',{headers:{cookie}})).status).toBe(400);
      expect((await req('/api/v1/workspaces/not-a-uuid/scope',{headers:{cookie}})).status).toBe(400);
      expect(call).not.toHaveBeenCalled();
    } finally {server.close();}
  });
  it('starts a workspace and an audit with server-made IDs and forwards exact params',async()=>{
    const {server,req}=setup(); try {
      withProject(server.service);
      const call=bridgeAnswers(server.service,(method,params)=>{
        if(method==='workspace.create')return {operationId:params.operationId};
        if(method==='operation.get')return {operationId:params.operationId,kind:'workspace.create',status:'running'};
        if(method==='audit.start')return queued(params.auditId,params.seconds);
        if(method==='audit.get')return queued(params.auditId);
        if(method==='decision.prepare')return {token:'t'.repeat(32),kind:'scope.approval',subject:{workspaceId,copy:`/copies/${workspaceId}`,revision:'c'.repeat(40),scopeDigest:'1'.repeat(64),fasDigest:'2'.repeat(64),workspaceDigest:'3'.repeat(64),imageId:`sha256:${'c'.repeat(64)}`},subjectDigest:'4'.repeat(64),choice:'approve',detail:'Review this scope.',artifacts:[{path:'.mentat/fas.json',content:'{}'}],expiresAt:'2099-01-01T00:00:00Z'};
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'};
      const workspace=await req('/api/v1/projects/p/workspace',{method:'POST',headers,body:JSON.stringify({template:'rust'})});
      expect(workspace.status).toBe(202);
      const {operationId}=await workspace.json() as {operationId:string};
      expect(operationId).toMatch(/^[0-9a-f-]{36}$/);
      expect(call).toHaveBeenCalledWith('workspace.create',{operationId,repo:expect.any(String),template:'rust'});
      const audit=await req('/api/v1/audits',{method:'POST',headers,body:JSON.stringify({auditId,workspaceId,backend:'codex',seconds:600})});
      expect(audit.status).toBe(202);
      const {auditId:started}=await audit.json() as {auditId:string};
      expect(started).toBe(auditId);
      expect(call).toHaveBeenCalledWith('audit.start',{auditId,workspaceId,backend:'codex',seconds:600});
      expect((await req(`/api/v1/audits/${started}`,{headers:{cookie}})).status).toBe(200);
      const prepared=await req('/api/v1/decisions/prepare',{method:'POST',headers,body:JSON.stringify({kind:'scope.approval',workspaceId})});
      expect(prepared.status).toBe(200);
      expect(await prepared.json()).toMatchObject({kind:'scope.approval',requestId:expect.any(String)});
      expect(call).toHaveBeenCalledWith('decision.prepare',{kind:'scope.approval',workspaceId,requestId:expect.any(String)});
    } finally {server.close();}
  });
  it('starts a scope draft and dry run with server-made IDs, reads their results, and forwards save exactly',async()=>{
    const {server,req}=setup(); try {
      withProject(server.service);
      const kinds=new Map<string,string>();
      const call=bridgeAnswers(server.service,(method,params)=>{
        if(method==='scope.draft'||method==='scope.dryRun'){kinds.set(params.operationId,method);return {operationId:params.operationId};}
        if(method==='operation.get'&&kinds.get(params.operationId)==='scope.draft')return {operationId:params.operationId,kind:'scope.draft',status:'completed',result:{workspaceId,status:'valid',errors:[],revision:'c'.repeat(40),tokens:900}};
        if(method==='operation.get'&&kinds.get(params.operationId)==='scope.dryRun')return {operationId:params.operationId,kind:'scope.dryRun',status:'completed',result:{workspaceId,subjectDigest:'4'.repeat(64),passed:2,failed:0,incomplete:0}};
        if(method==='scope.save')return {status:'saved',scopeDigest:'1'.repeat(64),revision:'c'.repeat(40),committed:true,fas:{records:7,areas:6},subjectDigest:'4'.repeat(64)};
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'};
      const draft=await req(`/api/v1/workspaces/${workspaceId}/scope/draft`,{method:'POST',headers});
      expect(draft.status).toBe(202);
      const {operationId}=await draft.json() as {operationId:string};
      expect(operationId).toMatch(/^[0-9a-f-]{36}$/);
      expect(call).toHaveBeenCalledWith('scope.draft',{operationId,workspaceId});
      expect(await (await req(`/api/v1/operations/${operationId}`,{headers:{cookie}})).json()).toMatchObject({status:'completed',kind:'scope.draft',result:{status:'valid',tokens:900}});
      const dry=await req(`/api/v1/workspaces/${workspaceId}/scope/dry-run`,{method:'POST',headers});
      expect(dry.status).toBe(202);
      const dryRun=await dry.json() as {operationId:string};
      expect(call).toHaveBeenCalledWith('scope.dryRun',{operationId:dryRun.operationId,workspaceId});
      expect(await (await req(`/api/v1/operations/${dryRun.operationId}`,{headers:{cookie}})).json()).toMatchObject({status:'completed',kind:'scope.dryRun',result:{passed:2,failed:0,incomplete:0}});
      expect((await req(`/api/v1/workspaces/${workspaceId}/scope`,{method:'POST',headers,body:JSON.stringify(scopeForm)})).status).toBe(200);
      expect(call).toHaveBeenCalledWith('scope.save',{workspaceId,...scopeForm});
    } finally {server.close();}
  });
  it('maps a refused scope draft or dry run to 409 with Mentat\'s message',async()=>{
    const {server,req}=setup(); try {
      withProject(server.service);
      bridgeAnswers(server.service,()=>{throw new MentatError('An audit is running.','conflict');});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin,'x-csrf-token':csrf};
      for(const path of ['scope/draft','scope/dry-run']){
        const response=await req(`/api/v1/workspaces/${workspaceId}/${path}`,{method:'POST',headers});
        expect(response.status,path).toBe(409);
        expect(await response.json(),path).toEqual({error:'An audit is running.'});
      }
    } finally {server.close();}
  });
  it('maps a Mentat not_found on S1 reads to 404 and other refusals to 409',async()=>{
    const {server,req}=setup(); try {
      bridgeAnswers(server.service,method=>{
        if(method==='audit.get')throw new MentatError('Audit was not found.','not_found');
        if(method==='audit.start')throw new MentatError('Audit ID is already used.','conflict');
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const missing=await req(`/api/v1/audits/${auditId}`,{headers:{cookie}});
      expect(missing.status).toBe(404);
      expect(await missing.json()).toEqual({error:'Audit was not found.'});
      expect((await req('/api/v1/audits',{method:'POST',headers:{cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'},body:JSON.stringify({auditId,workspaceId,backend:'codex'})})).status).toBe(409);
    } finally {server.close();}
  });
});
describe('H3 results routes',()=>{
  const origin='http://127.0.0.1:4310', workspaceId='5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70', auditId='9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b', nextId='4e8a1c7d2f9b4e6a8c3d5f0b7a2e9c14', campaignId='c'.repeat(64), questionId='Q-0123456789';
  const snapshot=(id:string,againOf:string|null=null)=>({auditId:id,workspaceId,status:'queued',createdAt:'2026-12-07T09:30:00+00:00',seconds:1800,backend:'codex',costCap:null,phase:'waiting_for_runner',jobs:[],usage:null,approval:{requestId:'scope-approval-1',entryDigest:'a'.repeat(64),subjectDigest:'b'.repeat(64)},campaignId,run:againOf?2:1,againOf});
  const result={auditId,compositionDigest:'4'.repeat(64),scopeDigest:'1'.repeat(64),sourceRevision:'c'.repeat(40),checkpoint:'c'.repeat(40),exitCode:0,rules:[],campaignId,run:1,reportDigest:'5'.repeat(64),questions:[{questionId,question:'Does a partial fill settle at the maker price?',source:'deferral',requirementId:null,answer:{status:'none'}}]};
  const headersFor=(cookie:string,csrf:string)=>({cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'});
  it('runs again from the parent workspace with the browser-named audit and maps refusals to 409',async()=>{
    const {server,req}=setup(); try {
      let refusal:MentatError|undefined;
      const call=bridgeAnswers(server.service,async(method,params)=>{
        if(method==='audit.get')return snapshot(auditId);
        if(method==='audit.start'){if(refusal)throw refusal;return snapshot(params.auditId,params.againOf);}
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const again=await req(`/api/v1/audits/${auditId}/again`,{method:'POST',headers:headersFor(cookie,csrf),body:JSON.stringify({auditId:nextId,seconds:900})});
      expect(again.status).toBe(202);
      expect(await again.json()).toMatchObject({auditId:nextId,run:2,againOf:auditId});
      expect(call).toHaveBeenNthCalledWith(1,'audit.get',{auditId});
      expect(call).toHaveBeenLastCalledWith('audit.start',{auditId:nextId,workspaceId,againOf:auditId,seconds:900});
      refusal=new MentatError('Campaign finished: Three runs reached.','conflict');
      const capped=await req(`/api/v1/audits/${auditId}/again`,{method:'POST',headers:headersFor(cookie,csrf),body:JSON.stringify({auditId:nextId})});
      expect(capped.status).toBe(409);
      expect(await capped.json()).toEqual({error:'Campaign finished: Three runs reached.'});
    } finally {server.close();}
  });
  it('rejects a malformed Run Again or an unknown parent before a start is sent',async()=>{
    const {server,req}=setup(); try {
      const call=bridgeAnswers(server.service,(method)=>{
        if(method==='audit.get')throw new MentatError('Audit not found','not_found');
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers=headersFor(cookie,csrf), again=(id:string,body:unknown)=>req(`/api/v1/audits/${id}/again`,{method:'POST',headers,body:JSON.stringify(body)});
      expect((await again('not-hex',{auditId:nextId})).status).toBe(400);
      for(const body of [{},{auditId:'not-hex'},{auditId:nextId,seconds:30},{auditId:nextId,backend:'codex'},{auditId:nextId,workspaceId},{auditId:nextId,againOf:auditId}]) expect((await again(auditId,body)).status,JSON.stringify(body)).toBe(400);
      expect(call.mock.calls.map(([method])=>method)).toEqual([]);
      expect((await again(auditId,{auditId:nextId})).status).toBe(404);
      expect(call.mock.calls.map(([method])=>method)).toEqual(['audit.get']);
      expect((await req(`/api/v1/audits/${auditId}/again`,{method:'POST',headers:{origin,'content-type':'application/json'},body:JSON.stringify({auditId:nextId})})).status).toBe(401);
    } finally {server.close();}
  });
  it('reads a campaign by its 64-hex ID behind the session and maps not_found to 404',async()=>{
    const {server,req}=setup(); try {
      const call=bridgeAnswers(server.service,(method,params)=>{
        if(method==='campaign.get')return {campaignId:params.campaignId,workspaceId,cap:3,runs:[],stop:null,again:{allowed:false,from:null}};
        throw new Error(`Unexpected ${method}`);});
      expect((await req(`/api/v1/campaigns/${campaignId}`)).status).toBe(401);
      const {cookie}=await login(server,req);
      const response=await req(`/api/v1/campaigns/${campaignId}`,{headers:{cookie}});
      expect(response.status).toBe(200);
      expect(await response.json()).toMatchObject({campaignId,cap:3,stop:null});
      expect(call).toHaveBeenCalledWith('campaign.get',{campaignId});
      expect((await req('/api/v1/campaigns/not-hex',{headers:{cookie}})).status).toBe(400);
      expect(call).toHaveBeenCalledTimes(1);
      call.mockImplementation(async()=>{throw new MentatError('Campaign not found','not_found');});
      expect((await req(`/api/v1/campaigns/${'d'.repeat(64)}`,{headers:{cookie}})).status).toBe(404);
    } finally {server.close();}
  });
  it('carries audit questions, rejects unknown or blank answers, and records an answer through prepare, commit and reconcile',async()=>{
    const {server,req}=setup(); try {
      const subject={auditId,questionId,reportDigest:'5'.repeat(64)}, journal:any[]=[];
      let lost=true;
      const call=bridgeAnswers(server.service,async(method,params)=>{
        if(method==='audit.result')return result;
        if(method==='decision.prepare'){
          if(params.questionId!==questionId)throw new MentatError("Question is not in this run's report.",'invalid_request');
          return {token:'t'.repeat(32),kind:'intent.answers',subject,subjectDigest:'6'.repeat(64),choice:'answer',detail:'Review this answer.',expiresAt:'2099-01-01T00:00:00Z'};}
        if(method==='decision.commit'){
          const entry={seq:journal.length+1,prev:'0'.repeat(64),digest:'1'.repeat(64),at:'2026-12-07T09:20:00+00:00',kind:'intent.answers',subject,subjectDigest:'6'.repeat(64),choice:'answer',reason:'Orders settle at the maker price.',requestId:params.requestId,actor:'duke_local_operator'};
          journal.push(entry);
          if(lost)throw new Error('reply lost');
          return {entry};}
        if(method==='decision.get'){const entry=journal.find(item=>item.requestId===params.requestId);if(!entry)throw new MentatError('Decision request not found','not_found');return {entry};}
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers=headersFor(cookie,csrf), prepare=(body:unknown)=>req('/api/v1/decisions/prepare',{method:'POST',headers,body:JSON.stringify(body)});
      const answer={kind:'intent.answers',auditId,questionId,reason:'Orders settle at the maker price.'};
      expect((await prepare({...answer,reason:'  '})).status).toBe(400);
      expect((await prepare({kind:'intent.answers',auditId,questionId})).status).toBe(400);
      expect((await prepare({...answer,questionId:'Q-zzzzzzzzzz'})).status).toBe(400);
      const unknown=await prepare({...answer,questionId:'Q-ffffffffff'});
      expect(unknown.status).toBe(409);
      expect(await unknown.json()).toEqual({error:"Question is not in this run's report."});
      const audit=await (await req(`/api/v1/audits/${auditId}/result`,{headers:{cookie}})).json() as any;
      expect(audit).toMatchObject({campaignId,run:1,reportDigest:'5'.repeat(64),questions:[{questionId,source:'deferral',answer:{status:'none'}}]});
      expect(audit.questions[0]).not.toHaveProperty('unknownDecision');
      const review=await (await prepare(answer)).json() as {requestId:string;token:string;reason:string};
      expect(review).toMatchObject({kind:'intent.answers',choice:'answer',reason:'Orders settle at the maker price.'});
      expect((await req('/api/v1/decisions/commit',{method:'POST',headers,body:JSON.stringify({requestId:review.requestId,token:review.token})})).status).toBe(500);
      const pending=await (await req(`/api/v1/audits/${auditId}/result`,{headers:{cookie}})).json() as any;
      expect(pending.questions[0]).toMatchObject({unknownDecision:{requestId:review.requestId}});
      lost=false;
      const reconciled=await req('/api/v1/decisions/reconcile',{method:'POST',headers,body:JSON.stringify({requestId:review.requestId})});
      expect(reconciled.status).toBe(200);
      expect(await reconciled.json()).toMatchObject({entry:{kind:'intent.answers',choice:'answer',requestId:review.requestId}});
      const settled=await (await req(`/api/v1/audits/${auditId}/result`,{headers:{cookie}})).json() as any;
      expect(settled.questions[0]).not.toHaveProperty('unknownDecision');
      expect(call.mock.calls.filter(([method])=>method==='decision.commit')).toHaveLength(1);
    } finally {server.close();}
  });
});
describe('H2 run routes',()=>{
  const origin='http://127.0.0.1:4310', workspaceId='5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70', auditId='4e8a1c7d2f9b4e6a8c3d5f0b7a2e9c14', key='sk-fixture-not-a-real-key-0001';
  it('serves the audit log by byte offset and the queue, forwarding exact params',async()=>{
    const {server,req}=setup(); try {
      const call=bridgeAnswers(server.service,(method)=>{
        if(method==='audit.log')return {text:'08:11:04Z phase preflight\n',next:27,size:27,done:true};
        if(method==='queue.list')return {entries:[{position:1,kind:'audit',ref:auditId,label:'/repo-copy',local:true,running:true,createdAt:'2026-12-07T09:30:00+00:00'}]};
        throw new Error(`Unexpected ${method}`);});
      const {cookie}=await login(server,req);
      expect((await req(`/api/v1/audits/${auditId}/log?after=1210`,{headers:{cookie}})).status).toBe(200);
      expect(call).toHaveBeenLastCalledWith('audit.log',{auditId,after:1210});
      expect(await (await req(`/api/v1/audits/${auditId}/log`,{headers:{cookie}})).json()).toEqual({text:'08:11:04Z phase preflight\n',next:27,size:27,done:true});
      expect(call).toHaveBeenLastCalledWith('audit.log',{auditId});
      for(const after of ['-1','01','1.5','','9007199254740993']) expect((await req(`/api/v1/audits/${auditId}/log?after=${after}`,{headers:{cookie}})).status,after).toBe(400);
      expect((await req('/api/v1/audits/not-hex/log',{headers:{cookie}})).status).toBe(400);
      expect(await (await req('/api/v1/queue',{headers:{cookie}})).json()).toEqual({entries:[{position:1,kind:'audit',ref:auditId,label:'/repo-copy',local:true,running:true,createdAt:'2026-12-07T09:30:00+00:00'}]});
      expect(call).toHaveBeenLastCalledWith('queue.list');
    } finally {server.close();}
  });
  it('sets and clears the API key without echoing it, logging it or storing it',async()=>{
    const {server,req}=setup(); try {
      const call=bridgeAnswers(server.service,(method)=>{
        if(method==='settings.setApiKey')return {set:true,last4:'0001'};
        if(method==='settings.clearApiKey')return {set:false,last4:null};
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'};
      expect((await req('/api/v1/settings/api-key',{method:'PUT',headers:{cookie,origin:'http://evil.example','x-csrf-token':csrf,'content-type':'application/json'},body:JSON.stringify({key})})).status).toBe(403);
      const set=await req('/api/v1/settings/api-key',{method:'PUT',headers,body:JSON.stringify({key})});
      expect(set.status).toBe(200);
      expect(await set.json()).toEqual({set:true,last4:'0001'});
      expect(call).toHaveBeenCalledWith('settings.setApiKey',{key});
      const bad='sk-short';
      const rejected=await req('/api/v1/settings/api-key',{method:'PUT',headers,body:JSON.stringify({key:bad})});
      expect(rejected.status).toBe(400);
      expect(await rejected.text()).not.toContain(bad);
      expect((await req('/api/v1/settings/api-key',{method:'PUT',headers,body:JSON.stringify({key,extra:1})})).status).toBe(400);
      const cleared=await req('/api/v1/settings/api-key',{method:'DELETE',headers:{cookie,origin,'x-csrf-token':csrf}});
      expect(await cleared.json()).toEqual({set:false,last4:null});
      expect(call.mock.calls.filter(([method])=>method==='settings.setApiKey')).toHaveLength(1);
      expect(JSON.stringify(server.service.db.prepare('SELECT value FROM records').all())).not.toContain(key.slice(3));
    } finally {server.close();}
  });
  it('starts the Claude sign-in through Mentat and answers started',async()=>{
    const {server,req}=setup(); try {
      const call=bridgeAnswers(server.service,(method)=>{
        if(method==='settings.claudeSignIn')return {started:true};
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      expect((await req('/api/v1/settings/claude-sign-in',{method:'POST',headers:{cookie,origin:'http://evil.example','x-csrf-token':csrf}})).status).toBe(403);
      const started=await req('/api/v1/settings/claude-sign-in',{method:'POST',headers:{cookie,origin,'x-csrf-token':csrf}});
      expect(started.status).toBe(202);
      expect(await started.json()).toEqual({started:true});
      expect(call).toHaveBeenCalledWith('settings.claudeSignIn');
    } finally {server.close();}
  });
  it('publishes audit and queue notifications as named events and drops malformed ones',async()=>{
    const {server,req}=setup(); const decoder=new TextDecoder(); let reader:ReadableStreamDefaultReader<Uint8Array>|undefined;
    try {
      const {cookie}=await login(server,req);
      const response=await req('/api/v1/events',{headers:{cookie}}); reader=response.body!.getReader();
      const bridge=(server.service as unknown as {bridge:EventEmitter}).bridge;
      bridge.emit('audit.updated',{auditId,workspaceId,status:'running',progressBytes:12,logBytes:34});
      bridge.emit('audit.updated',{auditId,status:'running'});
      bridge.emit('queue.updated',{entries:[]});
      let text='';
      while(!text.includes('event: queue\n')){const {value,done}=await reader.read();if(done)break;text+=decoder.decode(value);}
      expect(text).toContain(`event: audit\ndata: ${JSON.stringify({auditId,workspaceId,status:'running',progressBytes:12,logBytes:34})}\n\n`);
      expect(text).toContain('event: queue\ndata: {"entries":[]}\n\n');
      expect(text).not.toContain('"progressBytes":undefined');
      expect(text.split('event: audit').length-1).toBe(1);
    } finally {await reader?.cancel();server.close();}
  });
});
describe('M8 cohort and export routes',()=>{
  const origin='http://127.0.0.1:4310', workspaceId='5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70', cohortId='7d3f0a9c4e2b41d8a6f15c0e9b7a2d34', campaignId='e597b830f2b5acb1fefb9f31e7655c46e700833a26d856ba1e093657ceb88cbc';
  const examples=JSON.parse(readFileSync(fileURLToPath(new URL('../../../../tests/fixtures/duke-bridge-v2.json',import.meta.url)),'utf8')).examples;
  const cohortBody={cohortId,workspaceId,folder:examples.cohortImportRequest.params.folder};
  const headersFor=(cookie:string,csrf:string)=>({cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'});
  const mutations:[string,string][]=[['/api/v1/cohorts',JSON.stringify(cohortBody)],[`/api/v1/cohorts/${cohortId}/start`,JSON.stringify({backend:'codex'})],['/api/v1/exports',JSON.stringify({cohortId})],['/api/v1/tasks/task/export','']];
  it('requires the session, CSRF and an exact origin on every M8 route',async()=>{
    const {server,req}=setup(); try {
      const call=bridgeAnswers(server.service,()=>{throw new Error('Bridge must not be reached.');});
      const {cookie,csrf}=await login(server,req);
      for(const [path,body] of mutations){
        expect((await req(path,{method:'POST',headers:{origin,'content-type':'application/json'},body})).status,path).toBe(401);
        expect((await req(path,{method:'POST',headers:{cookie,origin,'content-type':'application/json'},body})).status,path).toBe(403);
        expect((await req(path,{method:'POST',headers:{cookie,origin:'http://evil.example','x-csrf-token':csrf,'content-type':'application/json'},body})).status,path).toBe(403);
      }
      for(const path of [`/api/v1/workspaces/${workspaceId}/cohorts`,`/api/v1/cohorts/${cohortId}`]) expect((await req(path)).status,path).toBe(401);
      expect(call).not.toHaveBeenCalled();
    } finally {server.close();}
  });
  it('bounds and rejects malformed M8 bodies and path IDs before Mentat is called',async()=>{
    const {server,req}=setup(); try {
      const call=bridgeAnswers(server.service,()=>{throw new Error('Bridge must not be reached.');});
      const {cookie,csrf}=await login(server,req);
      const headers=headersFor(cookie,csrf), pad='x'.repeat(70000);
      const post=(path:string,value:unknown)=>req(path,{method:'POST',headers,body:JSON.stringify(value)});
      expect((await req('/api/v1/cohorts',{method:'POST',headers:{...headers,'content-length':'70000'},body:JSON.stringify({...cohortBody,pad})})).status).toBe(413);
      expect((await post('/api/v1/cohorts',{...cohortBody,pad})).status).toBe(413);
      for(const value of [{...cohortBody,cohortId:'not-hex'},{...cohortBody,workspaceId:'not-a-uuid'},{...cohortBody,folder:'cohorts/exchange'},{...cohortBody,extra:true},{workspaceId,folder:cohortBody.folder}]) expect((await post('/api/v1/cohorts',value)).status,JSON.stringify(value)).toBe(400);
      expect((await post(`/api/v1/cohorts/not-hex/start`,{backend:'codex'})).status).toBe(400);
      for(const value of [{},{backend:'openai'},{backend:'codex',costCap:2},{backend:'claude',costCap:0.5},{backend:'responses',costCap:60},{backend:'responses',seconds:30},{backend:'codex',extra:true},{backend:'codex',cohortId}]) expect((await post(`/api/v1/cohorts/${cohortId}/start`,value)).status,JSON.stringify(value)).toBe(400);
      for(const value of [{runId:'9f2d4c6a0b1e4f7a8c3d5e9b0a1f2c4d'},{campaignId:'not-hex'},{campaignId,cohortId},{cohortId,out:'/tmp/out'},{}]) expect((await post('/api/v1/exports',value)).status,JSON.stringify(value)).toBe(400);
      expect((await req('/api/v1/cohorts/not-hex',{headers:{cookie}})).status).toBe(400);
      expect((await req('/api/v1/workspaces/not-a-uuid/cohorts',{headers:{cookie}})).status).toBe(400);
      expect(call).not.toHaveBeenCalled();
    } finally {server.close();}
  });
  it('imports and starts a cohort with the exact params, and maps Mentat refusals',async()=>{
    const {server,req}=setup(); try {
      const call=bridgeAnswers(server.service,method=>{
        if(method==='cohort.import')return examples.cohortImported;
        if(method==='cohort.start'||method==='cohort.get')return examples.cohortRunning;
        if(method==='cohort.list')return examples.cohortList;
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers=headersFor(cookie,csrf);
      const imported=await req('/api/v1/cohorts',{method:'POST',headers,body:JSON.stringify(cohortBody)});
      expect(imported.status).toBe(201);
      expect(await imported.json()).toEqual(examples.cohortImported);
      expect(call).toHaveBeenLastCalledWith('cohort.import',cohortBody);
      const started=await req(`/api/v1/cohorts/${cohortId}/start`,{method:'POST',headers,body:JSON.stringify({backend:'responses',seconds:1800,costCap:2})});
      expect(started.status).toBe(202);
      expect(await started.json()).toEqual(examples.cohortRunning);
      expect(call).toHaveBeenLastCalledWith('cohort.start',{cohortId,backend:'responses',seconds:1800,costCap:2});
      const read=await req(`/api/v1/cohorts/${cohortId}`,{headers:{cookie}});
      expect(read.status).toBe(200);
      expect(call).toHaveBeenLastCalledWith('cohort.get',{cohortId});
      expect(await (await req(`/api/v1/workspaces/${workspaceId}/cohorts`,{headers:{cookie}})).json()).toEqual(examples.cohortList);
      expect(call).toHaveBeenLastCalledWith('cohort.list',{workspaceId});
      call.mockImplementation(async()=>{throw new MentatError('Cohort is already started with other parameters.','conflict');});
      const conflict=await req(`/api/v1/cohorts/${cohortId}/start`,{method:'POST',headers,body:JSON.stringify({backend:'codex'})});
      expect(conflict.status).toBe(409);
      expect(await conflict.json()).toEqual({error:'Cohort is already started with other parameters.'});
      call.mockImplementation(async()=>{throw new MentatError('Cohort was not found.','not_found');});
      expect((await req(`/api/v1/cohorts/${cohortId}`,{headers:{cookie}})).status).toBe(404);
    } finally {server.close();}
  });
  it('exports a cohort or campaign as a tar with its verify result, and serves the download behind the session',async()=>{
    const dataDir=realpathSync(temp()), {server,req}=setup(dataDir); try {
      let verify:unknown=examples.evidenceVerifyPass, refusal:MentatError|undefined;
      const call=bridgeAnswers(server.service,(method,params)=>{
        if(method==='evidence.export'){
          if(refusal)throw refusal;
          mkdirSync(params.out);writeFileSync(join(params.out,'manifest.json'),'{}');
          return params.campaignId?{path:params.out,kind:'campaign',id:campaignId,manifestDigest:'d'.repeat(64),files:1}:{...examples.evidenceExportCohortResult,path:params.out};}
        if(method==='evidence.verify')return verify;
        if(method==='queue.list')return {entries:[]};
        throw new Error(`Unexpected ${method}`);});
      // The constructor's startup read of the queue runs on a setImmediate; wait for it so it cannot land between the export and its verify.
      await vi.waitFor(()=>expect(call).toHaveBeenCalledWith('queue.list'));
      const {cookie,csrf}=await login(server,req);
      const headers=headersFor(cookie,csrf);
      const cohort=await req('/api/v1/exports',{method:'POST',headers,body:JSON.stringify({cohortId})});
      expect(cohort.status).toBe(201);
      const {downloadUrl,verify:cohortVerify}=await cohort.json() as {downloadUrl:string;verify:unknown};
      const exportId=downloadUrl.split('/').pop()!;
      expect(downloadUrl).toBe(`/api/v1/downloads/${exportId}`);
      expect(cohortVerify).toEqual(examples.evidenceVerifyPass);
      expect(call).toHaveBeenCalledWith('evidence.export',{cohortId,out:join(dataDir,'exports',exportId)});
      expect(call).toHaveBeenLastCalledWith('evidence.verify',{path:join(dataDir,'exports',exportId)});
      const tar=join(dataDir,'exports',`${exportId}.tar`);
      expect(execFileSync('/usr/bin/tar',['-tf',tar]).toString().split('\n')).toContain('./manifest.json');
      const download=await req(downloadUrl,{headers:{cookie}});
      expect(download.status).toBe(200);
      expect(download.headers.get('content-type')).toBe('application/x-tar');
      expect(download.headers.get('content-disposition')).toBe(`attachment; filename="hypertrial-evidence-${exportId}.tar"`);
      expect((await req(downloadUrl)).status).toBe(401);
      verify=examples.evidenceVerifyViolation;
      const campaign=await req('/api/v1/exports',{method:'POST',headers,body:JSON.stringify({campaignId})});
      expect(campaign.status).toBe(201);
      const {downloadUrl:campaignUrl,verify:campaignVerify}=await campaign.json() as {downloadUrl:string;verify:unknown};
      expect(campaignVerify).toEqual(examples.evidenceVerifyViolation);
      expect(campaignUrl).not.toBe(downloadUrl);
      expect(call).toHaveBeenLastCalledWith('evidence.verify',{path:join(dataDir,'exports',campaignUrl.split('/').pop()!)});
      refusal=new MentatError('The campaign has no audits yet','invalid_request');
      const refused=await req('/api/v1/exports',{method:'POST',headers,body:JSON.stringify({campaignId})});
      expect(refused.status).toBe(409);
      expect(await refused.json()).toEqual({error:'The campaign has no audits yet'});
    } finally {server.close();}
  });
  it('exports a task run as a verified bundle, and refuses a task with no evidence',async()=>{
    const dataDir=realpathSync(temp()), {server,req}=setup(dataDir); try {
      const call=bridgeAnswers(server.service,(method,params)=>{
        if(method==='evidence.export'){mkdirSync(params.out);writeFileSync(join(params.out,'manifest.json'),'{}');return {...examples.evidenceExportRunResult,path:params.out};}
        if(method==='evidence.verify')return examples.evidenceVerifyRunPass;
        if(method==='queue.list')return {entries:[]};
        throw new Error(`Unexpected ${method}`);});
      await vi.waitFor(()=>expect(call).toHaveBeenCalledWith('queue.list'));
      server.service.put('task','task',{id:'task',status:'review',assurance:{runId:examples.evidenceExportRunResult.id}});
      server.service.put('task','bare',{id:'bare',status:'review',assurance:{}});
      const {cookie,csrf}=await login(server,req);
      const headers=headersFor(cookie,csrf);
      const exported=await req('/api/v1/tasks/task/export',{method:'POST',headers});
      expect(exported.status).toBe(200);
      const {downloadUrl,verify}=await exported.json() as {downloadUrl:string;verify:unknown};
      const exportId=downloadUrl.split('/').pop()!;
      expect(downloadUrl).toBe(`/api/v1/downloads/${exportId}`);
      expect(verify).toEqual(examples.evidenceVerifyRunPass);
      expect(call).toHaveBeenCalledWith('evidence.export',{runId:examples.evidenceExportRunResult.id,out:join(dataDir,'exports',exportId)});
      expect(call).toHaveBeenLastCalledWith('evidence.verify',{path:join(dataDir,'exports',exportId)});
      expect(execFileSync('/usr/bin/tar',['-tf',join(dataDir,'exports',`${exportId}.tar`)]).toString().split('\n')).toContain('./manifest.json');
      expect((await req(downloadUrl,{headers:{cookie}})).status).toBe(200);
      const bare=await req('/api/v1/tasks/bare/export',{method:'POST',headers});
      expect(bare.status).toBe(409);
      expect(await bare.json()).toEqual({error:'No evidence exists for this task.'});
    } finally {server.close();}
  });
});
describe('M9 autonomy routes',()=>{
  const origin='http://127.0.0.1:4310', sessionId='3f8a1c0e5b7d4a92b6e0d4c8f1a3b572', runId='9c2e4b7a1d3f4e8a9b0c5d6e7f8a9b01';
  const examples=JSON.parse(readFileSync(fileURLToPath(new URL('../../../../tests/fixtures/duke-bridge-v2.json',import.meta.url)),'utf8')).examples;
  const headersFor=(cookie:string,csrf:string)=>({cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'});
  // The project's repository is the only path Mentat receives, so the browser never names one.
  const withRepo=(server:ReturnType<typeof setup>['server'])=>{const path=temp();server.service.put('project','p',{id:'p',name:'application',path,branch:'main',baseRevision:'a'.repeat(40),createdAt:'2026-12-08T09:00:00+00:00',contract:{status:'unconfigured',claims:[]}});return path;};
  const mutations:[string,string][]=[['/api/v1/projects/p/autonomy/init','{}'],['/api/v1/projects/p/autonomy/runs',JSON.stringify({runId,backend:'codex'})],[`/api/v1/autonomy/runs/${runId}/cancel`,''],[`/api/v1/projects/p/autonomy/sessions/${sessionId}/feedback`,JSON.stringify({requestId:'feedback-1',message:'Check XCHG-005.'})]];
  it('requires the session, CSRF and an exact origin on every autonomy mutation',async()=>{
    const {server,req}=setup(); try {
      withRepo(server); const call=bridgeAnswers(server.service,()=>{throw new Error('Bridge must not be reached.');});
      const {cookie,csrf}=await login(server,req);
      for(const [path,body] of mutations){
        expect((await req(path,{method:'POST',headers:{origin,'content-type':'application/json'},body})).status,path).toBe(401);
        expect((await req(path,{method:'POST',headers:{cookie,origin,'content-type':'application/json'},body})).status,path).toBe(403);
        expect((await req(path,{method:'POST',headers:{cookie,origin:'http://evil.example','x-csrf-token':csrf,'content-type':'application/json'},body})).status,path).toBe(403);
      }
      expect(call).not.toHaveBeenCalled();
    } finally {server.close();}
  });
  it('rejects malformed autonomy bodies, IDs and queries before Mentat is called',async()=>{
    const {server,req}=setup(); try {
      const path=withRepo(server); const call=bridgeAnswers(server.service,()=>{throw new Error('Bridge must not be reached.');});
      const {cookie,csrf}=await login(server,req);
      const headers=headersFor(cookie,csrf), post=(url:string,value:unknown)=>req(url,{method:'POST',headers,body:JSON.stringify(value)});
      const runs='/api/v1/projects/p/autonomy/runs', feedback=`/api/v1/projects/p/autonomy/sessions/${sessionId}/feedback`;
      for(const value of [{runId:'not-hex',backend:'codex'},{runId,backend:'openai'},{runId,backend:'codex',costCap:2},{runId,backend:'claude',costCap:0.5},{runId,backend:'responses',costCap:60},{runId,backend:'codex',seconds:30},{runId,backend:'codex',specSurface:'spec.md'},{runId,backend:'codex',sessionId:'not-hex'},{runId,backend:'codex',extra:true},{}]) expect((await post(runs,value)).status,JSON.stringify(value)).toBe(400);
      for(const value of [{mergePolicy:'open'},{extra:true}]) expect((await post('/api/v1/projects/p/autonomy/init',value)).status,JSON.stringify(value)).toBe(400);
      for(const value of [{requestId:'bad id',message:'x'},{requestId:'feedback-1',message:'   '},{requestId:'feedback-1',message:'x',repo:path}]) expect((await post(feedback,value)).status,JSON.stringify(value)).toBe(400);
      expect((await post('/api/v1/autonomy/runs/not-hex/cancel',{})).status).toBe(400);
      expect((await req('/api/v1/autonomy/runs/not-hex',{headers:{cookie}})).status).toBe(400);
      expect((await req(`/api/v1/autonomy/runs/${runId}/log?after=-1`,{headers:{cookie}})).status).toBe(400);
      expect((await req('/api/v1/projects/p/autonomy/sessions/not-hex',{headers:{cookie}})).status).toBe(400);
      for(const query of ['resource=decisions&offset=0','resource=claims&offset=-1','resource=claims&offset=1.5','resource=claims&revision=x']) expect((await req(`/api/v1/projects/p/autonomy/sessions/${sessionId}/records?${query}`,{headers:{cookie}})).status,query).toBe(400);
      expect(call).not.toHaveBeenCalled();
    } finally {server.close();}
  });
  it('forwards exact autonomy params with the project path, and maps Mentat refusals',async()=>{
    const {server,req}=setup(); try {
      const path=withRepo(server);
      const call=bridgeAnswers(server.service,method=>{
        if(method==='autonomy.run')return examples.autonomyQueued;
        if(method==='autonomy.resume')return examples.autonomyRunning;
        if(method==='autonomy.get'||method==='autonomy.cancel')return examples.autonomyCanceledPaused;
        if(method==='autonomy.log')return {text:'',next:0,size:0,done:true};
        if(method==='autonomy.status')return examples.autonomyStatus;
        if(method==='autonomy.records')return examples.autonomyRecordsPage;
        if(method==='autonomy.feedback')return examples.autonomyFeedbackRecorded;
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers=headersFor(cookie,csrf);
      const started=await req('/api/v1/projects/p/autonomy/runs',{method:'POST',headers,body:JSON.stringify({runId,backend:'codex',seconds:1800})});
      expect(started.status).toBe(202);
      expect(await started.json()).toEqual(examples.autonomyQueued);
      expect(call).toHaveBeenLastCalledWith('autonomy.run',{runId,repo:path,backend:'codex',seconds:1800});
      expect((await req('/api/v1/projects/p/autonomy/runs',{method:'POST',headers,body:JSON.stringify({runId,backend:'responses',costCap:2,sessionId})})).status).toBe(202);
      expect(call).toHaveBeenLastCalledWith('autonomy.resume',{runId,repo:path,backend:'responses',costCap:2,sessionId});
      expect((await req(`/api/v1/autonomy/runs/${runId}`,{headers:{cookie}})).status).toBe(200);
      expect(call).toHaveBeenLastCalledWith('autonomy.get',{runId});
      expect((await req(`/api/v1/autonomy/runs/${runId}/log?after=10`,{headers:{cookie}})).status).toBe(200);
      expect(call).toHaveBeenLastCalledWith('autonomy.log',{runId,after:10});
      expect((await req(`/api/v1/autonomy/runs/${runId}/cancel`,{method:'POST',headers})).status).toBe(200);
      expect(call).toHaveBeenLastCalledWith('autonomy.cancel',{runId});
      expect(await (await req(`/api/v1/projects/p/autonomy/sessions/${sessionId}`,{headers:{cookie}})).json()).toEqual(examples.autonomyStatus);
      expect(call).toHaveBeenLastCalledWith('autonomy.status',{repo:path,sessionId});
      expect((await req(`/api/v1/projects/p/autonomy/sessions/${sessionId}/records?resource=findings&offset=25&revision=57`,{headers:{cookie}})).status).toBe(200);
      expect(call).toHaveBeenLastCalledWith('autonomy.records',{repo:path,sessionId,resource:'findings',offset:25,revision:57});
      expect((await req(`/api/v1/projects/p/autonomy/sessions/${sessionId}/feedback`,{method:'POST',headers,body:JSON.stringify({requestId:'feedback-1',message:'Check XCHG-005.'})})).status).toBe(200);
      expect(call).toHaveBeenLastCalledWith('autonomy.feedback',{repo:path,sessionId,requestId:'feedback-1',message:'Check XCHG-005.'});
      call.mockImplementation(async()=>{throw new MentatError('The session changed; reload from the first page','conflict');});
      const changed=await req(`/api/v1/projects/p/autonomy/sessions/${sessionId}/records?resource=findings&offset=0&revision=56`,{headers:{cookie}});
      expect(changed.status).toBe(409);
      expect(await changed.json()).toEqual({error:'The session changed; reload from the first page'});
      call.mockImplementation(async()=>{throw new MentatError('Run was not found.','not_found');});
      expect((await req(`/api/v1/autonomy/runs/${runId}`,{headers:{cookie}})).status).toBe(404);
    } finally {server.close();}
  });
  it('retires the Mentat session monitor routes',async()=>{
    const {server,req}=setup(); try {
      const {cookie}=await login(server,req);
      for(const path of ['/api/v1/mentat-session','/api/v1/mentat-session/jobs?snapshot=x&offset=0']) expect((await req(path,{headers:{cookie}})).status,path).toBe(404);
    } finally {server.close();}
  });
  it('publishes autonomy updates as named events with the project ID, and drops other repositories',async()=>{
    const {server,req}=setup(); const decoder=new TextDecoder(); let reader:ReadableStreamDefaultReader<Uint8Array>|undefined;
    try {
      const path=withRepo(server);
      const {cookie}=await login(server,req);
      const response=await req('/api/v1/events',{headers:{cookie}}); reader=response.body!.getReader();
      const bridge=(server.service as unknown as {bridge:EventEmitter}).bridge;
      const update={runId,sessionId:null,status:'queued',progressBytes:0,logBytes:0};
      bridge.emit('autonomy.updated',{...update,repo:path});
      bridge.emit('autonomy.updated',{...update,repo:'/Users/example/other'});
      bridge.emit('queue.updated',{entries:[]});
      let text='';
      while(!text.includes('event: queue\n')){const {value,done}=await reader.read();if(done)break;text+=decoder.decode(value);}
      expect(text).toContain(`event: autonomy\ndata: ${JSON.stringify({...update,projectId:'p'})}\n\n`);
      expect(text.split('event: autonomy').length-1).toBe(1);
      expect(text).not.toContain('"repo"');
    } finally {await reader?.cancel();server.close();}
  });
});
describe('M12 claims and Notion routes',()=>{
  const origin='http://127.0.0.1:4310', base='a'.repeat(40);
  const page='https://www.notion.so/Claims-Spec-4f2d9b1e7c3a4e5f8a6b9c0d1e2f3a4b', token='ntn_a1B2c3D4e5F6g7H8i9J0';
  const pass={local:'pass',notion:'pass',pageId:'4f2d9b1e-7c3a-4e5f-8a6b-9c0d1e2f3a4b',detail:'Notion Claims Spec is in sync'};
  it('renders the claims on the project base, starts check with a server-made ID, and saves the page after Mentat accepts it',async()=>{
    const {server,req}=setup(); try {
      const path=temp(), render={base,digest:'c'.repeat(64),claims:2,inSync:true,markdown:'# Claims\n'};
      server.service.put('project','p',{id:'p',path,branch:'main',baseRevision:base,createdAt:'2026-12-08T09:00:00+00:00',contract:{status:'approved',digest:'b'.repeat(64),claims:[]}});
      const call=bridgeAnswers(server.service,(method,params)=>{
        if(method==='claims.render')return render;
        if(method==='claims.check')return {operationId:params.operationId};
        if(method==='operation.get')return {operationId:params.operationId,kind:'claims.check',status:'completed',result:pass};
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'};
      expect(await (await req('/api/v1/projects/p/claims',{headers:{cookie}})).json()).toEqual({...render,page:null});
      expect(call).toHaveBeenCalledWith('claims.render',{repo:path,base});
      expect((await req('/api/v1/projects/p/claims/check',{method:'POST',headers,body:JSON.stringify({page:'x'.repeat(2049)})})).status).toBe(400);
      expect(call.mock.calls.some(([method])=>method==='claims.check')).toBe(false);
      const check=await req('/api/v1/projects/p/claims/check',{method:'POST',headers,body:JSON.stringify({page})});
      expect(check.status).toBe(202);
      const started=await check.json() as {operationId:string};
      expect(started.operationId).toMatch(/^[0-9a-f-]{36}$/);
      expect(call).toHaveBeenCalledWith('claims.check',{operationId:started.operationId,repo:path,base,notion:page});
      expect(server.service.get<{claimsPage?:string}>('project','p')?.claimsPage).toBe(page);
      expect(await (await req(`/api/v1/operations/${started.operationId}`,{headers:{cookie}})).json()).toMatchObject({status:'completed',kind:'claims.check',result:pass});
      expect(await (await req('/api/v1/projects/p/claims',{headers:{cookie}})).json()).toMatchObject({page});
    } finally {server.close();}
  });
  it('starts publish with the same binding and keeps the saved page when Mentat refuses the start',async()=>{
    const {server,req}=setup(); try {
      const path=temp();
      server.service.put('project','p',{id:'p',path,branch:'main',baseRevision:base,createdAt:'2026-12-08T09:00:00+00:00',contract:{status:'approved',digest:'b'.repeat(64),claims:[]}});
      const call=bridgeAnswers(server.service,(method,params)=>{
        if(method==='claims.publish')return {operationId:params.operationId};
        if(method==='operation.get')return {operationId:params.operationId,kind:'claims.publish',status:'running'};
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'};
      expect((await req('/api/v1/projects/p/claims/publish',{method:'POST',headers,body:JSON.stringify({page})})).status).toBe(202);
      expect(call).toHaveBeenCalledWith('claims.publish',expect.objectContaining({repo:path,base,notion:page}));
      call.mockImplementation(async()=>{throw new MentatError('Set the Notion token in Setup.','invalid_request');});
      const refused=await req('/api/v1/projects/p/claims/publish',{method:'POST',headers,body:JSON.stringify({page:'https://www.notion.so/other'})});
      expect(refused.status).toBe(409);
      expect(server.service.get<{claimsPage?:string}>('project','p')?.claimsPage).toBe(page);
    } finally {server.close();}
  });
  it('sets and clears the Notion token without echoing it, and refuses a malformed token before Mentat',async()=>{
    const {server,req}=setup(); try {
      const call=bridgeAnswers(server.service,(method)=>{
        if(method==='settings.setNotionToken')return {set:true,last4:'i9J0'};
        if(method==='settings.clearNotionToken')return {set:false,last4:null};
        throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const headers={cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'};
      expect((await req('/api/v1/settings/notion-token',{method:'PUT',headers:{...headers,origin:'http://evil.example'},body:JSON.stringify({token})})).status).toBe(403);
      const set=await req('/api/v1/settings/notion-token',{method:'PUT',headers,body:JSON.stringify({token})});
      expect(set.status).toBe(200);
      expect(await set.json()).toEqual({set:true,last4:'i9J0'});
      expect(call).toHaveBeenCalledWith('settings.setNotionToken',{token});
      const bad='ntn_short';
      const rejected=await req('/api/v1/settings/notion-token',{method:'PUT',headers,body:JSON.stringify({token:bad})});
      expect(rejected.status).toBe(400);
      expect(await rejected.text()).not.toContain(bad);
      expect((await req('/api/v1/settings/notion-token',{method:'PUT',headers,body:JSON.stringify({token,extra:1})})).status).toBe(400);
      const cleared=await req('/api/v1/settings/notion-token',{method:'DELETE',headers:{cookie,origin,'x-csrf-token':csrf}});
      expect(await cleared.json()).toEqual({set:false,last4:null});
      expect(call.mock.calls.filter(([method])=>method==='settings.setNotionToken')).toHaveLength(1);
      expect(JSON.stringify(server.service.db.prepare('SELECT value FROM records').all())).not.toContain(token);
    } finally {server.close();}
  });
});

// M11 Lean proof routes. Campaign and operation IDs are checked before they reach Mentat, and the mutations need the session and CSRF token.
describe('M11 proof routes',()=>{
  const proofExamples=JSON.parse(readFileSync(new URL('../../../../tests/fixtures/duke-bridge-v2.json',import.meta.url),'utf8')).examples;
  const origin='http://127.0.0.1:4310';
  it('serves the proof routes behind the session and CSRF, with strict bodies and campaign IDs',async()=>{
    const {server,req}=setup(); try {
      const base='a'.repeat(40), path=temp(), revision='c'.repeat(40), campaign=proofExamples.proofGet.campaignId;
      server.service.put('project','p',{id:'p',path,baseRevision:base,contract:{status:'approved',digest:'b'.repeat(64),claims:[]}});
      const calls:[string,any][]=[];
      bridgeAnswers(server.service,(method,params)=>{calls.push([method,params]);if(['proof.image.build','proof.prepare','proof.check'].includes(method))return {operationId:params.operationId};if(method==='proof.list')return proofExamples.proofList;if(method==='proof.get')return proofExamples.proofGet;throw new Error(`Unexpected ${method}`);});
      const verifySpy=vi.spyOn(server.service,'verify').mockResolvedValue({} as any);
      expect((await req('/api/v1/proof/image',{method:'POST',headers:{origin}})).status).toBe(401);
      const {cookie,csrf}=await login(server,req);
      const mutate=(path:string,body?:unknown)=>req(path,{method:'POST',headers:{cookie,origin,'x-csrf-token':csrf,'content-type':'application/json'},body:body===undefined?undefined:JSON.stringify(body)});
      expect((await req('/api/v1/proof/image',{method:'POST',headers:{cookie,origin}})).status).toBe(403);
      const image=await mutate('/api/v1/proof/image');
      expect(image.status).toBe(202);
      const imageOperation=(await image.json() as {operationId:string}).operationId;
      expect(calls.at(-1)).toEqual(['proof.image.build',{operationId:imageOperation}]);

      expect((await mutate('/api/v1/projects/p/proofs',{revision,out:'/Users/example/out'})).status).toBe(400);
      expect((await mutate('/api/v1/projects/p/proofs',{revision:'HEAD'})).status).toBe(400);
      expect((await mutate('/api/v1/projects/p/proofs',{revision,targets:['a','a']})).status).toBe(400);
      expect(calls.some(([method])=>method==='proof.prepare')).toBe(false);
      const prepared=await mutate('/api/v1/projects/p/proofs',{revision,targets:['offers.capacity-proof']});
      expect(prepared.status).toBe(202);
      const prepareOperation=(await prepared.json() as {operationId:string}).operationId;
      expect(calls.at(-1)).toEqual(['proof.prepare',{operationId:prepareOperation,repo:path,base,revision,targets:['offers.capacity-proof'],out:expect.any(String)}]);
      expect(calls.at(-1)![1].out.startsWith(join(server.service.dataDir,'proof-tasks')+'/')).toBe(true);

      expect((await req('/api/v1/projects/p/proofs?revision=HEAD',{headers:{cookie}})).status).toBe(400);
      expect((await req('/api/v1/projects/p/proofs',{headers:{cookie}})).status).toBe(200);
      expect(calls.at(-1)).toEqual(['proof.list',{repo:path,base,revision:undefined}]);
      expect((await req(`/api/v1/projects/p/proofs?revision=${revision}`,{headers:{cookie}})).status).toBe(200);
      expect(calls.at(-1)).toEqual(['proof.list',{repo:path,base,revision}]);

      expect((await req('/api/v1/proofs/not-a-campaign',{headers:{cookie}})).status).toBe(400);
      expect(await (await req(`/api/v1/proofs/${campaign}`,{headers:{cookie}})).json()).toEqual(proofExamples.proofGet);
      expect(calls.at(-1)).toEqual(['proof.get',{campaignId:campaign}]);

      expect((await mutate(`/api/v1/proofs/${campaign}/check`,{submission:'relative/folder'})).status).toBe(400);
      expect((await mutate(`/api/v1/proofs/${campaign}/check`,{submission:'/Users/example/submission',campaignId:campaign})).status).toBe(400);
      expect((await mutate('/api/v1/proofs/not-a-campaign/check',{submission:'/Users/example/submission'})).status).toBe(400);
      const checked=await mutate(`/api/v1/proofs/${campaign}/check`,{submission:'/Users/example/submission'});
      expect(checked.status).toBe(202);
      expect(calls.at(-1)).toEqual(['proof.check',{operationId:(await checked.json() as {operationId:string}).operationId,campaignId:campaign,submission:'/Users/example/submission'}]);

      expect((await mutate('/api/v1/tasks/t/verify',{proofCampaigns:[campaign,campaign]})).status).toBe(400);
      expect((await mutate('/api/v1/tasks/t/verify',{proofCampaigns:[campaign],extra:true})).status).toBe(400);
      expect(verifySpy).not.toHaveBeenCalled();
      expect((await mutate('/api/v1/tasks/t/verify',{proofCampaigns:[campaign]})).status).toBe(200);
      expect(verifySpy).toHaveBeenLastCalledWith('t',false,[campaign]);
      expect((await mutate('/api/v1/tasks/t/verify',{})).status).toBe(200);
      expect(verifySpy).toHaveBeenLastCalledWith('t',false,undefined);
      expect((await req('/api/v1/tasks/t/verify',{method:'POST',headers:{cookie,origin}})).status).toBe(403);
    } finally {server.close();}
  });
  it('cancels a proof preparation through verification.cancel and answers other operations as not found',async()=>{
    const {server,req}=setup(); try {
      const prepare='22222222-2222-4222-8222-222222222222', runner='33333333-3333-4333-8333-333333333333';
      const calls:[string,any][]=[];
      bridgeAnswers(server.service,(method,params)=>{calls.push([method,params]);if(method==='operation.get')return {operationId:params.operationId,kind:params.operationId===prepare?'proof.prepare':'runner.start',status:'cancel_requested'};if(method==='verification.cancel')return {operationId:params.operationId,kind:'proof.prepare',status:'cancel_requested'};throw new Error(`Unexpected ${method}`);});
      const {cookie,csrf}=await login(server,req);
      const mutate=(path:string)=>req(path,{method:'POST',headers:{cookie,origin,'x-csrf-token':csrf}});
      expect((await req(`/api/v1/operations/${prepare}/cancel`,{method:'POST',headers:{cookie,origin}})).status).toBe(403);
      expect(await (await mutate(`/api/v1/operations/${prepare}/cancel`)).json()).toMatchObject({operationId:prepare,kind:'proof.prepare',status:'cancel_requested'});
      expect((await mutate(`/api/v1/operations/${runner}/cancel`)).status).toBe(404);
      expect((await mutate('/api/v1/operations/not-an-operation/cancel')).status).toBe(400);
      expect(calls.filter(([method])=>method==='verification.cancel')).toEqual([['verification.cancel',{operationId:prepare}]]);
    } finally {server.close();}
  });
});
