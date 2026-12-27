import {expect,test} from "vitest"
import ts from "typescript"
import {readFileSync} from "node:fs"
import {inbox, sameReview} from "./state"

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
