import { Hono, type Context } from 'hono';
import { getCookie, setCookie } from 'hono/cookie';
import { readFile, realpath, stat } from 'node:fs/promises';
import { resolve, join, extname, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createProjectSchema, runnerStartSchema, settingsSchema, setApiKeyParamsSchema } from '@hypertrial/contracts';
import { DukeService, ServiceError, type ServiceOptions } from './service.js';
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
 const coreStatus=new Map([['conflict',409],['invalid_request',400],['not_found',404],['too_large',413],['unsupported',400]]);
 app.onError((e,c)=>{
  if(e instanceof ServiceError) return c.json({error:e.message},e.status as 400);
  // A request Hypertrial never received can be retried, so it is 503.
  if(e instanceof CoreNotSent) return c.json({error:'Hypertrial is not available. Try again in a moment.'},503);
  const status=e instanceof CoreError?coreStatus.get(e.code):undefined;
  if(status) return c.json({error:e.message},status as 400);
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
  const result=schema.safeParse(value); if(!result.success) throw new ServiceError(result.error.issues.map((i:any)=>`${i.path.join('.') || 'input'}: ${i.message}`).join('; ')); return result.data;
 }
 const operationParam=(c:any)=>{const id=c.req.param('id');if(!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id))throw new ServiceError('Provide an operation ID.');return id as string;};
 // The nonce comes from the launch socket and is single use; a malformed body is simply an unknown nonce.
 app.post('/api/v1/launch',async c=>{const raw=await readText(c); let value:any=null; try{value=JSON.parse(raw);}catch{} const session=sessions.exchange(typeof value?.nonce==='string'?value.nonce:'');if(!session)return c.json({error:'This sign-in link expired. Click Duke in the Dock again.'},401);setCookie(c,'duke_session',session.id,COOKIE);return c.json({csrfToken:session.csrf});});
 app.get('/api/v1/session',c=>{const s=authenticate(c);return s?c.json({csrfToken:s.csrf}):c.json({error:'Not signed in.'},401);});
 app.get('/api/v1/state',async c=>c.json(await service.snapshot()));
 app.get('/api/v1/needs',async c=>c.json(await service.needs()));
 // The one live stream: each message names the new revision, and the browser refetches what it shows.
 app.get('/api/v1/events',c=>{
  let unsubscribe:(()=>void)|undefined, interval:ReturnType<typeof setInterval>|undefined;
  let closeStream=()=>{};
  const cleanup=()=>{unsubscribe?.();if(interval)clearInterval(interval);eventStreams.delete(closeStream);c.req.raw.signal.removeEventListener('abort',closeStream);};
  const stream=new ReadableStream({start(controller){
   closeStream=()=>{cleanup();try{controller.close();}catch{}};
   eventStreams.add(closeStream);
   const send=(frame:string)=>{try{controller.enqueue(new TextEncoder().encode(frame));}catch{closeStream();}};
   unsubscribe=service.subscribe(revision=>send(`id: ${revision}\ndata: ${JSON.stringify({revision})}\n\n`));
   interval=setInterval(()=>send(': heartbeat\n\n'),20000);
   c.req.raw.signal.addEventListener('abort',closeStream,{once:true});
   if(c.req.raw.signal.aborted)closeStream();
  },cancel:cleanup});
  return new Response(stream,{headers:{'Content-Type':'text/event-stream','Cache-Control':'no-store','X-Accel-Buffering':'no'}});
 });
 app.post('/api/v1/projects',async c=>c.json(await service.addProject((await body<{path:string}>(c,createProjectSchema)).path),201));
 app.delete('/api/v1/projects/:id',c=>{service.removeProject(c.req.param('id'));return c.body(null,204);});
 app.get('/api/v1/system',async c=>c.json(await service.system()));
 app.post('/api/v1/runner/start',async c=>{const input=c.req.header('content-type')?.includes('application/json')?await body<{recreate?:boolean}>(c,runnerStartSchema):{};return c.json(await service.startRunner(input.recreate===true),202);});
 app.post('/api/v1/runner/stop',async c=>c.json(await service.stopRunner()));
 app.get('/api/v1/operations/:id',async c=>c.json(await service.operation(operationParam(c))));
 app.patch('/api/v1/settings',async c=>c.json(service.updateSettings(await body(c,settingsSchema))));
 app.put('/api/v1/settings/api-key',async c=>c.json(await service.setApiKey((await body<{key:string}>(c,setApiKeyParamsSchema)).key)));
 app.delete('/api/v1/settings/api-key',async c=>c.json(await service.clearApiKey()));
 app.all('/api/*',c=>c.json({error:'Unknown API operation.'},404));
 const dist=fileURLToPath(new URL('../../web/dist',import.meta.url));
 app.get('*',async c=>{
  let file=resolve(dist,'.'+c.req.path);if(!file.startsWith(resolve(dist)+sep)&&file!==resolve(dist))return c.text('Not found',404);
  try{if(!(await stat(file)).isFile())throw new Error('Not file');}catch{if(extname(c.req.path)&&!c.req.header('accept')?.includes('text/html'))return c.text('Not found',404);file=join(dist,'index.html');}
  try{const actual=await realpath(file);if(!actual.startsWith((await realpath(dist))+sep))return c.text('Not found',404);const mime:Record<string,string>={'.html':'text/html; charset=utf-8','.js':'text/javascript','.css':'text/css','.png':'image/png','.svg':'image/svg+xml','.woff2':'font/woff2','.ico':'image/x-icon'};return new Response(await readFile(actual),{headers:{'Content-Type':mime[extname(actual)] ?? 'application/octet-stream'}});}catch{return c.text('Build the browser app with pnpm build, then restart Duke.',503);}
 });
 return {app,service,sessions,close:()=>{closed=true;return closing??=(async()=>{for(const closeStream of eventStreams)closeStream();await service.close();})();}};
}
