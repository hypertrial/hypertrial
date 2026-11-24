import { afterEach, describe, expect, it, vi } from 'vitest';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { createApp } from '../src/index';
import { CodexClient } from '../src/codex';

const directories:string[]=[];
function temp(){const path=mkdtempSync(join(tmpdir(),'cockpit-test-'));directories.push(path);return path;}
afterEach(()=>{vi.restoreAllMocks();for(const path of directories.splice(0))rmSync(path,{recursive:true,force:true});});
function setup(){vi.spyOn(CodexClient,'inspect').mockResolvedValue({models:[],authenticated:false,sandboxSupported:false,version:'test',detail:'Test fixture: native runtime unavailable.'});const server=createApp({dataDir:temp(),origin:'http://127.0.0.1:4310',host:'127.0.0.1:4310',mentatBin:'/missing/mentat',launchToken:'test-launch-token'});const req=(path:string,init:RequestInit={})=>server.app.request(path,{...init,headers:{host:'127.0.0.1:4310',...init.headers}});return {server,req};}
async function login(req:ReturnType<typeof setup>['req']){const response=await req('/api/v1/session',{method:'POST',headers:{origin:'http://127.0.0.1:4310','content-type':'application/json'},body:JSON.stringify({token:'test-launch-token'})});return {cookie:response.headers.get('set-cookie')!.split(';')[0],csrf:(await response.json() as {csrfToken:string}).csrfToken};}
describe('local API',()=>{
  it('requires a one-use bootstrap, exact host and CSRF on mutations',async()=>{const {server,req}=setup();try{expect((await req('/api/v1/state')).status).toBe(401);const {cookie,csrf}=await login(req);expect((await req('/api/v1/session',{method:'POST',headers:{origin:'http://127.0.0.1:4310','content-type':'application/json'},body:JSON.stringify({token:'test-launch-token'})})).status).toBe(401);expect((await req('/api/v1/state',{headers:{host:'localhost:4310',cookie}})).status).toBe(403);expect((await req('/api/v1/settings',{method:'PATCH',headers:{cookie,origin:'http://127.0.0.1:4310','content-type':'application/json'},body:'{}'})).status).toBe(403);expect((await req('/api/v1/settings',{method:'PATCH',headers:{cookie,origin:'http://127.0.0.1:4310','x-csrf-token':csrf,'content-type':'application/json'},body:'{"concurrency":3}'})).status).toBe(200);}finally{server.close();}});
  it('registers a real repository and refuses task execution without a verified sandbox',async()=>{const repo=temp();const git=(...args:string[])=>execFileSync('git',['-C',repo,...args],{env:{...process.env,GIT_CONFIG_GLOBAL:'/dev/null',GIT_CONFIG_NOSYSTEM:'1'},stdio:'pipe'});git('init');git('config','user.name','Test');git('config','user.email','test@example.com');writeFileSync(join(repo,'file'),'fixture');git('add','file');git('commit','-m','initial');const {server,req}=setup();try{const {cookie,csrf}=await login(req);const headers={cookie,origin:'http://127.0.0.1:4310','x-csrf-token':csrf,'content-type':'application/json'};const response=await req('/api/v1/projects',{method:'POST',headers,body:JSON.stringify({path:repo})});expect(response.status).toBe(201);const project=await response.json() as {id:string};const task=await req('/api/v1/tasks',{method:'POST',headers,body:JSON.stringify({projectId:project.id,title:'Example',goal:'Do work'})});expect(task.status).toBe(503);expect((await task.json() as {error:string}).error).toBeTruthy();expect(server.service.all('task')).toEqual([]);expect(git('status','--porcelain').toString()).toBe('');}finally{server.close();}});
  it('ends event streams and releases their subscriptions when the app closes',async()=>{
    const {server,req}=setup();const {cookie}=await login(req);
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

});
