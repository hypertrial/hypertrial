import { spawn, execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { access, mkdtemp, mkdir, writeFile, rm, realpath } from 'node:fs/promises';
import { constants } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, isAbsolute, join, relative } from 'node:path';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import type { Model } from '@hypertrial/contracts';

const exec = promisify(execFile);
const MAX_OUTPUT = 12_000;
type Options = { cwd:string; threadId?:string; model:string; effort:string; localTrial?:boolean; readableRoots?:string[]; onIdentity?:(identity:{threadId:string})=>void; onMessage:(message:{role:'assistant'|'tool'|'system';text:string;toolName?:string})=>void; onRequest:(r:{id:string;kind:'command'|'file'|'question';title:string;detail:string;options?:{id:string;label:string}[];canApprove?:boolean;questions?:{id:string;question:string;options?:{id:string;label:string}[]}[]})=>void; onCompleted:(result:{status:'completed'|'interrupted'|'failed';error?:string;tokens?:number})=>void };
type Pending = {resolve:(value:any)=>void;reject:(error:Error)=>void;timer:ReturnType<typeof setTimeout>};
const input=(text:string)=>[{type:'text',text,text_elements:[]}];
type CodexInspection = {models:Model[];authenticated:boolean;version:string;sandboxSupported:boolean;detail:string};
type Runtime={executable:string;paths:string[]};
async function findRuntime():Promise<Runtime> {
  for(const dir of (process.env.PATH || '').split(delimiter)){
    if(!isAbsolute(dir))continue;const executable=join(dir,'codex');
    let resolved:string;
    try { await access(executable,constants.X_OK); resolved=await realpath(executable); }
    catch { continue; }
    if (process.platform==='darwin' && resolved.endsWith('/node_modules/@openai/codex/bin/codex.js')) {
      const architecture=process.arch==='arm64'?'aarch64':'x86_64';
      const require=createRequire(resolved);
      const platformPackage=require.resolve(`@openai/codex-darwin-${process.arch}/package.json`);
      resolved=await realpath(join(dirname(platformPackage),'vendor',`${architecture}-apple-darwin`,'bin','codex'));
      await access(resolved,constants.X_OK);
    }
    return {executable:resolved,paths:[resolved]};
  }
  throw new Error('Codex executable not found on PATH');
}
function profile(cwd:string, roots:string[],runtime:Runtime) {
  const rules:Record<string,string>={':minimal':'read'};
  for(const root of [...roots,...runtime.paths]) rules[root]='read';
  rules[cwd]='write';
  for(const name of ['.git','.codex','.agents']) rules[join(cwd,name)]='deny';
  const table=Object.entries(rules).map(([k,v])=>`${JSON.stringify(k)}=${JSON.stringify(v)}`).join(',');
  return ['-c',`permissions.cockpit.filesystem={${table}}`,'-c','permissions.cockpit.network.enabled=false','-c','shell_environment_policy.inherit="none"','-c','web_search="disabled"','-c','mcp_servers={}'];
}
async function sandboxProbe(runtime:Runtime):Promise<{ok:boolean;detail:string}> {
  if(process.platform!=='darwin') return {ok:false,detail:'Restricted native sandbox is supported only on macOS.'};
  const root=await mkdtemp(join(tmpdir(),'cockpit-sandbox-'));const work=join(root,'work');const secret=join(root,'secret');const git=join(work,'.git');
  const listener=createServer(socket=>socket.destroy());
  try {
    await mkdir(work);await mkdir(git);await writeFile(secret,'private');await writeFile(join(git,'config'),'private');await writeFile(join(work,'AGENTS.md'),'# Sandbox probe\n');
    await new Promise<void>((resolve,reject)=>{listener.once('error',reject);listener.listen(0,'127.0.0.1',resolve);});
    const address=listener.address();if(!address || typeof address==='string') throw new Error('Could not bind sandbox probe');
    await exec('/usr/bin/nc',['-G','1','-z','127.0.0.1',String(address.port)],{timeout:3000});
    const script='test -r "$1" && exit 11; test -r "$2" && exit 12; touch "$3" || exit 13; touch "$4" 2>/dev/null && exit 14; /usr/bin/nc -G 1 -z 127.0.0.1 "$5" >/dev/null 2>&1 && exit 15; "$6" --version >/dev/null || exit 16; exit 0';
    await exec(runtime.executable,['sandbox',...profile(work,[],runtime),'--permission-profile','cockpit','--cd',work,'--','/bin/sh','-c',script,'probe',secret,join(git,'config'),join(work,'allowed'),join(root,'blocked'),String(address.port),runtime.executable],{timeout:10000,maxBuffer:100000});
    const rpc=await isolatedRpc(profile(work,[],runtime),work,()=>{},()=>{},runtime.executable);
    try {const thread=await rpc.call('thread/start',{cwd:work,permissions:'cockpit',approvalPolicy:'on-request',approvalsReviewer:'user',runtimeWorkspaceRoots:[work],ephemeral:true});if(thread.activePermissionProfile?.id!=='cockpit' || typeof thread.thread?.id!=='string')throw new Error('Codex did not confirm the restricted thread profile');if(!Array.isArray(thread.instructionSources) || !thread.instructionSources.includes(join(work,'AGENTS.md')))throw new Error('Codex did not load the sandboxed instruction fixture');} finally {rpc.close();}
    return {ok:true,detail:'Native sandbox and no-inference thread initialization passed.'};
  } catch(e) {const failure=e as Error & {code?:string|number;stderr?:string};return {ok:false,detail:`Native restricted sandbox probe failed${failure.code!==undefined ? ` (${failure.code})` : ''}: ${(failure.stderr || failure.message).slice(0,500)}`};}
  finally {listener.close();await rm(root,{recursive:true,force:true});}
}
class Rpc {
  private child:ReturnType<typeof spawn>; private buffer=''; private pending=new Map<number,Pending>(); private id=0; private closed=false;
  constructor(args:string[],private receive:(msg:any)=>void,private ended:(error:Error)=>void,executable='codex') {
    this.child=spawn(executable,['app-server',...args,'--stdio'],{stdio:['pipe','pipe','pipe']});
    this.child.stderr!.resume(); this.child.stdout!.setEncoding('utf8');
    this.child.stdout!.on('data',(chunk:string)=>{this.buffer+=chunk;if(this.buffer.length>2_000_000){fail(new Error('Codex protocol frame exceeded 2 MiB'));this.child.kill();return;}let i:number;while((i=this.buffer.indexOf('\n'))>=0){const line=this.buffer.slice(0,i);this.buffer=this.buffer.slice(i+1);try{const msg=JSON.parse(line);if(msg.id!==undefined && !msg.method){const p=this.pending.get(msg.id);if(p){clearTimeout(p.timer);this.pending.delete(msg.id);msg.error?p.reject(new Error(msg.error.message || 'Codex request failed')):p.resolve(msg.result);}} else this.receive(msg);}catch{fail(new Error('Codex sent malformed protocol data'));this.child.kill();return;}}});
    const fail=(error:Error)=>{if(this.closed)return;this.closed=true;for(const p of this.pending.values()){clearTimeout(p.timer);p.reject(error);}this.pending.clear();this.ended(error);};
    this.child.on('error',fail);this.child.on('exit',()=>fail(new Error('Codex app-server exited')));
  }
  call(method:string,params:object):Promise<any>{if(this.closed)return Promise.reject(new Error('Codex connection closed'));const id=++this.id;return new Promise((resolve,reject)=>{const timer=setTimeout(()=>{this.pending.delete(id);reject(new Error(`Codex ${method} timed out`));},30000);this.pending.set(id,{resolve,reject,timer});this.child.stdin!.write(JSON.stringify({id,method,params})+'\n',error=>{if(error){clearTimeout(timer);this.pending.delete(id);reject(error);}});});}
  notify(method:string,params:object){this.write({method,params});}
  write(message:unknown){if(this.closed)throw new Error('Codex connection closed');this.child.stdin!.write(JSON.stringify(message)+'\n');}
  close(){if(this.closed)return;this.closed=true;for(const p of this.pending.values()){clearTimeout(p.timer);p.reject(new Error('Codex connection closed'));}this.pending.clear();this.child.kill();}
}
async function initialize(rpc:Rpc){await rpc.call('initialize',{clientInfo:{name:'cockpit',title:'Cockpit',version:'0.1.0'},capabilities:{experimentalApi:true,requestAttestation:false}});rpc.notify('initialized',{});}
async function configuration(rpc:Rpc,cwd?:string):Promise<Record<string,Record<string,unknown>>> {
  const result=await rpc.call('config/read',{includeLayers:false,...(cwd?{cwd}:{})});
  const config=result?.config;
  if(!config || typeof config!=='object' || Array.isArray(config))throw new Error('Codex returned invalid configuration');
  const groups:Record<string,Record<string,unknown>>={};
  for(const key of ['mcp_servers','plugins']) {
    const group=config[key];
    if(group==null)groups[key]={};
    else if(typeof group==='object' && !Array.isArray(group))groups[key]=group;
    else throw new Error(`Invalid Codex ${key} configuration`);
  }
  return groups;
}
async function isolatedRpc(args:string[],cwd:string|undefined,receive:(msg:any)=>void,ended:(error:Error)=>void,executable='codex'):Promise<Rpc> {
  const discover=new Rpc([],()=>{},()=>{},executable); let groups:Record<string,Record<string,unknown>>;
  try {await initialize(discover);groups=await configuration(discover,cwd);} finally {discover.close();}
  const overrides:string[]=[];
  for(const [group,entries] of Object.entries(groups))for(const name of Object.keys(entries)){if(!/^[A-Za-z0-9_@-]+$/.test(name))throw new Error(`Cannot safely isolate Codex ${group} entry`);overrides.push('-c',`${group}.${name}.enabled=false`);}
  const rpc=new Rpc([...args,...overrides],receive,ended,executable);
  try {
    await initialize(rpc);
    const effective=await configuration(rpc,cwd);
    if(Object.values(effective).some(entries=>Object.values(entries).some((entry:any)=>!entry || typeof entry!=='object' || entry.enabled!==false)))throw new Error('Could not disable all configured MCP servers and plugins');
    return rpc;
  } catch(error) {rpc.close();throw error;}
}
export class CodexClient {
  private rpc?:Rpc; private threadId?:string; private turnId?:string; private active=false; private completed=false; private closed=false; private requests=new Map<string,{wireId:string|number;kind:'command'|'file'|'question';questions?:string[]}>(); private tokens?:number; private outputBytes=0; private outputTruncated=false;
  constructor(private options:Options) {}
  private static inspections = new Map<boolean, {expires:number; value:Promise<CodexInspection>}>();
  static inspect(localTrial = false): Promise<CodexInspection> {
    let cached = this.inspections.get(localTrial);
    if (!cached || cached.expires <= Date.now()) {
      cached = {expires: Date.now() + 30_000, value: this.inspectUncached(localTrial ? '0.159.0' : '0.153.4')};
      this.inspections.set(localTrial, cached);
    }
    return cached.value;
  }
  private static async inspectUncached(expectedVersion: string): Promise<CodexInspection> {
    let version='unknown';let rpc:Rpc|undefined;
    try {
      const runtime=await findRuntime();version=(await exec(runtime.executable,['--version'],{timeout:10000})).stdout.trim();
      if(version!==`codex-cli ${expectedVersion}`) return {models:[],authenticated:false,version,sandboxSupported:false,detail:`Unsupported Codex version; expected ${expectedVersion}.`};
      const probe=await sandboxProbe(runtime);rpc=await isolatedRpc([],undefined,()=>{},()=>{},runtime.executable);const account=await rpc.call('account/read',{refreshToken:false});let cursor:string|null=null;const models:Model[]=[];
      do {const page=await rpc.call('model/list',{limit:100,cursor,includeHidden:false});for(const m of page.data || []) if(!m.hidden) models.push({id:m.model,name:m.displayName,efforts:(m.supportedReasoningEfforts || []).map((e:any)=>e.reasoningEffort),defaultEffort:m.defaultReasoningEffort});cursor=page.nextCursor || null;} while(cursor && models.length<1000);
      return {models,authenticated:!!account.account || account.requiresOpenaiAuth===false,version,sandboxSupported:probe.ok,detail:probe.detail};
    } catch(e){return {models:[],authenticated:false,version,sandboxSupported:false,detail:(e as Error).message};} finally {rpc?.close();}
  }
  private receive=(message:any)=>{
    const p=message.params || {};
    if(message.method && message.id!==undefined){
      const id=String(message.id); const command=message.method==='item/commandExecution/requestApproval';const file=message.method==='item/fileChange/requestApproval';const question=message.method==='item/tool/requestUserInput';
      if(!command&&!file&&!question){this.rpc?.write({id:message.id,error:{code:-32601,message:'Unsupported request'}});return;}
      const kind=command?'command':file?'file':'question';const questions=question?(p.questions || []):[];
      this.requests.set(id,{wireId:message.id,kind,questions:questions.map((q:any)=>q.id)});
      this.options.onRequest({id,kind,canApprove:question,questions:questions.map((q:any)=>({id:q.id,question:q.question,options:(q.options || []).map((o:any)=>({id:o.label,label:o.label}))})),title:command?'Command approval':file?'File approval':(questions[0]?.header || 'Question'),detail:String(command?(p.command || p.reason || ''):file?(p.reason || p.grantRoot || ''):questions.map((q:any)=>q.question).join('\n')).slice(0,MAX_OUTPUT),options:questions.length===1?(questions[0].options || []).map((o:any)=>({id:o.label,label:o.label})):undefined});return;
    }
    if(message.method==='item/agentMessage/delta' && typeof p.delta==='string')this.output('assistant',p.delta);
    if(message.method==='item/commandExecution/outputDelta' && typeof p.delta==='string')this.output('tool',p.delta,'command');
    if(message.method==='item/started' && p.item?.type==='commandExecution')this.options.onMessage({role:'tool',toolName:'command',text:String(p.item.command || '').slice(0,MAX_OUTPUT)});
    if(message.method==='thread/tokenUsage/updated')this.tokens=p.tokenUsage?.total?.totalTokens;
    if(message.method==='turn/completed' && (!this.turnId || p.turn?.id===this.turnId)){this.active=false;this.turnId=undefined;this.requests.clear();const status=p.turn?.status==='completed'?'completed':p.turn?.status==='interrupted'?'interrupted':'failed';this.completed=true;this.options.onCompleted({status,error:p.turn?.error?.message,tokens:this.tokens});}
  };
  private output(role:'assistant'|'tool',text:string,toolName?:string){const remaining=200_000-this.outputBytes;if(remaining<=0){if(!this.outputTruncated){this.outputTruncated=true;this.options.onMessage({role:'system',text:'Streamed output reached the 200,000 character display limit for this turn. Lifecycle and verification results remain available.'});}return;}const bounded=text.slice(0,Math.min(MAX_OUTPUT,remaining));this.outputBytes+=bounded.length;this.options.onMessage({role,text:bounded,...(toolName?{toolName}:{})});}
  async start(prompt:string):Promise<{threadId:string;turnId?:string}>{
    if(this.closed)throw new Error('Codex session is closed');if(this.rpc)throw new Error('Codex session already started');const inspection=await CodexClient.inspect(this.options.localTrial);if(this.closed)throw new Error('Codex session is closed');if(!inspection.sandboxSupported)throw new Error(inspection.detail);if(!inspection.authenticated)throw new Error('Codex is not authenticated');
    const cwd=await realpath(this.options.cwd);const roots=await Promise.all((this.options.readableRoots || []).map(path=>realpath(path)));if(roots.some(path=>{const rel=relative(path,cwd);return rel==='' || (!rel.startsWith('..'+ '/') && rel!=='..' && !isAbsolute(rel));}))throw new Error('Readable roots cannot contain the workspace');
    const runtime=await findRuntime();
    this.rpc=await isolatedRpc(profile(cwd,roots,runtime),cwd,this.receive,error=>{this.requests.clear();if(this.active){this.active=false;this.options.onCompleted({status:'interrupted',error:error.message});}},runtime.executable);
    if(this.closed){this.rpc.close();this.rpc=undefined;throw new Error('Codex session is closed');}
    try{const resumed=this.options.threadId;const thread=await this.rpc.call(resumed?'thread/resume':'thread/start',{...(resumed?{threadId:resumed}:{}),cwd,model:this.options.model,permissions:'cockpit',approvalPolicy:'on-request',approvalsReviewer:'user',runtimeWorkspaceRoots:[cwd]});if(thread.activePermissionProfile?.id!=='cockpit')throw new Error('Codex did not confirm the restricted permission profile');if(typeof thread.thread?.id!=='string' || (resumed && thread.thread.id!==resumed))throw new Error('Codex returned an unexpected thread ID');this.threadId=thread.thread.id;this.options.onIdentity?.({threadId:this.threadId!});await this.startTurn(prompt);return {threadId:this.threadId!,turnId:this.turnId};}catch(e){this.close();throw e;}
  }
  private async startTurn(text:string){if(this.closed)throw new Error('Codex session is closed');this.active=true;this.completed=false;this.outputBytes=0;this.outputTruncated=false;const result=await this.rpc!.call('turn/start',{threadId:this.threadId,input:input(text),model:this.options.model,effort:this.options.effort,permissions:'cockpit'});if(!this.completed)this.turnId=result.turn.id;}
  async send(text:string){if(!this.rpc||!this.threadId)throw new Error('No active Codex session');if(this.active){if(!this.turnId)throw new Error('Turn is starting');await this.rpc.call('turn/steer',{threadId:this.threadId,expectedTurnId:this.turnId,input:input(text)});}else await this.startTurn(text);}
  async interrupt(){if(!this.rpc||!this.threadId||!this.turnId||!this.active)throw new Error('No active turn');await this.rpc.call('turn/interrupt',{threadId:this.threadId,turnId:this.turnId});}
  async respond(id:string,decision:'approved'|'declined',answers?:Record<string,string>){const request=this.requests.get(id);if(!request||!this.rpc)throw new Error('Request expired');if(request.kind!=='question' && decision==='approved')throw new Error('Approving sandbox escalation is not supported');if(request.kind==='question'){const result:Record<string,{answers:string[]}>={};if(decision==='approved')for(const key of request.questions || []) {if(!answers?.[key])throw new Error(`Missing answer: ${key}`);result[key]={answers:[answers[key]]};}this.rpc.write({id:request.wireId,result:{answers:result}});}else this.rpc.write({id:request.wireId,result:{decision:'decline'}});this.requests.delete(id);}
  close(){this.closed=true;this.requests.clear();this.rpc?.close();this.rpc=undefined;this.active=false;}
}
