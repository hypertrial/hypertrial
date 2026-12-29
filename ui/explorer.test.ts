import {readFileSync} from "node:fs"
import ts from "typescript"
import {expect,test} from "vitest"
import {dependencies} from "./explorer"

test("the offline explorer embeds the current TypeScript modules",()=>{
  const config = ts.readConfigFile("tsconfig.json",ts.sys.readFile).config
  const {options} = ts.convertCompilerOptionsFromJson(config.compilerOptions,".")
  for (const name of ["explorer","graph"]) {
    const fileName = name+".ts"
    const {outputText} = ts.transpileModule(readFileSync(fileName,"utf8"),{compilerOptions:options,fileName})
    expect(readFileSync("public/"+name+".js","utf8")).toBe(outputText)
  }
})

test("unknown, cyclic or malformed lineage cannot be reported as an empty neighborhood",()=>{
  const claims = ["a","b","c"].map(id=>({id,title:id,subject:id,condition:id,guarantee:id}))
  const edge = (prerequisite:string,dependent:string)=>({prerequisite,dependent})
  const chain = [edge("a","b"),edge("b","c")]
  expect(dependencies(claims,[])).toEqual([])
  expect(dependencies(claims,chain)).toEqual(chain)
  for(const invalid of [edge("d","a"),edge("b","b"),edge("c","a")]) {
    expect(dependencies(claims,[...chain,invalid])).toBeNull()
  }
  expect(dependencies([...claims,claims[0]!],chain)).toBeNull()
})
