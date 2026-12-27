import {test, expect} from "@playwright/test"
import AxeBuilder from "@axe-core/playwright"
import {resolve} from "node:path"

const origin="http://127.0.0.1:9900"
const key="a".repeat(64)
const attack='<img src=x onerror="alert(1)">'
const claim={id:"c",subject:"Queue.add",sentence:"Full queues reject additions",basis:"stated",status:"corroborated",
  statement:{condition:"full",guarantee:"reject new items"},approval_ready:true,unqualified_records:[]}
const history={basis:"stored_reports_only",rerun:false,older:{revision:"older",network:"old"},entries:[
  {revision:"previous",network:"old",findings:1,gaps:0,questions:0,unchecked:null,missing_sources:2,sources_cut_off:null,stopped:true},
  {revision:"abc",network:"n",findings:0,gaps:1,questions:0,unchecked:0,missing_sources:null,sources_cut_off:0,stopped:false}]}
test.beforeEach(async({page})=>{
  await page.route("**/*", async route=>{
    const url = new URL(route.request().url())
    if(url.origin!==origin) return route.abort()
    if(url.pathname!=="/review")return route.fulfill({path:resolve("public",url.pathname==="/"?"index.html":url.pathname.slice(1))})
    expect(route.request().headers()["x-session"]).toBe(key)
    const req=route.request().postDataJSON()
    const operation=req.operation
    if(operation==="approve"){
      expect(req.expected_log).toBe("before")
      expect(req.reason).toBe("Read the source")
      return route.fulfill({status:409})
    }
    const data=operation==="get_guarantees" ? {claims:{c:claim},findings:[],gaps:[]} : operation==="replay_history" ? history :
      operation==="get_evidence" ? {claim,records:{s:{id:"s",type:"source",path:"doc"}},cited_text:{s:attack}} : {affected:["c"]}
    return route.fulfill({json:{operation,data,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",
      owner_session:true,permitted_to_block:false,holds:[],ledger:[{actor:"agent",reason:attack,claim:"c",operation:"request_ruling"}]}})
  })
})
test("keyboard review, hostile strings, stale approval and private link",async({page})=>{
  await page.goto(origin+"/#"+key)
  await expect(page.getByRole("heading",{name:"Change review"})).toBeVisible()
  expect(page.url()).toBe(origin+"/")
  await page.getByRole("button",{name:"Decision inbox"}).press("Enter")
  await page.getByRole("button",{name:/Queue.add/}).press("Enter")
  await expect(page.locator("pre").first()).toHaveText(attack)
  expect(await page.locator("img").count()).toBe(0)
  await page.getByLabel("Decision",{exact:true}).selectOption("approve")
  await page.getByLabel("Reason").fill("Read the source")
  await page.getByRole("button",{name:"Record decision"}).click()
  await expect(page.getByRole("alert")).toContainText("unconfirmed")
  await expect(page.getByRole("button",{name:"Record decision"})).toBeDisabled()
})
test("navigation, accessibility and mobile width",async({page})=>{
  await page.setViewportSize({width:375,height:750})
  await page.goto(origin+"/#"+key)
  for(const name of ["Change review","Decision inbox","Claim detail","Trusted base","Settings","Ledger"]){
    await page.getByRole("button",{name,exact:true}).click()
    await expect(page.locator("h1")).toHaveText(name)
    expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
    expect((await new AxeBuilder({page}).analyze()).violations.map(v=>v.id)).toEqual([])
  }
})
test("no token, no evidence",async({page})=>{
  await page.goto(origin)
  await expect(page.getByRole("alert")).toContainText("unavailable")
  await expect(page.locator("form")).toHaveCount(0)
})
test("ledger shows chronological observations separately from decisions",async({page})=>{
  await page.setViewportSize({width:375,height:750})
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Ledger",exact:true}).press("Enter")
  await expect(page.getByRole("heading",{name:"Owner decisions and requests"})).toBeVisible()
  await expect(page.getByText("Earlier revisions are available outside this page. This history is incomplete.")).toBeVisible()
  const rows=page.getByRole("list",{name:"Revision history, oldest first"}).getByRole("listitem")
  await expect(rows).toHaveCount(2)
  await expect(rows.nth(0)).toContainText("Missing sources 2 · Unchecked Unknown")
  await expect(rows.nth(0)).toContainText("Review stopped before completion")
  await expect(rows.nth(1)).toContainText("Current revision")
  await expect(rows.nth(1)).toContainText("Missing sources Unknown · Unchecked 0")
  expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
  expect((await new AxeBuilder({page}).analyze()).violations.map(v=>v.id)).toEqual([])
})
test("stale history leaves decisions visible without showing observations",async({page})=>{
  await page.route("**/review",async(route)=>{
    if (route.request().postDataJSON().operation !== "replay_history") return route.fallback()
    return route.fulfill({json:{operation:"replay_history",data:history,format:"hypertrial-review/1",target:"queue",network:"n",revision:"abc",log:"changed",owner_session:true,permitted_to_block:false,holds:[],ledger:[]}})
  })
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Ledger",exact:true}).click()
  await expect(page.getByText(/Revision history is unavailable or changed/)).toBeVisible()
  await expect(page.getByRole("heading",{name:"Owner decisions and requests"})).toBeVisible()
  await expect(page.getByRole("list",{name:"Revision history, oldest first"})).toHaveCount(0)
})
test("unavailable history leaves the decision ledger usable",async({page})=>{
  await page.route("**/review",async(route)=>{
    if (route.request().postDataJSON().operation !== "replay_history") return route.fallback()
    return route.fulfill({status:503})
  })
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Ledger",exact:true}).click()
  await expect(page.getByText(/Revision history is unavailable or changed/)).toBeVisible()
  await expect(page.getByRole("heading",{name:"Owner decisions and requests"})).toBeVisible()
  await expect(page.getByText("request ruling · c")).toBeVisible()
})
