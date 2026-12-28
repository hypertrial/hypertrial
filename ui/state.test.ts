import {expect,test} from "vitest"
import ts from "typescript"
import {readFileSync} from "node:fs"
import {historyCount, inbox, sameReview, validHistory, validSettings} from "./state"

test("same revision requires the expected log, target and network",()=>{
  const p = {target:"t",network:"n",revision:"r",log:"l"}
  expect(sameReview(p,p)).toBe(true)
  for(const k of Object.keys(p)) expect(sameReview(p,{...p,[k]:"changed"})).toBe(false)
})
test("a ruling only resolves existing proposals for this claim",()=>{
  const entry=(operation:string,claim="a")=>({operation,claim})
  const queue = inbox([entry("request_ruling"),entry("propose_amendment","b"),entry("reject"),
    entry("request_ruling"),entry("fix"),entry("request_ruling")])
  expect(queue.get("a")).toHaveLength(2)
  expect(queue.get("b")).toHaveLength(1)
})
test("embedded assets match TypeScript sources",()=>{
  const config=ts.readConfigFile("tsconfig.json",ts.sys.readFile).config
  const options=ts.convertCompilerOptionsFromJson(config.compilerOptions,".").options
  for(const name of ["app","state"]){
    const source=readFileSync(name+".ts","utf8")
    const result=ts.transpileModule(source,{compilerOptions:options,fileName:name+".ts"})
    expect(readFileSync("public/"+name+".js","utf8")).toBe(result.outputText)
  }
})
test("a delegated quote cannot settle a personal ruling request",()=>{
  const request={claim:"a",operation:"request_ruling"}
  const pending=[request,{...request,operation:"delegate_quote"},{...request,operation:"approve_quote"}]
  expect(inbox(pending).has("a")).toBe(true)
  expect(inbox([...pending,{...request,operation:"approve_intent"}]).has("a")).toBe(false)
})
test("history requires matching pins and preserves absent counts",()=>{
  const entry={revision:"r",network:"n",findings:0,gaps:0,questions:0,unchecked:null,missing_sources:0,sources_cut_off:null,stopped:false}
  const history={basis:"stored_reports_only",rerun:false,older:null,entries:[entry]}
  expect(validHistory(history,"r","n")).toBe(true)
  expect(historyCount(null)).toBe("Unknown")
  expect(historyCount(0)).toBe("0")
  expect(validHistory(history,"other","n")).toBe(false)
  expect(validHistory({...history,entries:[{...entry,missing_sources:undefined}]},"r","n")).toBe(false)
  expect(validHistory({...history,entries:[{...entry,unchecked:-1}]},"r","n")).toBe(false)
  expect(validHistory({...history,older:{}},"r","n")).toBe(false)
})

test("source cutoffs combine known lists without inventing records",async()=>{
  const {cutoffRecords}=await import("./state")
  const first={claims:["c"],sources:["a.py","b.py"]}
  expect(cutoffRecords(null,null)).toBeNull()
  expect(cutoffRecords([],null)).toEqual([])
  expect(cutoffRecords([first],{sources_cut_off:[first,{claims:[],sources:["c.py"]}]})).toEqual([first,{claims:[],sources:["c.py"]}])
  expect(cutoffRecords("invalid",{sources_cut_off:[]})).toEqual([])
})

test("settings require complete, bounded policy and pins",()=>{
  const settings={tip:"a".repeat(64),week:2,weekly_limit:3,next_weekly_limit:4,fast_seconds:120,nightly:false,
    used:2,registered_projects:2,transfers:{anthropic:"Not allowed",openai:"Not allowed"}}
  expect(validSettings(settings)).toBe(true)
  for (const change of [{tip:"no"},{week:-1},{weekly_limit:0},{next_weekly_limit:1001},
    {fast_seconds:1.5},{fast_seconds:86401},{nightly:"false"},{used:-1},{registered_projects:1.5},
    {transfers:{anthropic:"Allowed"}},{transfers:null}]) {
    expect(validSettings({...settings,...change})).toBe(false)
  }
})
