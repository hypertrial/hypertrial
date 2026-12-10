import { Hono, type Context } from 'hono';
import { getCookie, setCookie } from 'hono/cookie';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { readFile, realpath, stat } from 'node:fs/promises';
import { resolve, join, extname, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { DecisionPrepareInput } from '@hypertrial/contracts';
import { createProjectSchema, baselineScopeSchema, createTaskSchema, interruptSchema, decisionPrepareSchema, decisionCommitSchema, decisionReconcileSchema, messageSchema, requestDecisionSchema, runnerStartSchema, settingsSchema } from '@hypertrial/contracts';
import { auditIdParamsSchema, auditStartParamsSchema, campaignGetParamsSchema, cohortIdParamsSchema, cohortImportParamsSchema, cohortStartParamsSchema, evidenceExportParamsSchema, scopeSaveParamsSchema, setApiKeyParamsSchema, setNotionTokenParamsSchema, workspaceCreateParamsSchema, workspaceIdParamsSchema } from '@hypertrial/contracts';
import { autonomyFeedbackParamsSchema, autonomyInitParamsSchema, autonomyResumeParamsSchema, autonomyRunIdParamsSchema, autonomyRunParamsSchema } from '@hypertrial/contracts';
import { proofCheckParamsSchema, proofGetParamsSchema, proofListParamsSchema, proofPrepareParamsSchema, verificationStartParamsSchema } from '@hypertrial/contracts';
import { DukeService, ServiceError, type ServiceOptions } from './service.js';
import { MentatError, MentatNotSent } from './bridge.js';
import { Sessions, secretEqual } from './auth.js';
const exec = promisify(execFile);
// The cookie's Max-Age matches the 12 h idle window in auth.ts.
const COOKIE = { httpOnly: true, sameSite: 'Strict', path: '/', maxAge: 43200 } as const;
export interface Config extends ServiceOptions { origin:string; host:string }
export function createApp(config: Config) {
 const service=new DukeService(config), app=new Hono(), sessions=new Sessions();
 const downloads=new Map<string,string>();
 const eventStreams=new Set<()=>void>(); let closed=false;
 // Slides the idle expiry and re-sets the cookie when auth.ts asks, at most once a minute.
 const authenticate=(c:Context)=>{const id=getCookie(c,'duke_session'), touched=id?sessions.touch(id):undefined; if(touched?.renewCookie) setCookie(c,'duke_session',id!,COOKIE); return touched;};
 // Run Again's body is the new audit ID and optional seconds; the parent run supplies the workspace.
 // The againOf branch is found by its key, so reordering the contract union cannot break it.
 type AgainOfStart=Extract<(typeof auditStartParamsSchema.options)[number],{shape:{againOf:unknown}}>;
 const runAgainSchema=auditStartParamsSchema.options.find((option): option is AgainOfStart=>'againOf' in option.shape)!.omit({workspaceId:true,againOf:true});
 // The browser names a campaign or a cohort, never a run or an output directory (M8).
 const [,campaignExportSchema,cohortExportSchema]=evidenceExportParamsSchema.options;
 // The path names the cohort, so a body that names one is refused. zod cannot omit a refined schema's key.
 const cohortStartBody=(cohortId:string)=>({safeParse:(value:unknown)=>{const fields={...(value as object)};return cohortStartParamsSchema.safeParse({...fields,cohortId:'cohortId' in fields?undefined:cohortId});}});
 const exportSourceSchema={safeParse:(value:unknown)=>{const campaign=campaignExportSchema.omit({out:true}).safeParse(value);return campaign.success?campaign:cohortExportSchema.omit({out:true}).safeParse(value);}};
 // The browser names a run or a resume, never the repository (the service adds the project's path) or a spec surface, which Duke does not offer (D8). Run and resume params are refined, so they cannot be omitted; the placeholder repository passes the contract check and the service replaces it.
 const autonomyStartBody={safeParse:(value:unknown)=>{const fields={...(value as object)} as Record<string,unknown>;if('specSurface' in fields)return {success:false,error:{issues:[{path:['specSurface'],message:'is not accepted by Duke.'}]}};return ('sessionId' in fields?autonomyResumeParamsSchema:autonomyRunParamsSchema).safeParse({...fields,repo:'/'});}};
 // The Notion page is a URL or ID that Mentat parses. Duke bounds it, because it is saved on the project.
 const claimsPageSchema={safeParse:(value:unknown)=>{const page=typeof value==='object'&&value!==null&&Object.keys(value).length===1?(value as {page?:unknown}).page:undefined;return typeof page==='string'&&page.length>0&&page.length<=2048?{success:true,data:{page}}:{success:false,error:{issues:[{path:['page'],message:'must be a Notion page URL or ID of at most 2048 characters.'}]}};}};
 // Duke shows six records tabs. Decisions stay out of Duke, so they are not confused with journal decisions (D10).
 const autonomyTabs=['requirements','claims','jobs','findings','evidence','inventory'];
 // An export is tarred once into dataDir/exports and served from downloads.
 const publishExport=async(exportId:string,path:string)=>{const file=join(config.dataDir,'exports',exportId+'.tar');await exec('/usr/bin/tar',['-cf',file,'-C',path,'.'],{timeout:30000});downloads.set(exportId,file);return `/api/v1/downloads/${exportId}`;};
 app.use('*',async(c,next)=>{
  c.header('X-Content-Type-Options','nosniff'); c.header('Referrer-Policy','no-referrer');
  c.header('Content-Security-Policy',"default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'");
  if(closed) return c.json({error:'Duke is shutting down.'},503);
  if(c.req.header('host')!==config.host) return c.json({error:'Unrecognized local Host.'},403);
  const origin=c.req.header('origin'), mutation=!['GET','HEAD'].includes(c.req.method);
  if(origin && origin!==config.origin) return c.json({error:'Cross-origin requests are forbidden.'},403);
  if(mutation && origin!==config.origin) return c.json({error:'An exact same-origin request is required.'},403);
  if(Number(c.req.header('content-length') || 0)>65536) return c.json({error:'Request exceeds 64 KiB.'},413);
  if(c.req.path.startsWith('/api/') && c.req.path!=='/api/v1/session' && c.req.path!=='/api/v1/launch') {
   const s=authenticate(c);
   if(!s) return c.json({error:'Not signed in.'},401);
   if(mutation&&!secretEqual(s.csrf,c.req.header('x-csrf-token'))) return c.json({error:'Invalid CSRF token.'},403);
   c.header('Cache-Control','no-store');
  }
  await next();
 });
 // A request Mentat never received can be retried, so it is 503; a Mentat refusal is 409.
app.onError((e,c)=>c.json({error:e.message || 'The local operation failed.'},(e instanceof ServiceError?e.status:e instanceof MentatNotSent?503:e instanceof MentatError?(e.code==='not_found'?404:409):500) as 400));
 // Path IDs are checked before they reach Mentat, as operation IDs are.
 const workspaceParam=(c:any)=>{const workspaceId=c.req.param('id');if(!workspaceIdParamsSchema.safeParse({workspaceId}).success)throw new ServiceError('Provide a workspace ID.');return workspaceId as string;};
 const auditParam=(c:any)=>{const auditId=c.req.param('id');if(!auditIdParamsSchema.safeParse({auditId}).success)throw new ServiceError('Provide an audit ID.');return auditId as string;};
 const cohortParam=(c:any)=>{const cohortId=c.req.param('id');if(!cohortIdParamsSchema.safeParse({cohortId}).success)throw new ServiceError('Provide a cohort ID.');return cohortId as string;};
 const autonomyRunParam=(c:any)=>{const runId=c.req.param('id');if(!autonomyRunIdParamsSchema.safeParse({runId}).success)throw new ServiceError('Provide a run ID.');return runId as string;};
 const proofParam=(c:any)=>{const campaignId=c.req.param('campaignId');if(!proofGetParamsSchema.safeParse({campaignId}).success)throw new ServiceError('Provide a campaign ID.');return campaignId as string;};
 const sessionParam=(c:any)=>{const sessionId=c.req.param('sid');if(!/^[a-f0-9]{32}$/.test(sessionId))throw new ServiceError('Provide a session ID.');return sessionId as string;};
 async function body<T>(c:any,schema:{safeParse(v:unknown):any}):Promise<T> {
  const raw=await c.req.text(); if(Buffer.byteLength(raw)>65536) throw new ServiceError('Request exceeds 64 KiB.',413);
  let value; try{value=JSON.parse(raw);}catch{throw new ServiceError('Provide a JSON request body.');}
  const result=schema.safeParse(value); if(!result.success) throw new ServiceError(result.error.issues.map((i:any)=>`${i.path.join('.') || 'input'}: ${i.message}`).join('; ')); return result.data;
 }
 // The nonce comes from the launch socket and is single use; a malformed body is simply an unknown nonce.
 app.post('/api/v1/launch',async c=>{const value=await c.req.json().catch(()=>null), session=sessions.exchange(typeof value?.nonce==='string'?value.nonce:'');if(!session)return c.json({error:'This sign-in link expired. Click Duke in the Dock again.'},401);setCookie(c,'duke_session',session.id,COOKIE);return c.json({csrfToken:session.csrf});});
 app.get('/api/v1/session',c=>{const s=authenticate(c);return s?c.json({csrfToken:s.csrf}):c.json({error:'Not signed in.'},401);});
 app.get('/api/v1/state',async c=>c.json(await service.snapshot({projectId:c.req.query('projectId'),taskId:c.req.query('taskId')})));
 app.get('/api/v1/needs',async c=>c.json(await service.needs()));
 app.get('/api/v1/events',c=>{
  let unsubscribe:(()=>void)|undefined, unsubscribeRun:(()=>void)|undefined, interval:ReturnType<typeof setInterval>|undefined;
  let closeStream=()=>{};
  const cleanup=()=>{unsubscribe?.();unsubscribeRun?.();if(interval)clearInterval(interval);eventStreams.delete(closeStream);c.req.raw.signal.removeEventListener('abort',closeStream);};
  const stream=new ReadableStream({start(controller){
   closeStream=()=>{cleanup();try{controller.close();}catch{}};
   eventStreams.add(closeStream);
   const send=(frame:string)=>{try{controller.enqueue(new TextEncoder().encode(frame));}catch{closeStream();}};
   unsubscribe=service.subscribe(revision=>send(`id: ${revision}\ndata: ${JSON.stringify({revision})}\n\n`));
   // Named events: the browser refetches the audit, its log or the queue.
   unsubscribeRun=service.subscribeRun((name,params)=>send(`event: ${name}\ndata: ${JSON.stringify(params)}\n\n`));
   interval=setInterval(()=>send(': heartbeat\n\n'),20000);
   c.req.raw.signal.addEventListener('abort',closeStream,{once:true});
   if(c.req.raw.signal.aborted)closeStream();
  },cancel:cleanup});
  return new Response(stream,{headers:{'Content-Type':'text/event-stream','Cache-Control':'no-store','X-Accel-Buffering':'no'}});
 });
 app.post('/api/v1/projects',async c=>{const input=await body<{path:string}>(c,createProjectSchema);return c.json(await service.addProject(input.path),201);});
 app.post('/api/v1/demo',async c=>c.json(await service.demo(),201));
 app.get('/api/v1/projects/:id/readiness',async c=>c.json(await service.projectReadiness(c.req.param('id'))));
 app.get('/api/v1/system',async c=>c.json(await service.system()));
 app.post('/api/v1/runner/start',async c=>{const input=c.req.header('content-type')?.includes('application/json')?await body<{recreate?:boolean}>(c,runnerStartSchema):{};return c.json(await service.startRunner(input.recreate===true),202);});
 app.post('/api/v1/runner/stop',async c=>c.json(await service.stopRunner()));
 app.post('/api/v1/projects/:id/image',async c=>c.json(await service.buildImage(c.req.param('id')),202));
 const operationParam=(c:any)=>{const id=c.req.param('id');if(!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id))throw new ServiceError('Provide an operation ID.');return id as string;};
 app.get('/api/v1/operations/:id',async c=>c.json(await service.operation(operationParam(c))));
 app.post('/api/v1/operations/:id/cancel',async c=>c.json(await service.cancelProof(operationParam(c))));
 app.post('/api/v1/projects/:id/baseline',async c=>{
  const id=c.req.param('id'), raw=await c.req.text();
  if(Buffer.byteLength(raw)>65536)throw new ServiceError('Request exceeds 64 KiB.',413);
  if(!raw)return c.json(await service.baseline(id),201);
  let value:unknown;
  try{value=JSON.parse(raw);}catch{throw new ServiceError('Provide a JSON request body.');}
  const parsed=baselineScopeSchema.safeParse(value);
  if(!parsed.success)throw new ServiceError('Provide a valid baseline scope.');
  return c.json(await service.baseline(id,parsed.data),201);
 });
 app.post('/api/v1/tasks',async c=>c.json(await service.createTask(await body(c,createTaskSchema)),201));
 app.get('/api/v1/projects/:id/requirements',async c=>c.json(await service.requirements(c.req.param('id'),c.req.query('base'))));
 app.get('/api/v1/projects/:id/contract/changes',async c=>c.json(await service.contractChanges(c.req.param('id'))));
 app.get('/api/v1/projects/:id/openspec',async c=>c.json(await service.openspecDraft(c.req.param('id'))));
 app.get('/api/v1/tasks/:id/evidence',async c=>c.json(await service.evidence(c.req.param('id'))));
 app.get('/api/v1/tasks/:id/log',async c=>{const raw=c.req.query('limit');if(raw !== undefined && (!/^[1-9][0-9]*$/.test(raw) || !Number.isSafeInteger(Number(raw)))) throw new ServiceError('Provide a valid page limit.');return c.json(await service.logPage(c.req.param('id'),c.req.query('before'),raw === undefined ? undefined : Number(raw)));});
 app.get('/api/v1/tasks/:id/changes',async c=>c.json(await service.changes(c.req.param('id'),c.req.query('revision'))));
 app.get('/api/v1/tasks/:id',async c=>{const view=c.req.query('view');if(view !== undefined && view !== 'summary' && view !== 'history') throw new ServiceError('Provide a valid task view.');return c.json(await service.detail(c.req.param('id'),view));});
 app.post('/api/v1/tasks/:id/message',async c=>{const input=await body<{text:string}>(c,messageSchema);return c.json(await service.message(c.req.param('id'),input.text));});
 app.post('/api/v1/tasks/:id/interrupt',async c=>{const input=c.req.header('content-type')?.includes('application/json')?await body<Parameters<typeof service.interrupt>[1]>(c,interruptSchema):{};return c.json(await service.interrupt(c.req.param('id'),input));});
 app.post('/api/v1/tasks/:id/recover',async c=>{const raw=await c.req.json().catch(()=>({}));return c.json(await service.recover(c.req.param('id'),raw.confirmedStopped===true));});
 app.post('/api/v1/tasks/:id/archive',c=>c.json(service.archive(c.req.param('id'))));
 app.post('/api/v1/tasks/:id/cleanup',async c=>c.json(await service.cleanup(c.req.param('id'))));
 app.post('/api/v1/tasks/:id/verify',async c=>{const input=c.req.header('content-type')?.includes('application/json')?await body<{proofCampaigns?:string[]}>(c,verificationStartParamsSchema.pick({proofCampaigns:true})):{};return c.json(await service.verify(c.req.param('id'),false,input.proofCampaigns));});
 app.post('/api/v1/tasks/:id/requests/:requestId',async c=>{const input=await body<{decision:'approved'|'declined';answers?:Record<string,string>}>(c,requestDecisionSchema);return c.json(await service.respond(c.req.param('id'),c.req.param('requestId'),input.decision,input.answers));});
 app.patch('/api/v1/settings',async c=>c.json(service.updateSettings(await body(c,settingsSchema))));
 app.post('/api/v1/decisions/prepare',async c=>c.json(await service.prepareDecision(await body<DecisionPrepareInput>(c,decisionPrepareSchema))));
 app.post('/api/v1/decisions/commit',async c=>{const input=await body<{requestId:string;token:string}>(c,decisionCommitSchema);return c.json(await service.commitDecision(input.requestId,input.token));});
 app.post('/api/v1/decisions/reconcile',async c=>{const input=await body<{requestId:string}>(c,decisionReconcileSchema);return c.json(await service.reconcileDecision(input.requestId));});
 app.post('/api/v1/tasks/:id/export',async c=>{const result=await service.exportTaskEvidence(c.req.param('id'));return c.json({downloadUrl:await publishExport(result.exportId,result.path),verify:result.verify});});
 app.get('/api/v1/downloads/:id',async c=>{const file=downloads.get(c.req.param('id'));if(!file)return c.json({error:'Export not found. Prepare it again.'},404);return new Response(await readFile(file),{headers:{'Content-Type':'application/x-tar','Content-Disposition':`attachment; filename="hypertrial-evidence-${c.req.param('id')}.tar"`,'X-Content-Type-Options':'nosniff'}});});
 app.get('/api/v1/tasks/:id/evidence/inspect',async c=>{const run=c.req.query('run');if(!run||!/^[a-f0-9]{32}$/.test(run))throw new ServiceError('Provide a saved run ID.');return c.json(await service.inspectEvidence(c.req.param('id'),run));});
 app.get('/api/v1/tasks/:id/evidence/compare',async c=>{const before=c.req.query('before'),after=c.req.query('after');if(!before||!after||!/^[a-f0-9]{32}$/.test(before)||!/^[a-f0-9]{32}$/.test(after))throw new ServiceError('Provide saved run IDs.');return c.json(await service.compareEvidence(c.req.param('id'),before,after));});
 app.get('/api/v1/tasks/:id/evidence/diff',async c=>{const before=c.req.query('before'),after=c.req.query('after');if(!before||!after||!/^[a-f0-9]{32}$/.test(before)||!/^[a-f0-9]{32}$/.test(after))throw new ServiceError('Provide saved run IDs.');return c.json(await service.evidenceDiff(c.req.param('id'),before,after));});
 app.post('/api/v1/projects/:id/workspace',async c=>c.json(await service.createWorkspace(c.req.param('id'),(await body<{template:Parameters<typeof service.createWorkspace>[1]}>(c,workspaceCreateParamsSchema.pick({template:true}))).template),202));
 app.get('/api/v1/projects/:id/workspace',async c=>c.json(await service.listWorkspaces(c.req.param('id'))));
 app.get('/api/v1/workspaces/:id/scope',async c=>c.json(await service.getWorkspaceScope(workspaceParam(c))));
 app.post('/api/v1/workspaces/:id/scope',async c=>c.json(await service.saveScope(workspaceParam(c),await body<Parameters<typeof service.saveScope>[1]>(c,scopeSaveParamsSchema.omit({workspaceId:true})))));
 // M12 Claims Spec. Render is read-only on the committed base; check and publish start a claims operation and return 202.
 app.get('/api/v1/projects/:id/claims',async c=>c.json(await service.claimsRender(c.req.param('id'))));
 app.post('/api/v1/projects/:id/claims/check',async c=>c.json(await service.startClaims('claims.check',c.req.param('id'),(await body<{page:string}>(c,claimsPageSchema)).page),202));
 app.post('/api/v1/projects/:id/claims/publish',async c=>c.json(await service.startClaims('claims.publish',c.req.param('id'),(await body<{page:string}>(c,claimsPageSchema)).page),202));
 app.post('/api/v1/workspaces/:id/scope/draft',async c=>c.json(await service.scopeDraft(workspaceParam(c)),202));
 app.post('/api/v1/workspaces/:id/scope/dry-run',async c=>c.json(await service.scopeDryRun(workspaceParam(c)),202));
 app.get('/api/v1/workspaces/:id/audits',async c=>c.json(await service.listAudits(workspaceParam(c))));
 app.post('/api/v1/audits',async c=>c.json(await service.startAudit(await body<Parameters<typeof service.startAudit>[0]>(c,auditStartParamsSchema)),202));
 // The log is paged by byte offset; without `after` the tail is returned. Offsets past 2^53 are not valid JavaScript numbers.
 app.get('/api/v1/audits/:id/log',async c=>{const raw=c.req.query('after');if(raw!==undefined&&(!/^(0|[1-9][0-9]{0,15})$/.test(raw)||!Number.isSafeInteger(Number(raw))))throw new ServiceError('Provide a valid log offset.');return c.json(await service.auditLog(auditParam(c),raw===undefined?undefined:Number(raw)));});
 app.get('/api/v1/queue',async c=>c.json(await service.listQueue()));
 app.put('/api/v1/settings/api-key',async c=>c.json(await service.setApiKey((await body<{key:string}>(c,setApiKeyParamsSchema)).key)));
 app.delete('/api/v1/settings/api-key',async c=>c.json(await service.clearApiKey()));
 app.put('/api/v1/settings/notion-token',async c=>c.json(await service.setNotionToken((await body<{token:string}>(c,setNotionTokenParamsSchema)).token)));
 app.delete('/api/v1/settings/notion-token',async c=>c.json(await service.clearNotionToken()));
 app.post('/api/v1/settings/claude-sign-in',async c=>c.json(await service.claudeSignIn(),202));
app.post('/api/v1/settings/claude-check',c=>c.json(service.recheckClaude(),202));
 app.get('/api/v1/audits/:id',async c=>c.json(await service.getAudit(auditParam(c))));
 app.post('/api/v1/audits/:id/cancel',async c=>c.json(await service.cancelAudit(auditParam(c))));
 app.post('/api/v1/audits/:id/again',async c=>c.json(await service.runAgain(auditParam(c),await body<Parameters<typeof service.runAgain>[1]>(c,runAgainSchema)),202));
 app.get('/api/v1/audits/:id/result',async c=>c.json(await service.getAuditResult(auditParam(c))));
 app.get('/api/v1/campaigns/:id',async c=>{const campaignId=c.req.param('id');if(!campaignGetParamsSchema.safeParse({campaignId}).success)throw new ServiceError('Provide a campaign ID.');return c.json(await service.getCampaign(campaignId));});
 app.get('/api/v1/workspaces/:id/cohorts',async c=>c.json(await service.listCohorts(workspaceParam(c))));
 app.post('/api/v1/cohorts',async c=>c.json(await service.importCohort(await body(c,cohortImportParamsSchema)),201));
 app.get('/api/v1/cohorts/:id',async c=>c.json(await service.getCohort(cohortParam(c))));
 app.post('/api/v1/cohorts/:id/start',async c=>{const cohortId=cohortParam(c);return c.json(await service.startCohort(cohortId,await body<Parameters<typeof service.startCohort>[1]>(c,cohortStartBody(cohortId))),202);});
 app.post('/api/v1/exports',async c=>{const result=await service.exportEvidence(await body<Parameters<typeof service.exportEvidence>[0]>(c,exportSourceSchema));return c.json({downloadUrl:await publishExport(result.exportId,result.path),verify:result.verify},201);});
 // M11 Lean proofs. The browser names a revision, targets and a submission folder; Duke supplies the repository, base and task folder.
 app.post('/api/v1/proof/image',async c=>c.json(await service.buildLeanImage(),202));
 app.get('/api/v1/projects/:id/proofs',async c=>{const revision=c.req.query('revision');if(revision!==undefined&&!proofListParamsSchema.pick({revision:true}).safeParse({revision}).success)throw new ServiceError('Provide a valid revision.');return c.json(await service.listProofs(c.req.param('id'),revision));});
 app.post('/api/v1/projects/:id/proofs',async c=>c.json(await service.prepareProof(c.req.param('id'),await body<Parameters<typeof service.prepareProof>[1]>(c,proofPrepareParamsSchema.pick({revision:true,targets:true}))),202));
 app.get('/api/v1/proofs/:campaignId',async c=>c.json(await service.getProof(proofParam(c))));
 app.post('/api/v1/proofs/:campaignId/check',async c=>{const campaignId=proofParam(c);return c.json(await service.checkProof(campaignId,await body<Parameters<typeof service.checkProof>[1]>(c,proofCheckParamsSchema.pick({submission:true}))),202);});
 // M9 autonomy. The mutations are session- and CSRF-checked by the middleware above, like every /api route.
 app.get('/api/v1/projects/:id/autonomy',async c=>c.json(await service.listAutonomy(c.req.param('id'))));
 app.post('/api/v1/projects/:id/autonomy/init',async c=>{const input=c.req.header('content-type')?.includes('application/json')?await body<Parameters<typeof service.initAutonomy>[1]>(c,autonomyInitParamsSchema.omit({repo:true})):{};return c.json(await service.initAutonomy(c.req.param('id'),input));});
 app.post('/api/v1/projects/:id/autonomy/runs',async c=>c.json(await service.startAutonomy(c.req.param('id'),await body<Parameters<typeof service.startAutonomy>[1]>(c,autonomyStartBody)),202));
 app.get('/api/v1/autonomy/runs/:id',async c=>c.json(await service.getAutonomy(autonomyRunParam(c))));
 // The log is paged by byte offset, as the audit log is.
 app.get('/api/v1/autonomy/runs/:id/log',async c=>{const raw=c.req.query('after');if(raw!==undefined&&(!/^(0|[1-9][0-9]{0,15})$/.test(raw)||!Number.isSafeInteger(Number(raw))))throw new ServiceError('Provide a valid log offset.');return c.json(await service.autonomyLog(autonomyRunParam(c),raw===undefined?undefined:Number(raw)));});
 app.post('/api/v1/autonomy/runs/:id/cancel',async c=>c.json(await service.cancelAutonomy(autonomyRunParam(c))));
 app.get('/api/v1/projects/:id/autonomy/sessions/:sid',async c=>c.json(await service.getAutonomySession(c.req.param('id'),sessionParam(c))));
 app.get('/api/v1/projects/:id/autonomy/sessions/:sid/records',async c=>{const resource=c.req.query('resource') ?? '', rawOffset=c.req.query('offset') ?? '0', rawRevision=c.req.query('revision');const count=(raw:string)=>/^(0|[1-9][0-9]*)$/.test(raw) && Number.isSafeInteger(Number(raw));if(!autonomyTabs.includes(resource) || !count(rawOffset) || (rawRevision!==undefined && !count(rawRevision)))throw new ServiceError('Provide a valid records request.');return c.json(await service.autonomyRecords(c.req.param('id'),sessionParam(c),{resource,offset:Number(rawOffset),revision:rawRevision===undefined?undefined:Number(rawRevision)}));});
 app.post('/api/v1/projects/:id/autonomy/sessions/:sid/feedback',async c=>c.json(await service.autonomyFeedback(c.req.param('id'),sessionParam(c),await body<Parameters<typeof service.autonomyFeedback>[2]>(c,autonomyFeedbackParamsSchema.omit({repo:true,sessionId:true})))));
 app.all('/api/*',c=>c.json({error:'Unknown API operation.'},404));
 const dist=fileURLToPath(new URL('../../web/dist',import.meta.url));
 app.get('*',async c=>{
  let file=resolve(dist,'.'+c.req.path);if(!file.startsWith(resolve(dist)+sep)&&file!==resolve(dist))return c.text('Not found',404);
  try{if(!(await stat(file)).isFile())throw new Error('Not file');}catch{if(extname(c.req.path)&&!c.req.header('accept')?.includes('text/html'))return c.text('Not found',404);file=join(dist,'index.html');}
  try{const actual=await realpath(file);if(!actual.startsWith((await realpath(dist))+sep))return c.text('Not found',404);const mime:Record<string,string>={'.html':'text/html; charset=utf-8','.js':'text/javascript','.css':'text/css','.png':'image/png','.svg':'image/svg+xml','.woff2':'font/woff2','.ico':'image/x-icon'};return new Response(await readFile(actual),{headers:{'Content-Type':mime[extname(actual)] ?? 'application/octet-stream'}});}catch{return c.text('Build the browser app with pnpm build, then restart Duke.',503);}
 });
 return {app,service,sessions,close:()=>{if(closed)return;closed=true;for(const closeStream of eventStreams)closeStream();service.close();}};
}
