import { createHash } from 'node:crypto';
import { spawn, type ChildProcess } from 'node:child_process';
import { closeSync, constants, existsSync, fstatSync, mkdirSync, openSync, readSync } from 'node:fs';
import { join, posix } from 'node:path';
import type { Project, SpecGraphSnapshot } from '@hypertrial/contracts';
import { MentatSessionMonitor } from './mentat-session.js';
import { CockpitService, ServiceError } from './service.js';

type Run = { projectId:string; repo:string; base:string; requestId:string; repairPaths:string[]; digest?:string; state:'starting'|'running'|'stopped'; graph:SpecGraphSnapshot };
const sha = (v:string) => createHash('sha256').update(v).digest('hex');
const revision = /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/;
const safe = (v:unknown):v is string => typeof v==='string' && v.length>0 && v.length<=4096 && !/[\p{Cc}\p{Zl}\p{Zp}]/u.test(v);
const relative = (v:unknown):v is string => safe(v) && !v.startsWith('/') && !v.includes('\\') && posix.normalize(v)===v && v!=='.' && !v.split('/').includes('..');
const blank = (projectId:string,base:string,enabled:boolean):SpecGraphSnapshot => ({projectId,base,enabled,status:enabled?'queued':'disabled',requirements:[],claims:[],surfaces:[],findings:[],history:[]});

export class SpecGraphService {
 private monitors=new Map<string,MentatSessionMonitor>();
 private children=new Map<string,ChildProcess>();
 private locks=new Map<string,Promise<unknown>>();
 private closed=false;
 private timer:ReturnType<typeof setInterval>;
 constructor(private service:CockpitService,private bin:string) {
  this.timer=setInterval(()=>{for(const project of this.service.all<Project>('project')) if(this.service.get<boolean>('specGraphEnabled',project.id)===true) void this.get(project.id,project.baseRevision).catch(()=>{});},10000);
  this.timer.unref();
 }
 private async locked<T>(id:string,fn:()=>Promise<T>):Promise<T> {
  const prior=this.locks.get(id) ?? Promise.resolve();
  const next=prior.catch(()=>{}).then(fn);this.locks.set(id,next);
  try{return await next;}finally{if(this.locks.get(id)===next)this.locks.delete(id);}
 }
 private key(id:string,base:string){return `${id}:${base}`;}
 private dir(run:Run){return join(this.service.dataDir,'spec-graph',sha(run.projectId),run.base);}
 private monitor(run:Run){const key=this.key(run.projectId,run.base);let m=this.monitors.get(key);if(!m){m=new MentatSessionMonitor(join(this.dir(run),'connection.json'));this.monitors.set(key,m);}return m;}
 private runs(id:string){return this.service.all<Run>('specGraphRun').filter(r=>r.projectId===id);}
 private save(run:Run){this.service.put('specGraphRun',this.key(run.projectId,run.base),run);}
 private reconcileExit(run:Run) {
  if(run.state==='stopped' || this.children.has(this.key(run.projectId,run.base))) return;
  const path=join(this.dir(run),'producer.log');
  try {
   const fd=openSync(path,constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
   try {
    const stat=fstatSync(fd);
    if(!stat.isFile() || stat.uid!==process.getuid?.() || (stat.mode & 0o077) || !stat.size) return;
    const bytes=Buffer.alloc(Math.min(stat.size,4096));
    if(readSync(fd,bytes,0,bytes.length,stat.size-bytes.length)!==bytes.length) return;
    const marker=JSON.parse(bytes.toString('utf8').trimEnd().split('\n').at(-1) ?? '');
    if(marker.schema_version!==1 || marker.status!=='closed' || marker.base!==run.base || marker.request_id!==run.requestId) return;
    run.state='stopped';
    delete run.graph.canClarify;
    if(run.graph.status!=='ready') run.graph.status=run.graph.snapshotId?'partial':'blocked';
    this.save(run);
   } finally {closeSync(fd);}
  } catch { /* Unknown producer ownership remains blocked. */ }
 }
 private history(id:string,base:string){return this.runs(id).filter(r=>r.base!==base).map(r=>({base:r.base,...(r.graph.sessionId?{sessionId:r.graph.sessionId}:{}),...(r.graph.snapshotId?{snapshotId:r.graph.snapshotId}:{})}));}
 private async scope(id:string,base:string):Promise<Project> {const p=await this.service.trialProject(id);if(p.baseRevision!==base)throw new ServiceError('Project base changed. Refresh the project.',409);return p;}
 private validateRepair(p:Project,paths:string[],digest?:string){
  if(paths.some(path=>!relative(path)) || new Set(paths).size!==paths.length)throw new ServiceError('Provide valid unique repository-relative repair paths.');
  if(paths.length && (p.contract.status!=='approved' || !digest || p.contract.digest!==digest))throw new ServiceError('Repair paths require the matching approved current contract.',409);
 }
 private async launch(p:Project,paths:string[],digest?:string):Promise<Run> {
  const key=this.key(p.id,p.baseRevision), prior=this.service.get<Run>('specGraphRun',key);if(prior)return prior;
  const runs=this.runs(p.id);
  for (const run of runs) this.reconcileExit(run);
  const active=runs.find(r=>r.state!=='stopped');
  if(active) throw new ServiceError('A previous trial is still active or its state is unknown.',409);
  const run:Run={projectId:p.id,repo:p.path,base:p.baseRevision,requestId:sha(JSON.stringify([p.id,p.path,p.baseRevision,paths,digest??null])),repairPaths:paths,...(digest?{digest}:{}),state:'starting',graph:blank(p.id,p.baseRevision,true)};
  const dir=this.dir(run);mkdirSync(dir,{recursive:true,mode:0o700});
  if(existsSync(join(dir,'connection.json')))throw new ServiceError('A stale trial connection exists. Inspect local state before retrying.',409);
  const current=await this.scope(p.id,p.baseRevision);this.validateRepair(current,paths,digest);
  if(current.path!==p.path)throw new ServiceError('Project scope changed.',409);
  this.save(run);
  const args=['--state',join(dir,'state'),'trial-run','--repo',p.path,'--base',p.baseRevision,'--request-id',run.requestId,'--integration-file',join(dir,'connection.json'),...paths.flatMap(path=>['--repair-path',path])];
  const log=openSync(join(dir,'producer.log'),'wx',0o600);
  let child:ChildProcess;
  try {
   child=spawn(this.bin,args,{stdio:['ignore',log,log],env:{PATH:process.env.PATH,HOME:process.env.HOME,TMPDIR:process.env.TMPDIR,LANG:'en_US.UTF-8'}});
  } finally {closeSync(log);}
  child.unref();this.children.set(key,child);run.state='running';run.graph.status='queued';this.save(run);
  const ended=()=>{if(this.closed)return;void this.locked(p.id,async()=>{
   this.children.delete(key);
   const stored=this.service.get<Run>('specGraphRun',key);
   if(stored){
    this.reconcileExit(stored);
    delete stored.graph.canClarify;
    if(stored.graph.status!=='ready') {
     stored.graph.status=stored.graph.snapshotId?'partial':'blocked';
     stored.graph.detail='The trial producer stopped. Inspect local trial state for details.';
    }
    this.save(stored);
   }
  }).catch(()=>{});};
  child.once('error',ended);child.once('exit',ended);return run;
 }
 private async observe(run:Run):Promise<void> {
  const monitor=this.monitor(run),snap=await monitor.snapshot();
  if(snap.status!=='available' || !snap.sessionId || snap.base!==run.base){
   delete run.graph.canClarify;
   if(run.state!=='stopped' && !this.children.has(this.key(run.projectId,run.base))){run.graph.status='blocked';run.graph.detail='Trial session is unavailable or its scope does not match.';}
   return;
  }
  const pages:Record<string,Record<string,any>[]>={};
  for(const resource of ['requirements','claims','findings','inventory'] as const){
   pages[resource]=[];let offset:number|null=0;
   while(offset!==null){const page=await monitor.graphPage(resource,snap.snapshotId,offset);if(!page || pages[resource].length+page.items.length>5000){run.graph.status='partial';run.graph.detail='The trial snapshot is incomplete or unavailable.';return;}pages[resource].push(...page.items);offset=page.nextOffset;}
  }
  const requirements:SpecGraphSnapshot['requirements']=[],claims:SpecGraphSnapshot['claims']=[],findings:SpecGraphSnapshot['findings']=[],surfaces:SpecGraphSnapshot['surfaces']=[];
  for(const r of pages.requirements){if(!safe(r.id)||!safe(r.area)||!safe(r.statement)||(r.origin!==undefined&&!safe(r.origin)))throw new Error('invalid requirement');requirements.push({id:r.id,area:r.area,statement:r.statement,...(r.origin?{provenance:r.origin}:{})});}
  for(const c of pages.claims){if(!safe(c.id)||!safe(c.statement)||!Array.isArray(c.requirement_ids)||!c.requirement_ids.every(safe))throw new Error('invalid claim');claims.push({id:c.id,statement:c.statement,requirementIds:c.requirement_ids});}
  for(const f of pages.findings){if(!safe(f.id)||!safe(f.status)||!safe(f.summary))throw new Error('invalid finding');findings.push({id:f.id,status:f.status,summary:f.summary});}
  for(const s of pages.inventory){if(!relative(s.path)||!safe(s.status)||(s.reason!==undefined&&!safe(s.reason)))throw new Error('invalid inventory');surfaces.push({path:s.path,status:s.status,...(s.reason?{reason:s.reason}:{})});}
  const ready=snap.lifecycle==='completed' && surfaces.length>0 && surfaces.every(s=>s.status==='mapped');
  run.graph={...run.graph,sessionId:snap.sessionId,snapshotId:snap.snapshotId,requirements,claims,findings,surfaces,status:ready?'ready':snap.lifecycle==='running'?'running':'partial'};
  if(['running','completed','blocked'].includes(snap.lifecycle ?? ''))run.graph.canClarify=true;else delete run.graph.canClarify;
  delete run.graph.detail;
 }
 async get(id:string,base:string):Promise<SpecGraphSnapshot>{
  if(!revision.test(base))throw new ServiceError('Provide a full base revision.');
  return this.locked(id,async()=>{
   const enabled=this.service.get<boolean>('specGraphEnabled',id)===true, stored=this.service.get<Run>('specGraphRun',this.key(id,base));
   const project=await this.service.trialProject(id,false);
   if(project.baseRevision!==base){if(!stored)throw new ServiceError('Trial scope not found.',404);const {canClarify:_,...graph}=stored.graph;return {...graph,status:'historical',history:this.history(id,base)};}
   let run=stored;if(enabled&&!run){try{run=await this.launch(project,[]);}catch(error){if(error instanceof ServiceError && error.status===409)return {...blank(id,base,true),status:'blocked',detail:'A previous trial is still active or its state is unknown.',history:this.history(id,base)};throw error;}}
   if(!run)return {...blank(id,base,false),history:this.history(id,base)};
   this.reconcileExit(run);
   try{await this.observe(run);}catch{delete run.graph.canClarify;run.graph.status='partial';run.graph.detail='The trial snapshot is invalid or incomplete.';}
   const current=await this.scope(id,base);if(current.path!==run.repo)throw new ServiceError('Project scope changed.',409);if(run.repairPaths.length)this.validateRepair(current,run.repairPaths,run.digest);
   this.save(run);return {...run.graph,enabled,history:this.history(id,base)};
  });
 }
 async enable(id:string,input:{base:string;repairPaths?:string[];contractDigest?:string}){
  return this.locked(id,async()=>{const p=await this.scope(id,input.base),paths=input.repairPaths??[];this.validateRepair(p,paths,input.contractDigest);const existing=this.service.get<Run>('specGraphRun',this.key(id,input.base));if(existing && (JSON.stringify(existing.repairPaths)!==JSON.stringify(paths)||existing.digest!==input.contractDigest))throw new ServiceError('A different trial already exists for this base.',409);const run=existing??await this.launch(p,paths,input.contractDigest);this.service.put('specGraphEnabled',id,true);return {...run.graph,enabled:true,history:this.history(id,input.base)};});
 }
 async feedback(id:string,input:{base:string;sessionId:string;snapshotId:string;requirementId:string;requestId:string;message:string}){
  return this.locked(id,async()=>{await this.scope(id,input.base);const run=this.service.get<Run>('specGraphRun',this.key(id,input.base));if(!run?.graph.canClarify || run.graph.sessionId!==input.sessionId || run.graph.snapshotId!==input.snapshotId || !run.graph.requirements.some(r=>r.id===input.requirementId))throw new ServiceError('Trial snapshot or requirement changed.',409);const status=await this.monitor(run).feedback(input.snapshotId,input.sessionId,input.requestId,`Requirement ${input.requirementId}: ${input.message}`);if(!status)throw new ServiceError('Trial feedback could not be confirmed.',409);const current=await this.scope(id,input.base);if(current.path!==run.repo)throw new ServiceError('Project scope changed after feedback was queued.',409);return {requestId:input.requestId,status};});
 }
 close(){this.closed=true;clearInterval(this.timer);this.children.clear();}
}
