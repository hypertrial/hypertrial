import { Hono, type Context } from 'hono';
import { getCookie, setCookie } from 'hono/cookie';
import { readFile, realpath, stat } from 'node:fs/promises';
import { resolve, join, extname, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { reportQuerySchema, evidenceQuerySchema, sourceQuerySchema, reviewProgressQuerySchema, reviewProgressPatchSchema, auditIdSchema, budgetWireSchema, imageBuildSchema, casEditSchema, chatMessageSchema, treeQuerySchema, casQuerySchema, commitDecisionSchema, createAuditSchema, createProjectSchema, digestSchema, renameProjectSchema, inventoryQuerySchema, prepareDecisionSchema, runnerStartSchema, settingsSchema, setApiKeyParamsSchema, type AuditBudget, type CasEditInput, type CommitDecisionInput, type CreateAuditInput, type PrepareDecisionInput } from '@hypertrial/contracts';
import { DukeService, ServiceError, type ServiceOptions } from './service.js';
import type { ProofTemplate } from '@hypertrial/contracts';
import { CoreError, CoreNotSent } from './bridge.js';
import { Sessions, secretEqual } from './auth.js';
// The cookie's Max-Age matches the 12 h idle window in auth.ts.
const COOKIE = { httpOnly: true, sameSite: 'Strict', path: '/', maxAge: 43200 } as const;
export interface Config extends ServiceOptions { origin:string; host:string }
export function createApp(config: Config) {
 const service=new DukeService(config), app=new Hono(), sessions=new Sessions();
 const eventStreams=new Set<()=>void>(); let closed=false, closing:Promise<void>|undefined;
 // Slides the idle expiry and re-sets the cookie when auth.ts asks, at most once a minute.
 const authenticate=(c:Context)=>{const id=getCookie(c,'duke_session'), touched=id?sessions.touch(id):undefined; if(touched?.renewCookie) setCookie(c,'duke_session',id!,COOKIE); return touched;};
 app.use('*',async(c,next)=>{
  c.header('X-Content-Type-Options','nosniff'); c.header('Referrer-Policy','no-referrer');
  c.header('Content-Security-Policy',"default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'");
  if(closed) return c.json({error:'Duke is shutting down.'},503);
  if(c.req.header('host')!==config.host) return c.json({error:'Unrecognized local Host.'},403);
  const origin=c.req.header('origin'), mutation=!['GET','HEAD'].includes(c.req.method);
  if(origin && origin!==config.origin) return c.json({error:'Cross-origin requests are forbidden.'},403);
  if(mutation && origin!==config.origin) return c.json({error:'An exact same-origin request is required.'},403);
  if(c.req.path.startsWith('/api/') && c.req.path!=='/api/v1/session' && c.req.path!=='/api/v1/launch') {
   const s=authenticate(c);
   if(!s) return c.json({error:'Not signed in.'},401);
   if(mutation&&!secretEqual(s.csrf,c.req.header('x-csrf-token'))) return c.json({error:'Invalid CSRF token.'},403);
   c.header('Cache-Control','no-store');
  }
  await next();
 });
 // Hypertrial's refusals keep their meaning. Other failures get a generic message, since their text can name host paths.
 // Conflict and not_found keep Hypertrial's wording, which names the thing that conflicts or is missing. Other refusals get Duke's own sentence.
 const coreStatus=new Map([['conflict',409],['stale',409],['invalid_request',400],['not_found',404],['too_large',413],['unsupported',400]]);
 const coreCopy:Record<string,string>={stale:'This specification changed. Reload it and review it again.',invalid_request:'Duke could not accept that request. Check the entries and try again.',too_large:'That is too large for Hypertrial to take.',unsupported:'Hypertrial cannot do that yet.'};
 app.onError((e,c)=>{
  if(e instanceof ServiceError) return c.json({error:e.message},e.status as 400);
  // A request Hypertrial never received can be retried, so it is 503.
  if(e instanceof CoreNotSent) return c.json({error:'Hypertrial is not available. Try again in a moment.'},503);
  const status=e instanceof CoreError?coreStatus.get(e.code):undefined;
  if(status&&e instanceof CoreError) return c.json({error:coreCopy[e.code]??e.message},status as 400);
  console.error(e);
  return c.json({error:'The local operation failed.'},500);
 });
 // The one reader for request bodies: it stops at 64 KiB without buffering the rest, whether or not Content-Length is sent.
 async function readText(c:Context):Promise<string> {
  const reader=c.req.raw.body?.getReader(); if(!reader) return '';
  const chunks:Uint8Array[]=[]; let size=0;
  for(;;){const {done,value}=await reader.read(); if(done) break; size+=value.byteLength; if(size>65536){await reader.cancel(); throw new ServiceError('Request exceeds 64 KiB.',413);} chunks.push(value);}
  return Buffer.concat(chunks).toString('utf8');
 }
 async function body<T>(c:Context,schema:{safeParse(v:unknown):any}):Promise<T> {
  const raw=await readText(c);
  let value; try{value=JSON.parse(raw);}catch{throw new ServiceError('Provide a JSON request body.');}
  return check<T>(schema,value);
 }
 // Bodies, queries and path values are checked by the same schemas; a refusal names the field.
 function check<T>(schema:{safeParse(v:unknown):any},value:unknown):T {
  const result=schema.safeParse(value); if(!result.success) throw new ServiceError(result.error.issues.map((i:any)=>`${i.path.join('.') || 'input'}: ${i.message}`).join('; ')); return result.data;
 }
 const operationParam=(c:any)=>{const id=c.req.param('id');if(!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id))throw new ServiceError('Provide an operation ID.');return id as string;};
 // The nonce comes from the launch socket and is single use; a malformed body is simply an unknown nonce.
 app.post('/api/v1/launch',async c=>{const raw=await readText(c); let value:any=null; try{value=JSON.parse(raw);}catch{} const session=sessions.exchange(typeof value?.nonce==='string'?value.nonce:'');if(!session)return c.json({error:'This sign-in link expired. Click Duke in the Dock again.'},401);setCookie(c,'duke_session',session.id,COOKIE);return c.json({csrfToken:session.csrf});});
 app.get('/api/v1/session',c=>{const s=authenticate(c);return s?c.json({csrfToken:s.csrf}):c.json({error:'Not signed in.'},401);});
 app.get('/api/v1/state',async c=>c.json(await service.snapshot()));
 app.get('/api/v1/needs',async c=>c.json(await service.needs()));
 // A need is named by its ID, which is URL-encoded; dismissing it hides it until its audit changes.
 app.post('/api/v1/needs/:id/dismissal',async c=>{await service.dismissNeed(c.req.param('id'));return c.body(null,204);});
 app.delete('/api/v1/needs/:id/dismissal',c=>{service.restoreNeed(c.req.param('id'));return c.body(null,204);});
 // The one live stream: each message names the new revision, and the browser refetches what it shows.
 app.get('/api/v1/events',c=>{
  let unsubscribe:(()=>void)|undefined, unsubscribeAudit:(()=>void)|undefined, interval:ReturnType<typeof setInterval>|undefined;
  let closeStream=()=>{};
  const cleanup=()=>{unsubscribe?.();unsubscribeAudit?.();if(interval)clearInterval(interval);eventStreams.delete(closeStream);c.req.raw.signal.removeEventListener('abort',closeStream);};
  const stream=new ReadableStream({start(controller){
   closeStream=()=>{cleanup();try{controller.close();}catch{}};
   eventStreams.add(closeStream);
   const send=(frame:string)=>{try{controller.enqueue(new TextEncoder().encode(frame));}catch{closeStream();}};
   unsubscribe=service.subscribe(revision=>send(`id: ${revision}\ndata: ${JSON.stringify({revision})}\n\n`));
   unsubscribeAudit=service.subscribeAudit(event=>send(`event: audit\ndata: ${JSON.stringify(event)}\n\n`));
   interval=setInterval(()=>send(': heartbeat\n\n'),20000);
   c.req.raw.signal.addEventListener('abort',closeStream,{once:true});
   if(c.req.raw.signal.aborted)closeStream();
  },cancel:cleanup});
  return new Response(stream,{headers:{'Content-Type':'text/event-stream','Cache-Control':'no-store','X-Accel-Buffering':'no'}});
 });
 app.post('/api/v1/projects',async c=>c.json(await service.addProject((await body<{path:string}>(c,createProjectSchema)).path),201));
 app.delete('/api/v1/projects/:id',c=>{service.removeProject(c.req.param('id'));return c.body(null,204);});
 app.patch('/api/v1/projects/:id',async c=>c.json(service.renameProject(c.req.param('id'),(await body<{name:string}>(c,renameProjectSchema)).name)));
 app.get('/api/v1/system',async c=>c.json(await service.system()));
 app.post('/api/v1/runner/start',async c=>{const input=c.req.header('content-type')?.includes('application/json')?await body<{recreate?:boolean}>(c,runnerStartSchema):{};return c.json(await service.startRunner(input.recreate===true),202);});
 app.post('/api/v1/runner/stop',async c=>c.json(await service.stopRunner()));
 app.post('/api/v1/images',async c=>c.json(await service.buildImage((await body<{template:ProofTemplate}>(c,imageBuildSchema)).template),202));
 app.get('/api/v1/operations/:id',async c=>c.json(await service.operation(operationParam(c))));
 app.patch('/api/v1/settings',async c=>c.json(service.updateSettings(await body(c,settingsSchema))));
 app.put('/api/v1/settings/api-key',async c=>c.json(await service.setApiKey((await body<{key:string}>(c,setApiKeyParamsSchema)).key)));
 app.delete('/api/v1/settings/api-key',async c=>c.json(await service.clearApiKey()));
 // Audit routes pass each request to Hypertrial. Ids, digests and query values are checked here, so a malformed one never reaches it.
 const auditParam=(c:Context)=>{const id=c.req.param('auditId'); if(!auditIdSchema.safeParse(id).success) throw new ServiceError('Provide an audit ID.'); return id as string;};
 const digestParam=(c:Context)=>{const digest=c.req.param('digest'); if(!digestSchema.safeParse(digest).success) throw new ServiceError('Provide a digest of 64 lowercase hex characters.'); return digest as string;};
 app.get('/api/v1/projects/:id/refs',async c=>c.json(await service.refs(c.req.param('id'))));
 app.get('/api/v1/audits',async c=>c.json(await service.audits()));
 app.get('/api/v1/projects/:id/audits',async c=>c.json(await service.projectAudits(c.req.param('id'))));
 app.get('/api/v1/projects/:id/tree',async c=>c.json(await service.tree(c.req.param('id'),check<{revision:string}>(treeQuerySchema,c.req.query()).revision)));
 app.post('/api/v1/projects/:id/audits',async c=>c.json(await service.createAudit(c.req.param('id'),await body<CreateAuditInput>(c,createAuditSchema)),201));
 app.get('/api/v1/audits/:auditId',async c=>c.json(await service.audit(auditParam(c))));
 app.delete('/api/v1/audits/:auditId',async c=>{await service.deleteAudit(auditParam(c));return c.body(null,204);});
 app.get('/api/v1/audits/:auditId/report.html',async c=>c.html(await readFile(await service.reportPath(auditParam(c)),'utf8')));
 app.post('/api/v1/audits/:auditId/reveal',async c=>{await service.revealReport(auditParam(c));return c.body(null,204);});
 app.post('/api/v1/audits/:auditId/run',async c=>c.json(await service.runAudit(auditParam(c)),202));
 app.post('/api/v1/audits/:auditId/cancel',async c=>c.json(await service.cancelAudit(auditParam(c))));
 app.put('/api/v1/audits/:auditId/budget',async c=>c.json(await service.setAuditBudget(auditParam(c),await body<AuditBudget>(c,budgetWireSchema))));
 app.get('/api/v1/audits/:auditId/report-view',async c=>c.json(await service.reportView(auditParam(c),check(reportQuerySchema,c.req.query()))));
 app.get('/api/v1/audits/:auditId/evidence',async c=>c.json(await service.reportEvidence(auditParam(c),check(evidenceQuerySchema,c.req.query()))));
 app.post('/api/v1/audits/:auditId/replay',async c=>c.json(await service.reportReplay(auditParam(c),await body<{digest:string;run:string}>(c,evidenceQuerySchema))));
 app.get('/api/v1/audits/:auditId/source',async c=>c.json(await service.sourceExcerpt(auditParam(c),check(sourceQuerySchema,c.req.query()))));
 app.get('/api/v1/audits/:auditId/cas/history',async c=>c.json(await service.casHistory(auditParam(c))));
 app.get('/api/v1/audits/:auditId/progress',async c=>c.json(await service.auditProgress(auditParam(c))));
 app.get('/api/v1/audits/:auditId/review-progress',async c=>{const query=check<{kind:'cas'|'report';digest:string}>(reviewProgressQuerySchema,c.req.query());return c.json(await service.reviewProgress(auditParam(c),query.kind,query.digest));});
 app.patch('/api/v1/audits/:auditId/review-progress',async c=>{const query=check<{kind:'cas'|'report';digest:string}>(reviewProgressQuerySchema,c.req.query());return c.json(await service.updateReviewProgress(auditParam(c),query.kind,query.digest,await body(c,reviewProgressPatchSchema)));});
 app.get('/api/v1/audits/:auditId/inventory',async c=>{const id=auditParam(c);const query=check<{offset:number;limit:number}>(inventoryQuerySchema,c.req.query());return c.json(await service.inventory(id,query.offset,query.limit));});
 app.get('/api/v1/audits/:auditId/records/:digest',async c=>c.json(await service.record(auditParam(c),digestParam(c))));
 app.get('/api/v1/audits/:auditId/cas',async c=>c.json(await service.cas(auditParam(c),check<{digest?:string}>(casQuerySchema,c.req.query()).digest)));
 app.post('/api/v1/audits/:auditId/cas/edits',async c=>c.json(await service.editCas(auditParam(c),await body<CasEditInput>(c,casEditSchema))));
 app.post('/api/v1/audits/:auditId/decisions',async c=>c.json(await service.prepareDecision(auditParam(c),await body<PrepareDecisionInput>(c,prepareDecisionSchema))));
 app.post('/api/v1/audits/:auditId/chat',async c=>c.json(await service.chat(auditParam(c),(await body<{message:string}>(c,chatMessageSchema)).message)));
 app.get('/api/v1/audits/:auditId/chat',async c=>c.json(await service.chatHistory(auditParam(c))));
 app.post('/api/v1/decisions/commit',async c=>c.json(await service.commitDecision(await body<CommitDecisionInput>(c,commitDecisionSchema))));
 app.all('/api/*',c=>c.json({error:'Unknown API operation.'},404));
 const dist=fileURLToPath(new URL('../../web/dist',import.meta.url));
 app.get('*',async c=>{
  let file=resolve(dist,'.'+c.req.path);if(!file.startsWith(resolve(dist)+sep)&&file!==resolve(dist))return c.text('Not found',404);
  try{if(!(await stat(file)).isFile())throw new Error('Not file');}catch{if(extname(c.req.path)&&!c.req.header('accept')?.includes('text/html'))return c.text('Not found',404);file=join(dist,'index.html');}
  try{const actual=await realpath(file);if(!actual.startsWith((await realpath(dist))+sep))return c.text('Not found',404);const mime:Record<string,string>={'.html':'text/html; charset=utf-8','.js':'text/javascript','.css':'text/css','.png':'image/png','.svg':'image/svg+xml','.woff2':'font/woff2','.ico':'image/x-icon'};return new Response(await readFile(actual),{headers:{'Content-Type':mime[extname(actual)] ?? 'application/octet-stream'}});}catch{return c.text('Build the browser app with pnpm build, then restart Duke.',503);}
 });
 return {app,service,sessions,close:()=>{closed=true;return closing??=(async()=>{for(const closeStream of eventStreams)closeStream();await service.close();})();}};
}
