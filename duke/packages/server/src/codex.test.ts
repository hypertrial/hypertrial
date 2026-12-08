import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
const probeDirs=vi.hoisted(()=>[] as string[]);
vi.mock('node:fs/promises',async importOriginal=>{const original=await importOriginal<typeof import('node:fs/promises')>();return {...original,mkdtemp:(prefix:string,...rest:any[])=>{if(!prefix.includes('duke-sandbox-'))return (original.mkdtemp as any)(prefix,...rest);probeDirs.push(prefix);return Promise.reject(new Error('probe stopped'));}};});
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

const fake=vi.hoisted(()=>({child:undefined as any, sent:[] as any[], args:[] as string[][], executable:'', initial:{} as any, effective:{} as any}));
vi.mock('node:child_process',async importOriginal=>{const original=await importOriginal<typeof import('node:child_process')>();return {...original,spawn:(_command:string,args:string[])=>{
  fake.executable=_command;fake.args.push(args);const discovery=fake.args.length%2===1;
  const child=Object.assign(new EventEmitter(),{stdin:new PassThrough(),stdout:new PassThrough(),stderr:new PassThrough(),kill:vi.fn()}); fake.child=child;let buffer='';
  child.stdin.on('data',(chunk:Buffer)=>{buffer+=chunk.toString();let i:number;while((i=buffer.indexOf('\n'))>=0){const m=JSON.parse(buffer.slice(0,i));buffer=buffer.slice(i+1);fake.sent.push(m);if(m.id===undefined||!m.method)continue;let result:any={};if(m.method==='config/read')result={config:discovery?fake.initial:fake.effective};if(m.method==='thread/start'||m.method==='thread/resume')result={thread:{id:m.params.threadId || 'thread'},activePermissionProfile:{id:'duke'}};if(m.method==='turn/start')result={turn:{id:'turn'}};queueMicrotask(()=>child.stdout.write(JSON.stringify({id:m.id,result})+'\n'));}});return child;}};});
import { CodexClient, findRuntime } from './codex';
import { inTreeMentat } from './bridge';
const dirs:string[]=[];
afterEach(()=>{vi.restoreAllMocks();fake.sent=[];fake.args=[];fake.initial={};fake.effective={};for(const dir of dirs.splice(0))rmSync(dir,{recursive:true,force:true});});
// CodexClient resolves a codex executable on PATH before the mocked spawn; hosted CI has none, so provide a stand-in.
let fakeBin='', savedPath:string|undefined;
beforeAll(()=>{fakeBin=mkdtempSync(join(tmpdir(),'codex-bin-'));writeFileSync(join(fakeBin,'codex'),'#!/bin/sh\nexit 0\n',{mode:0o755});savedPath=process.env.PATH;process.env.PATH=`${fakeBin}:${savedPath ?? ''}`;});
afterAll(()=>{process.env.PATH=savedPath;rmSync(fakeBin,{recursive:true,force:true});});
const opts=()=>{const cwd=mkdtempSync(join(tmpdir(),'codex-client-'));dirs.push(cwd);return {cwd,model:'model',effort:'high',onMessage:vi.fn(),onRequest:vi.fn(),onCompleted:vi.fn()};};
describe('CodexClient',()=>{
  it('never inspects or starts a model after the client is closed', async()=>{
    const inspect=vi.spyOn(CodexClient,'inspect'); const client=new CodexClient(opts()); client.close();
    await expect(client.start('hello')).rejects.toThrow(/closed/i);
    expect(inspect).not.toHaveBeenCalled(); expect(fake.args).toEqual([]); expect(fake.sent).toEqual([]);
  });
  it('does not launch native processes when closed while inspection is pending', async()=>{
    let finish!:(value:Awaited<ReturnType<typeof CodexClient.inspect>>)=>void;
    vi.spyOn(CodexClient,'inspect').mockReturnValue(new Promise(resolve=>{finish=resolve;}));
    const client=new CodexClient(opts()), starting=client.start('hello'); client.close();
    finish({models:[],authenticated:true,version:'codex-cli 0.174.0',sandboxSupported:true,detail:'verified'});
    await expect(starting).rejects.toThrow(/closed/i); expect(fake.args).toEqual([]); expect(fake.sent).toEqual([]);
  });
  it.each([undefined, 'prior-thread'])('reports validated thread identity before starting a turn (resume: %s)',async threadId=>{
    vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:true,version:'codex-cli 0.174.0',sandboxSupported:true,detail:'verified'});
    const observed:any[]=[]; const onIdentity=vi.fn((identity:unknown)=>observed.push({identity,turnAlreadyStarted:fake.sent.some(m=>m.method==='turn/start')}));
    const client=new CodexClient({...opts(),threadId,onIdentity} as any); await client.start('hello');
    expect(onIdentity).toHaveBeenCalledTimes(1); expect(observed).toEqual([{identity:{threadId:threadId || 'thread'},turnAlreadyStarted:false}]);
    expect(fake.sent.some(m=>m.method==='turn/start')).toBe(true); client.close();
  });
  it('fails closed when the native sandbox probe fails',async()=>{vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:true,version:'codex-cli 0.174.0',sandboxSupported:false,detail:'sandbox denied'});const client=new CodexClient(opts());await expect(client.start('hello')).rejects.toThrow('sandbox denied');expect(fake.sent).toEqual([]);});
  it('uses the native protocol, maps events, and never grants sandbox escalation',async()=>{vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:true,version:'codex-cli 0.174.0',sandboxSupported:true,detail:'verified'});const options=opts(),client=new CodexClient(options);expect(await client.start('hello')).toEqual({threadId:'thread',turnId:'turn'});expect(fake.sent.find(m=>m.method==='thread/start').params.permissions).toBe('duke');expect(fake.sent.find(m=>m.method==='turn/start').params.effort).toBe('high');fake.child.stdout.write(JSON.stringify({method:'item/agentMessage/delta',params:{delta:'hello'}})+'\n');fake.child.stdout.write(JSON.stringify({id:77,method:'item/commandExecution/requestApproval',params:{command:'echo hi'}})+'\n');expect(options.onMessage).toHaveBeenCalledWith({role:'assistant',text:'hello'});expect(options.onRequest).toHaveBeenCalledWith(expect.objectContaining({id:'77',kind:'command'}));await expect(client.respond('77','approved')).rejects.toThrow('sandbox escalation');await client.respond('77','declined');expect(fake.sent).toContainEqual({id:77,result:{decision:'decline'}});await client.send('steer');expect(fake.sent.find(m=>m.method==='turn/steer').params.expectedTurnId).toBe('turn');fake.child.stdout.write(JSON.stringify({method:'turn/completed',params:{turn:{id:'turn',status:'completed'}}})+'\n');expect(options.onCompleted).toHaveBeenCalledWith(expect.objectContaining({status:'completed'}));client.close();});
  it('disables discovered merged configuration and verifies the launched process',async()=>{
    vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:true,version:'codex-cli 0.174.0',sandboxSupported:true,detail:'verified'});
    fake.initial={mcp_servers:{'server-name':{enabled:true}},plugins:{'plugin@origin':{enabled:true}}};
    fake.effective={mcp_servers:{'server-name':{enabled:false}},plugins:{'plugin@origin':{enabled:false}}};
    const client=new CodexClient(opts());await client.start('hello');
    expect(fake.args[1]).toContain('mcp_servers.server-name.enabled=false');
    expect(fake.args[1]).toContain('plugins.plugin@origin.enabled=false');
    const filesystem=fake.args[1].find(arg=>arg.startsWith('permissions.duke.filesystem='));
    expect(filesystem).toContain(JSON.stringify(fake.executable)+'="read"');
    client.close();
  });
  it('fails closed when a configured tool remains enabled or unknown',async()=>{
    vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:true,version:'codex-cli 0.174.0',sandboxSupported:true,detail:'verified'});
    fake.initial={mcp_servers:{unsafe:{enabled:true}}};fake.effective={mcp_servers:{unsafe:{}}};
    const client=new CodexClient(opts());await expect(client.start('hello')).rejects.toThrow('Could not disable');
    expect(fake.sent.some(m=>m.method==='thread/start')).toBe(false);
  });
  it('resumes the existing thread and starts a turn with explicit effort',async()=>{
    vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:true,version:'codex-cli 0.174.0',sandboxSupported:true,detail:'verified'});
    const client=new CodexClient({...opts(),threadId:'prior-thread'});
    expect(await client.start('follow up')).toEqual({threadId:'prior-thread',turnId:'turn'});
    expect(fake.sent.find(m=>m.method==='thread/resume').params).toMatchObject({threadId:'prior-thread',permissions:'duke'});
    expect(fake.sent.find(m=>m.method==='turn/start').params).toMatchObject({threadId:'prior-thread',effort:'high'});
    expect(fake.sent.some(m=>m.method==='thread/start')).toBe(false);client.close();
  });

  it('rejects names that cannot be represented safely by Codex dotted overrides',async()=>{
    vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:true,version:'codex-cli 0.174.0',sandboxSupported:true,detail:'verified'});
    fake.initial={mcp_servers:{'server.with.dot':{enabled:true}}};
    const client=new CodexClient(opts());await expect(client.start('hello')).rejects.toThrow('Cannot safely isolate');
    expect(fake.sent.some(m=>m.method==='thread/start')).toBe(false);
  });

});
// Layout mirrors @openai/codex@0.174.0: the bin shim lives under @openai/codex, and the
// darwin platform package is installed under its npm alias. Vendor paths come from
// `npm pack @openai/codex@0.174.0-darwin-<arch>` (package/vendor/<triple>/bin/codex).
describe('findRuntime', () => {
  it.each([
    ['arm64', 'aarch64-apple-darwin'],
    ['x64', 'x86_64-apple-darwin'],
  ])('resolves the macOS %s codex.js shim to its vendored binary', async (arch, triple) => {
    const root = mkdtempSync(join(tmpdir(), 'codex-runtime-')); dirs.push(root);
    const scope = join(root, 'node_modules/@openai');
    const shim = join(scope, 'codex/bin/codex.js');
    const platformRoot = join(scope, `codex-darwin-${arch}`);
    const vendorBin = join(platformRoot, 'vendor', triple, 'bin/codex');
    mkdirSync(join(scope, 'codex/bin'), { recursive: true });
    mkdirSync(join(platformRoot, 'vendor', triple, 'bin'), { recursive: true });
    mkdirSync(join(root, 'bin'));
    writeFileSync(shim, '#!/usr/bin/env node\n', { mode: 0o755 });
    writeFileSync(join(platformRoot, 'package.json'), JSON.stringify({ name: '@openai/codex', version: `0.174.0-darwin-${arch}`, os: ['darwin'], cpu: [arch === 'arm64' ? 'arm64' : 'x64'], files: ['vendor'] }));
    writeFileSync(vendorBin, '#!/bin/sh\n', { mode: 0o755 });
    symlinkSync(shim, join(root, 'bin/codex'));
    const platform = Object.getOwnPropertyDescriptor(process, 'platform')!, processArch = Object.getOwnPropertyDescriptor(process, 'arch')!, path = process.env.PATH;
    Object.defineProperty(process, 'platform', { value: 'darwin' }); Object.defineProperty(process, 'arch', { value: arch }); process.env.PATH = join(root, 'bin');
    try { expect((await findRuntime()).executable).toBe(realpathSync(vendorBin)); }
    finally { Object.defineProperty(process, 'platform', platform); Object.defineProperty(process, 'arch', processArch); process.env.PATH = path; }
  });
});
describe('CodexClient version pin', () => {
  it.skipIf(!existsSync(inTreeMentat))('reports a 0.153.4 binary as unsupported without probing models or sandbox', async () => {
    const root = mkdtempSync(join(tmpdir(), 'codex-pin-')); dirs.push(root);
    mkdirSync(join(root, 'bin'));
    writeFileSync(join(root, 'bin/codex'), '#!/bin/sh\necho "codex-cli 0.153.4"\n', { mode: 0o755 });
    const path = process.env.PATH;
    process.env.PATH = join(root, 'bin');
    Reflect.set(CodexClient, 'inspection', undefined);
    try {
      const inspection = await CodexClient.inspect();
      expect(inspection).toMatchObject({ version: 'codex-cli 0.153.4', authenticated: false, sandboxSupported: false, models: [] });
      expect(inspection.detail).toBe('Unsupported Codex version; expected 0.174.0.');
    } finally {
      process.env.PATH = path; Reflect.set(CodexClient, 'inspection', undefined);
    }
  });
  it.skipIf(!existsSync(inTreeMentat))('runs the sandbox probe from the OS temp dir rather than /private/tmp', async () => {
    const root = mkdtempSync(join(tmpdir(), 'codex-pin-')); dirs.push(root);
    mkdirSync(join(root, 'bin'));
    writeFileSync(join(root, 'bin/codex'), '#!/bin/sh\necho "codex-cli 0.174.0"\n', { mode: 0o755 });
    const platform = Object.getOwnPropertyDescriptor(process, 'platform')!, path = process.env.PATH;
    Object.defineProperty(process, 'platform', { value: 'darwin' }); process.env.PATH = join(root, 'bin');
    Reflect.set(CodexClient, 'inspection', undefined); probeDirs.length = 0;
    try {
      const inspection = await CodexClient.inspect();
      expect(inspection.detail).toBe('probe stopped');
      expect(probeDirs).toEqual([join(tmpdir(), 'duke-sandbox-')]);
    } finally {
      Object.defineProperty(process, 'platform', platform); process.env.PATH = path; Reflect.set(CodexClient, 'inspection', undefined);
    }
  });
});
