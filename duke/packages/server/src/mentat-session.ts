import { constants } from 'node:fs';
import { lstat, open, realpath } from 'node:fs/promises';
import { dirname, isAbsolute, join, parse, resolve } from 'node:path';
import { request } from 'node:http';
import type { MentatSession, MentatSessionPage, MentatResource } from '@hypertrial/contracts';

const RESET = 'Mentat snapshot expired or changed. Refresh the session.';
const unavailable = {status:'unavailable', detail:'Mentat session monitoring is unavailable.'} as const;
type Rendezvous = {base_url:string; capability:string; server_id:string; session_id:string|null};
type Scope = {serverId:string; storeId:string; sessionId:string|null; expiresAt:number};
const object = (v:unknown): v is Record<string,any> => !!v && typeof v === 'object' && !Array.isArray(v);
const str = (v:unknown): v is string => typeof v === 'string' && v.length > 0 && v.length <= 4096;
const count = (v:unknown): v is number => Number.isSafeInteger(v) && (v as number) >= 0;
const same = (a:{dev:number;ino:number},b:{dev:number;ino:number}) => a.dev===b.dev && a.ino===b.ino;

async function rendezvous(file:string):Promise<Rendezvous> {
 if (!isAbsolute(file) || resolve(file)!==file || dirname(file)===parse(file).root || process.getuid === undefined) throw new Error('invalid file');
 const parent=dirname(file), parts=parent.slice(parse(parent).root.length).split('/');
 let path=parse(parent).root; const dirs:{path:string;dev:number;ino:number}[]=[];
 for (const [i,part] of parts.entries()) {
  path=join(path,part); const s=await lstat(path);
  const final=i===parts.length-1;
  if (!s.isDirectory() || s.isSymbolicLink() || (final ? s.uid!==process.getuid() || (s.mode & 0o7777)!==0o700 : ![0,process.getuid()].includes(s.uid) || (!!(s.mode & 0o022) && !(s.uid===0 && !!(s.mode & 0o1000))))) throw new Error('invalid directory');
  dirs.push({path,dev:s.dev,ino:s.ino});
 }
 if(await realpath(parent)!==parent) throw new Error('noncanonical directory');
 const handle=await open(file,constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
 try {
  const s=await handle.stat();
  if(!s.isFile() || s.uid!==process.getuid() || (s.mode & 0o7777)!==0o600 || s.nlink!==1 || s.size>16384) throw new Error('invalid file');
  const bytes=Buffer.alloc(16385); const {bytesRead}=await handle.read(bytes,0,bytes.length,0);
  if(bytesRead>16384) throw new Error('file too large');
  const after=await handle.stat(), current=await lstat(file);
  if(!same(s,after) || !same(s,current) || after.size!==s.size || after.mtimeMs!==s.mtimeMs || after.ctimeMs!==s.ctimeMs || after.mode!==s.mode || after.nlink!==1 || current.mode!==s.mode || current.nlink!==1) throw new Error('file changed');
  for(const d of dirs) if(!same(d,await lstat(d.path))) throw new Error('directory changed');
  const v:unknown=JSON.parse(bytes.subarray(0,bytesRead).toString('utf8'));
  if(!object(v) || v.api_version!==1 || !str(v.base_url) || !(typeof v.capability==='string' && /^[A-Za-z0-9_-]{43}$/.test(v.capability)) || !str(v.server_id) || !(v.session_id===null || str(v.session_id))) throw new Error('invalid rendezvous');
  const u=new URL(v.base_url);
  if(u.protocol!=='http:' || u.hostname!=='127.0.0.1' || !u.port || u.origin!==v.base_url || u.username || u.password || u.pathname!=='/' || u.search || u.hash) throw new Error('invalid origin');
  return v as Rendezvous;
 } finally {await handle.close();}
}
function get(r:Rendezvous,path:string,body?:unknown):Promise<{status:number;value:unknown}> {
 const encoded=body === undefined ? undefined : JSON.stringify(body);
 return new Promise((resolvePromise,reject)=>{
  const req=request({hostname:'127.0.0.1',port:Number(new URL(r.base_url).port),path,method:body === undefined ? 'GET' : 'POST',headers:{Authorization:`Bearer ${r.capability}`,Connection:'close',...(body === undefined ? {} : {'Content-Type':'application/json','Content-Length':Buffer.byteLength(encoded!)})},agent:false},res=>{
   const chunks:Buffer[]=[]; let size=0;
   res.on('data',(chunk:Buffer)=>{size+=chunk.length;if(size>262144) req.destroy(new Error('response too large'));else chunks.push(chunk);});
   res.on('error',reject);res.on('end',()=>{try{resolvePromise({status:res.statusCode || 0,value:JSON.parse(Buffer.concat(chunks).toString('utf8'))});}catch{reject(new Error('invalid response'));}});
  });
  const timer=setTimeout(()=>req.destroy(new Error('timeout')),10000);
  req.on('error',reject);req.on('close',()=>clearTimeout(timer));req.end(encoded);
 });
}
function envelope(v:unknown,r:Rendezvous):v is Record<string,any> {
 return object(v) && v.api_version===1 && v.server_id===r.server_id && str(v.store_id) && (v.session_id===null || str(v.session_id)) && (r.session_id===null || v.session_id===r.session_id);
}
export class MentatSessionMonitor {
 private snapshots=new Map<string,Scope>(); private generation=''; private pending?:Promise<MentatSession>;
 constructor(private file?:string) {}
 private async connection() {
  const r=await rendezvous(this.file!); const generation=JSON.stringify([r.base_url,r.capability,r.server_id,r.session_id]);
  if(generation!==this.generation){this.snapshots.clear();this.generation=generation;}
  return {r,generation};
 }
 async snapshot():Promise<MentatSession> {
  if(!this.file)return {status:'not-configured',detail:'Mentat session monitoring is not configured.'};
  if(this.pending)return this.pending;
  this.pending=this.buildSnapshot().finally(()=>{this.pending=undefined;}); return this.pending;
 }
 private async buildSnapshot():Promise<MentatSession> {
  try {
   const {r,generation}=await this.connection(); const response=await get(r,'/v1/snapshot'); const v=response.value;
   if(response.status!==200 || !envelope(v,r) || !str(v.snapshot_id) || !Number.isFinite(v.expires_at) || v.expires_at<=Date.now()/1000 || !Number.isFinite(v.observed_at) || !object(v.session) || v.session.id!==v.session_id || !str(v.session.status) || !object(v.session.controller) || !str(v.session.controller.availability) || !object(v.freshness) || !str(v.freshness.status) || !object(v.counts) || !['jobs','findings','evidence'].every(k=>count(v.counts[k])) || !(v.session.head==null || str(v.session.head)) || !(v.session.base==null || str(v.session.base))) throw new Error('invalid snapshot');
   const rechecked=await this.connection(); if(generation!==rechecked.generation) throw new Error('generation changed');
   const scope={serverId:v.server_id,storeId:v.store_id,sessionId:v.session_id,expiresAt:v.expires_at};
   for(const [id,s] of this.snapshots) if(s.expiresAt<=Date.now()/1000 || s.storeId!==scope.storeId || s.sessionId!==scope.sessionId) this.snapshots.delete(id);
   this.snapshots.delete(v.snapshot_id);this.snapshots.set(v.snapshot_id,scope);while(this.snapshots.size>2)this.snapshots.delete(this.snapshots.keys().next().value!);
   return {status:'available',snapshotId:v.snapshot_id,...scope,observedAt:v.observed_at,revision:v.session.head ?? null,base:v.session.base ?? null,lifecycle:v.session.status,controller:v.session.controller.availability,freshness:v.freshness.status,counts:{jobs:v.counts.jobs,findings:v.counts.findings,evidence:v.counts.evidence}};
  }catch{return unavailable;}
 }
 async graphPage(resource:'requirements'|'claims'|'findings'|'inventory',snapshot:string,offset:number):Promise<{items:Record<string,any>[];nextOffset:number|null}|null> {
  try {
   const {r,generation}=await this.connection(), scope=this.snapshots.get(snapshot);
   if(!scope || scope.expiresAt<=Date.now()/1000)return null;
   const response=await get(r,`/v1/snapshots/${encodeURIComponent(snapshot)}/${resource}?offset=${offset}&limit=25`),v=response.value;
   if(response.status!==200 || !envelope(v,r) || v.server_id!==scope.serverId || v.store_id!==scope.storeId || v.session_id!==scope.sessionId || v.snapshot_id!==snapshot || v.resource!==resource || v.offset!==offset || !count(v.total) || !(v.next_offset===null || (count(v.next_offset) && v.next_offset>offset && v.next_offset<=v.total)) || !Array.isArray(v.items) || v.items.length>25 || v.items.some((i:unknown)=>!object(i)) || !(v.omissions===undefined || (Array.isArray(v.omissions) && v.omissions.length===0) || v.omissions===0) || (v.next_offset===null ? offset+v.items.length!==v.total : v.next_offset!==offset+v.items.length))return null;
   if((await this.connection()).generation!==generation || this.snapshots.get(snapshot)!==scope)return null;
   return {items:v.items,nextOffset:v.next_offset};
  }catch{return null;}
 }
 async feedback(snapshot:string,sessionId:string,requestId:string,message:string):Promise<'queued'|'requested'|null> {
  try {
   const {r,generation}=await this.connection(), scope=this.snapshots.get(snapshot);
   if(!scope || scope.sessionId!==sessionId || scope.expiresAt<=Date.now()/1000)return null;
   const response=await get(r,'/v1/controls',{request_id:requestId,action:'feedback',payload:{message}}),v=response.value;
   if(response.status===202 && envelope(v,r) && v.store_id===scope.storeId && v.session_id===sessionId && object(v.receipt) && v.receipt.request_id===requestId && v.receipt.action==='feedback' && v.receipt.session_id===sessionId && ['queued','requested'].includes(v.receipt.status) && (await this.connection()).generation===generation) return v.receipt.status;
   return null;
  }catch{return null;}
 }

 async page(resource:MentatResource,snapshot:string,offset:number):Promise<MentatSessionPage|null|'unavailable'> {
  try {
   const {r,generation}=await this.connection(); const scope=this.snapshots.get(snapshot);
   if(!scope || scope.expiresAt<=Date.now()/1000) return null;
   const response=await get(r,`/v1/snapshots/${encodeURIComponent(snapshot)}/${resource}?offset=${offset}&limit=25`),v=response.value;
   if(response.status===409) return null;
   if(response.status!==200) return 'unavailable';
   if(!envelope(v,r) || v.server_id!==scope.serverId || v.store_id!==scope.storeId || v.session_id!==scope.sessionId || v.snapshot_id!==snapshot || v.resource!==resource || v.offset!==offset || !count(v.total) || !(v.next_offset===null || (count(v.next_offset) && v.next_offset>offset && v.next_offset<=v.total)) || !Array.isArray(v.items) || v.items.length>25) return null;
   const items=v.items.map((item:unknown)=>{
    if(!object(item) || !str(item.id) || !Array.isArray(item.unavailable_fields) || !item.unavailable_fields.every(str)) throw new Error('invalid item');
    const unavailableFields = resource === 'evidence' && item.method === 'source-proof'
      ? [...new Set([...item.unavailable_fields, 'proof qualification details'])]
      : item.unavailable_fields;
    const result:Record<string,unknown>={id:item.id,unavailableFields};
    for(const key of ['status','freshness','summary','role','loop','severity','method','reason']) if(item[key]!==undefined){if(typeof item[key]!=='string' || item[key].length>4096)throw new Error('invalid field');if(item[key])result[key]=item[key];}
    return result as MentatSessionPage['items'][number];
   });
   if((await this.connection()).generation!==generation || this.snapshots.get(snapshot)!==scope)return null;
   const omission = v.omissions;
   const omissions=omission===undefined || (Array.isArray(omission) && omission.length===0) ? undefined : count(omission) ? omission : null;
   return {snapshotId:snapshot,resource,offset,total:v.total,nextOffset:v.next_offset,...(omissions===undefined?{}:{omissions}),items};
  }catch{return 'unavailable';}
 }
}
export { RESET as MENTAT_SNAPSHOT_RESET };
