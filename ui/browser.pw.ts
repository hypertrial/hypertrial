import {test, expect} from "@playwright/test"
import AxeBuilder from "@axe-core/playwright"
import {resolve} from "node:path"

const origin="http://127.0.0.1:9900"
const key="a".repeat(64)
const attack='<img src=x onerror="alert(1)">'
const claim={id:"c",subject:"Queue.add",sentence:"Full queues reject additions",basis:"stated",status:"corroborated",
  statement:{condition:"full",guarantee:"reject new items"},approval_ready:true,unqualified_records:[]}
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
    const data=operation==="get_guarantees" ? {claims:{c:claim},findings:[],gaps:[]} :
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
