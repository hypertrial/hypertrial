import { afterEach, expect, it, vi } from 'vitest';
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { CockpitService } from '../src/service';
import { SpecGraphService } from '../src/spec-graph';
import { MentatSessionMonitor } from '../src/mentat-session';

const dirs:string[]=[];
const temp=()=>{const dir=mkdtempSync(join(tmpdir(),'graph-test-'));dirs.push(dir);return dir;};
afterEach(()=>{vi.restoreAllMocks();for(const dir of dirs.splice(0))rmSync(dir,{recursive:true,force:true});});
const base='a'.repeat(40), digest='b'.repeat(64);
function fixture(bin:string,dataDir=temp(),repo=temp()) {
 const service=new CockpitService({dataDir,mentatBin:bin});
 const project={id:'p',path:repo,baseRevision:base,contract:{status:'approved',runner:'docker',digest,claims:[]}};
 service.put('project','p',project);vi.spyOn(service,'trialProject').mockResolvedValue(project as any);
 return {service,project,graph:new SpecGraphService(service,bin)};
}
it('serializes duplicate enable requests and does not relaunch a persisted scope after restart',async()=>{
 const dir=temp(),bin=join(dir,'producer'),marker=join(dir,'launches'),data=temp(),repo=temp();
 writeFileSync(bin,`#!/bin/sh\nprintf 'launch\\n' >> '${marker}'\nsleep 1\n`);chmodSync(bin,0o700);
 const first=fixture(bin,data,repo);
 const [a,b]=await Promise.all([first.graph.enable('p',{base}),first.graph.enable('p',{base})]);
 expect(a).toEqual(b);await vi.waitFor(()=>expect(readFileSync(marker,'utf8')).toBe('launch\n'));
 first.graph.close();first.service.close();
 const second=fixture(bin,data,repo);
 try {await second.graph.enable('p',{base});expect(readFileSync(marker,'utf8')).toBe('launch\n');expect(await second.graph.get('p',base)).toMatchObject({enabled:true,status:'blocked'});}finally{second.graph.close();second.service.close();}
});
it('rejects stale scope, unauthorized repair paths, and unobserved feedback',async()=>{
 const {service,graph}=fixture('/missing/mentat');
 try {
  await expect(graph.enable('p',{base:'c'.repeat(40)})).rejects.toMatchObject({status:409});
  await expect(graph.enable('p',{base,repairPaths:['src/a'],contractDigest:'c'.repeat(64)})).rejects.toMatchObject({status:409});
  await expect(graph.enable('p',{base,repairPaths:['../a'],contractDigest:digest})).rejects.toMatchObject({status:400});
  await expect(graph.feedback('p',{base,sessionId:'session',snapshotId:'snapshot',requirementId:'r',requestId:'request',message:'clarify'})).rejects.toMatchObject({status:409});
  expect(service.all('specGraphRun')).toEqual([]);
 }finally{graph.close();service.close();}
});

it('starts a new base once a producer confirms closure after a Cockpit restart',async()=>{
 const dir=temp(),bin=join(dir,'producer'),finished=join(dir,'finish'),marker=join(dir,'launches'),data=temp(),repo=temp();
 writeFileSync(bin,`#!/bin/sh
 while [ "$#" -gt 0 ]; do
  case "$1" in --base) base=$2; shift;; --request-id) request=$2; shift;; esac
  shift
 done
 echo "$base" >> '${marker}'
 if [ "$base" = '${base}' ]; then
  for i in 1 2 3 4 5 6 7 8 9 10; do [ -e '${finished}' ] && break; sleep .1; done
 fi
 printf '{"schema_version":1,"status":"closed","base":"%s","request_id":"%s"}\\n' "$base" "$request"
 `,{mode:0o700});
 const first=fixture(bin,data,repo);
 await first.graph.enable('p',{base});
 await vi.waitFor(()=>expect(readFileSync(marker,'utf8')).toBe(base+'\n'));
 first.graph.close();first.service.close();
 const nextBase='c'.repeat(40), second=fixture(bin,data,repo);
 try {
  vi.mocked(second.service.trialProject).mockResolvedValue({...second.project,baseRevision:nextBase} as any);
  expect(await second.graph.get('p',nextBase)).toMatchObject({status:'blocked'});
  writeFileSync(finished,'');
  await vi.waitFor(async()=>expect(await second.graph.get('p',nextBase)).toMatchObject({base:nextBase,status:'queued'}));
  await vi.waitFor(()=>expect(readFileSync(marker,'utf8')).toBe(`${base}\n${nextBase}\n`));
  expect(await second.graph.get('p',base)).toMatchObject({status:'historical'});
 }finally{second.graph.close();second.service.close();}
});


it('disables clarification when the replacement snapshot cannot be read',async()=>{
 const {service,project,graph}=fixture('/missing/mentat');
 service.put('specGraphEnabled','p',true);
 service.put('specGraphRun',`p:${base}`,{projectId:'p',repo:project.path,base,requestId:'request',repairPaths:[],state:'running',graph:{projectId:'p',base,enabled:true,status:'running',sessionId:'session',snapshotId:'old',canClarify:true,requirements:[{id:'r',area:'Scope',statement:'Old draft'}],claims:[],findings:[],surfaces:[],history:[]}});
 vi.spyOn(MentatSessionMonitor.prototype,'snapshot').mockResolvedValue({status:'available',base,sessionId:'session',snapshotId:'replacement'} as any);
 vi.spyOn(MentatSessionMonitor.prototype,'graphPage').mockResolvedValue(null);
 const send=vi.spyOn(MentatSessionMonitor.prototype,'feedback');
 try {
  expect(await graph.get('p',base)).not.toHaveProperty('canClarify');
  await expect(graph.feedback('p',{base,sessionId:'session',snapshotId:'old',requirementId:'r',requestId:'request',message:'clarify'})).rejects.toMatchObject({status:409});
  expect(send).not.toHaveBeenCalled();
 }finally{graph.close();service.close();}
});
