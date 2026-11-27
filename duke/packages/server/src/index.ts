import { serve } from '@hono/node-server';
import { Hono } from 'hono';
import { getCookie, setCookie } from 'hono/cookie';
import { randomBytes, timingSafeEqual } from 'node:crypto';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { readFile, realpath, stat } from 'node:fs/promises';
import { resolve, join, extname, sep } from 'node:path';
import { homedir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { createProjectSchema, baselineScopeSchema, createTaskSchema, interruptSchema, decisionSchema, reviewDecisionInputSchema, messageSchema, requestDecisionSchema, settingsSchema, verificationSchema, specGraphEnableSchema, specGraphFeedbackSchema } from '@hypertrial/contracts';
import { SpecGraphService } from './spec-graph.js';
import { MentatSessionMonitor, MENTAT_SNAPSHOT_RESET } from './mentat-session.js';
import type { MentatResource } from '@hypertrial/contracts';
import { CockpitService, ServiceError, type ServiceOptions } from './service.js';
const exec = promisify(execFile);
const secret = () => randomBytes(32).toString('base64url');
const equal = (a: string, b: string) => { const x=Buffer.from(a), y=Buffer.from(b); return x.length===y.length && timingSafeEqual(x,y); };
export interface Config extends ServiceOptions { origin:string; host:string; launchToken?:string; webDist?:string; mentatSessionFile?:string; localTrial?:boolean }
export function configFromEnv(): Config {
 const port=Number(process.env.PORT || 4310); if(!Number.isInteger(port)||port<1||port>65535) throw new Error('Invalid PORT');
 const origin=process.env.COCKPIT_ORIGIN || `http://127.0.0.1:${port}`, parsed=new URL(origin);
 if(parsed.protocol!=='http:'||parsed.hostname!=='127.0.0.1'||parsed.origin!==origin) throw new Error('COCKPIT_ORIGIN must be an exact loopback HTTP origin.');
 return {dataDir:resolve(process.env.COCKPIT_DATA_DIR || join(homedir(),'Library/Application Support/Hypertrial Cockpit')),origin,host:`127.0.0.1:${port}`,mentatBin:process.env.MENTAT_BIN || 'mentat',dockerContext:process.env.MENTAT_DOCKER_CONTEXT,mentatSessionFile:process.env.COCKPIT_MENTAT_SESSION_FILE,webDist:process.env.COCKPIT_WEB_DIST,localTrial:process.env.COCKPIT_LOCAL_TRIAL==='1'};
}
export function createApp(config: Config) {
 const service=new CockpitService(config), monitor=new MentatSessionMonitor(config.mentatSessionFile), app=new Hono(), specGraph=config.localTrial?new SpecGraphService(service,config.mentatBin):undefined; let launchToken=config.launchToken || secret(); const expires=Date.now()+120000;
 const sessions=new Map<string,{csrf:string;expires:number}>(), downloads=new Map<string,string>();
 const eventStreams=new Set<()=>void>(); let closed=false;
 app.use('*',async(c,next)=>{
  c.header('X-Content-Type-Options','nosniff'); c.header('Referrer-Policy','no-referrer');
  c.header('Content-Security-Policy',"default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'");
  if(closed) return c.json({error:'Cockpit is shutting down.'},503);
  if(c.req.header('host')!==config.host) return c.json({error:'Unrecognized local Host.'},403);
  const origin=c.req.header('origin'), mutation=!['GET','HEAD'].includes(c.req.method);
  if(origin && origin!==config.origin) return c.json({error:'Cross-origin requests are forbidden.'},403);
  if(mutation && origin!==config.origin) return c.json({error:'An exact same-origin request is required.'},403);
  if(Number(c.req.header('content-length') || 0)>65536) return c.json({error:'Request exceeds 64 KiB.'},413);
  if(c.req.path.startsWith('/api/') && c.req.path!=='/api/v1/session') {
   const id=getCookie(c,'cockpit_session'), s=id?sessions.get(id):undefined;
   if(!s||s.expires<Date.now()) return c.json({error:'Open Cockpit from the local launch link to authenticate.'},401);
   if(mutation&&!equal(c.req.header('x-csrf-token') || '',s.csrf)) return c.json({error:'Invalid CSRF token.'},403);
   c.header('Cache-Control','no-store');
  }
  await next();
 });
 app.onError((e,c)=>c.json({error:e.message || 'The local operation failed.'},(e instanceof ServiceError?e.status:500) as 400));
 async function body<T>(c:any,schema:{safeParse(v:unknown):any}):Promise<T> {
  const raw=await c.req.text(); if(Buffer.byteLength(raw)>65536) throw new ServiceError('Request exceeds 64 KiB.',413);
  let value; try{value=JSON.parse(raw);}catch{throw new ServiceError('Provide a JSON request body.');}
  const result=schema.safeParse(value); if(!result.success) throw new ServiceError(result.error.issues.map((i:any)=>`${i.path.join('.') || 'input'}: ${i.message}`).join('; ')); return result.data;
 }
 app.post('/api/v1/session',async c=>{const {token}=await body<{token:string}>(c,decisionSchema);if(!launchToken||Date.now()>expires||!equal(token,launchToken))return c.json({error:'Launch link expired or consumed. Restart Cockpit for a new link.'},401);launchToken='';const id=secret(),csrf=secret();sessions.set(id,{csrf,expires:Date.now()+86400000});setCookie(c,'cockpit_session',id,{httpOnly:true,sameSite:'Strict',path:'/',maxAge:86400});return c.json({csrfToken:csrf});});
 app.get('/api/v1/session',c=>{const id=getCookie(c,'cockpit_session'),s=id?sessions.get(id):undefined;return s&&s.expires>Date.now()?c.json({csrfToken:s.csrf}):c.json({error:'Open the local launch link to connect.'},401);});
 app.get('/api/v1/state',async c=>c.json({...await service.snapshot({projectId:c.req.query('projectId'),taskId:c.req.query('taskId')}),...(config.mentatSessionFile?{mentatSessionMonitoring:true as const}:{}),...(config.localTrial?{localSpecGraph:true as const}:{})}));
 app.get('/api/v1/mentat-session',async c=>c.json(await monitor.snapshot()));
 app.get('/api/v1/mentat-session/:resource',async c=>{const resource=c.req.param('resource'), snapshot=c.req.query('snapshot'), rawOffset=c.req.query('offset') ?? '0';if(!['jobs','findings','evidence'].includes(resource) || !snapshot || !/^(0|[1-9][0-9]*)$/.test(rawOffset) || !Number.isSafeInteger(Number(rawOffset))) return c.json({error:'Invalid Mentat page request.'},400);const page=await monitor.page(resource as MentatResource,snapshot,Number(rawOffset));return page==='unavailable'?c.json({error:'Mentat session monitoring is unavailable.'},503):page?c.json(page):c.json({error:MENTAT_SNAPSHOT_RESET},409);});
 app.get('/api/v1/events',c=>{
  let unsubscribe:(()=>void)|undefined, interval:ReturnType<typeof setInterval>|undefined;
  let closeStream=()=>{};
  const cleanup=()=>{unsubscribe?.();if(interval)clearInterval(interval);eventStreams.delete(closeStream);c.req.raw.signal.removeEventListener('abort',closeStream);};
  const stream=new ReadableStream({start(controller){
   closeStream=()=>{cleanup();try{controller.close();}catch{}};
   eventStreams.add(closeStream);
   const send=(revision:number)=>{try{controller.enqueue(new TextEncoder().encode(`id: ${revision}\ndata: ${JSON.stringify({revision})}\n\n`));}catch{closeStream();}};
   unsubscribe=service.subscribe(send);
   interval=setInterval(()=>{try{controller.enqueue(new TextEncoder().encode(': heartbeat\n\n'));}catch{closeStream();}},20000);
   c.req.raw.signal.addEventListener('abort',closeStream,{once:true});
   if(c.req.raw.signal.aborted)closeStream();
  },cancel:cleanup});
  return new Response(stream,{headers:{'Content-Type':'text/event-stream','Cache-Control':'no-store','X-Accel-Buffering':'no'}});
 });
 app.post('/api/v1/projects',async c=>{const input=await body<{path:string}>(c,createProjectSchema);return c.json(await service.addProject(input.path),201);});
 app.post('/api/v1/demo',async c=>c.json(await service.demo(),201));
 app.get('/api/v1/projects/:id/readiness',async c=>c.json(await service.projectReadiness(c.req.param('id'))));
 if(specGraph) {
  app.get('/api/v1/projects/:id/spec-graph',async c=>c.json(await specGraph.get(c.req.param('id'),c.req.query('base') ?? '')));
  app.post('/api/v1/projects/:id/spec-graph/enable',async c=>c.json(await specGraph.enable(c.req.param('id'),await body(c,specGraphEnableSchema))));
  app.post('/api/v1/projects/:id/spec-graph/feedback',async c=>c.json(await specGraph.feedback(c.req.param('id'),await body(c,specGraphFeedbackSchema))));
 }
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
 app.get('/api/v1/tasks/:id/evidence',async c=>c.json(await service.evidence(c.req.param('id'))));
 app.get('/api/v1/tasks/:id/log',async c=>{const raw=c.req.query('limit');if(raw !== undefined && (!/^[1-9][0-9]*$/.test(raw) || !Number.isSafeInteger(Number(raw)))) throw new ServiceError('Provide a valid page limit.');return c.json(await service.logPage(c.req.param('id'),c.req.query('before'),raw === undefined ? undefined : Number(raw)));});
 app.get('/api/v1/tasks/:id/changes',async c=>c.json(await service.changes(c.req.param('id'),c.req.query('revision'))));
 app.get('/api/v1/tasks/:id',async c=>{const view=c.req.query('view');if(view !== undefined && view !== 'summary' && view !== 'history') throw new ServiceError('Provide a valid task view.');return c.json(await service.detail(c.req.param('id'),view));});
 app.post('/api/v1/tasks/:id/message',async c=>{const input=await body<{text:string}>(c,messageSchema);return c.json(await service.message(c.req.param('id'),input.text));});
 app.post('/api/v1/tasks/:id/interrupt',async c=>{const input=c.req.header('content-type')?.includes('application/json')?await body<Parameters<typeof service.interrupt>[1]>(c,interruptSchema):{};return c.json(await service.interrupt(c.req.param('id'),input));});
 app.post('/api/v1/tasks/:id/recover',async c=>{const raw=await c.req.json().catch(()=>({}));return c.json(await service.recover(c.req.param('id'),raw.confirmedStopped===true));});
 app.post('/api/v1/tasks/:id/archive',c=>c.json(service.archive(c.req.param('id'))));
 app.post('/api/v1/tasks/:id/cleanup',async c=>c.json(await service.cleanup(c.req.param('id'))));
 app.post('/api/v1/tasks/:id/verify',async c=>{const input=c.req.header('content-type')?.includes('application/json')?await body<{hostConsent?:boolean;revision?:string}>(c,verificationSchema):{};return c.json(await service.verify(c.req.param('id'),input.hostConsent===true,input.revision));});
 app.post('/api/v1/tasks/:id/requests/:requestId',async c=>{const input=await body<{decision:'approved'|'declined';answers?:Record<string,string>}>(c,requestDecisionSchema);return c.json(await service.respond(c.req.param('id'),c.req.param('requestId'),input.decision,input.answers));});
 app.patch('/api/v1/settings',async c=>c.json(service.updateSettings(await body(c,settingsSchema))));
 app.post('/api/v1/projects/:id/approval/prepare',async c=>c.json(await service.prepare('approval',c.req.param('id'))));
 app.post('/api/v1/projects/:id/approval',async c=>{const input=await body<{token:string}>(c,decisionSchema);return c.json(await service.decide('approval',c.req.param('id'),input.token));});
 app.post('/api/v1/tasks/:id/review-decision/prepare',async c=>{const input=await body<{action:'reject'|'defer'|'resume';reason?:string}>(c,reviewDecisionInputSchema);return c.json(await service.prepareReviewDecision(c.req.param('id'),input.action,input.reason));});
 app.post('/api/v1/tasks/:id/review-decision',async c=>{const input=await body<{token:string}>(c,decisionSchema);return c.json(await service.commitReviewDecision(c.req.param('id'),input.token));});
 app.post('/api/v1/tasks/:id/review-decision/:requestId/reconcile',async c=>c.json(await service.reconcileReviewDecision(c.req.param('id'),c.req.param('requestId'))));
 app.post('/api/v1/tasks/:id/accept/prepare',async c=>c.json(await service.prepare('acceptance',c.req.param('id'))));
 app.post('/api/v1/tasks/:id/accept',async c=>{const input=await body<{token:string}>(c,decisionSchema);return c.json(await service.decide('acceptance',c.req.param('id'),input.token));});
 app.post('/api/v1/tasks/:id/export',async c=>{const result=await service.export(c.req.param('id'));const file=join(config.dataDir,'exports',result.exportId+'.tar');await exec('/usr/bin/tar',['-cf',file,'-C',result.path,'.'],{timeout:30000});downloads.set(result.exportId,file);return c.json({downloadUrl:`/api/v1/downloads/${result.exportId}`});});
 app.get('/api/v1/downloads/:id',async c=>{const file=downloads.get(c.req.param('id'));if(!file)return c.json({error:'Export not found. Prepare it again.'},404);return new Response(await readFile(file),{headers:{'Content-Type':'application/x-tar','Content-Disposition':`attachment; filename="hypertrial-evidence-${c.req.param('id')}.tar"`,'X-Content-Type-Options':'nosniff'}});});
 app.get('/api/v1/tasks/:id/evidence/inspect',async c=>{const run=c.req.query('run');if(!run||!/^[a-f0-9]{32}$/.test(run))throw new ServiceError('Provide a saved run ID.');return c.json(await service.inspectEvidence(c.req.param('id'),run));});
 app.get('/api/v1/tasks/:id/evidence/compare',async c=>{const before=c.req.query('before'),after=c.req.query('after');if(!before||!after||!/^[a-f0-9]{32}$/.test(before)||!/^[a-f0-9]{32}$/.test(after))throw new ServiceError('Provide saved run IDs.');return c.json(await service.compareEvidence(c.req.param('id'),before,after));});
 app.get('/api/v1/tasks/:id/evidence/diff',async c=>{const before=c.req.query('before'),after=c.req.query('after');if(!before||!after||!/^[a-f0-9]{32}$/.test(before)||!/^[a-f0-9]{32}$/.test(after))throw new ServiceError('Provide saved run IDs.');return c.json(await service.evidenceDiff(c.req.param('id'),before,after));});
 app.get('/api/v1/tasks/:id/compare',async c=>{const before=c.req.query('run'), after=c.req.query('against');if(!before||!/^[a-f0-9]{32}$/.test(before)||(after!==undefined&&!/^[a-f0-9]{32}$/.test(after)))throw new ServiceError('Provide saved run IDs.');return c.json(await service.compare(c.req.param('id'),before,after));});
 app.all('/api/*',c=>c.json({error:'Unknown API operation.'},404));
 const dist=config.webDist ?? fileURLToPath(new URL('../../web/dist',import.meta.url));
 app.get('*',async c=>{
  let file=resolve(dist,'.'+c.req.path);if(!file.startsWith(resolve(dist)+sep)&&file!==resolve(dist))return c.text('Not found',404);
  try{if(!(await stat(file)).isFile())throw new Error('Not file');}catch{if(extname(c.req.path)&&!c.req.header('accept')?.includes('text/html'))return c.text('Not found',404);file=join(dist,'index.html');}
  try{const actual=await realpath(file);if(!actual.startsWith((await realpath(dist))+sep))return c.text('Not found',404);const mime:Record<string,string>={'.html':'text/html; charset=utf-8','.js':'text/javascript','.css':'text/css','.png':'image/png','.svg':'image/svg+xml','.woff2':'font/woff2','.ico':'image/x-icon'};return new Response(await readFile(actual),{headers:{'Content-Type':mime[extname(actual)] ?? 'application/octet-stream'}});}catch{return c.text('Build the browser app with pnpm build, then restart Cockpit.',503);}
 });
 return {app,service,launchToken,close:()=>{if(closed)return;closed=true;for(const closeStream of eventStreams)closeStream();specGraph?.close();service.close();}};
}
if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
 void (async()=>{
  const config=configFromEnv(),instance=createApp(config); let server: ReturnType<typeof serve> | undefined, stopped=false;
  const stop=()=>{if(stopped)return;stopped=true;instance.close();server?.close();};process.on('SIGINT',stop);process.on('SIGTERM',stop);
  try {
   const repo=process.env.COCKPIT_OPEN_REPO;
   if(repo && !repo.startsWith('/')) throw new Error('COCKPIT_OPEN_REPO must be an absolute path.');
   const project=repo?await instance.service.addProject(repo):undefined;
   if(stopped) return;
   const url=`${config.origin}${project?`/projects/${encodeURIComponent(project.id)}?view=contract`: '/'}#token=${instance.launchToken}`;
   server=serve({fetch:instance.app.fetch,hostname:'127.0.0.1',port:Number(process.env.PORT || 4310)},()=>{
    if(stopped) return;
    if(!project) { console.log(`Cockpit launch: ${url}`); return; }
    void exec('/usr/bin/open',[url],{timeout:10000}).catch(()=>console.log(`Cockpit launch: ${url}`));
   });
   server.on('error',error=>{stop();console.error(`Cockpit startup failed: ${error.message}`);process.exitCode=1;});
  } catch(error) { stop();console.error(`Cockpit startup failed: ${(error as Error).message}`);process.exitCode=1; }
 })();
}
