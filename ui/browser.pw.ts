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

test("review scope separates observations and links only existing claims",async({page})=>{
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    if (req.operation!=="get_guarantees") return route.fallback()
    const cutoff={claims:["c","missing"],sources:["one.py","two.py"]}
    return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",
      owner_session:true,permitted_to_block:false,holds:["sources_cut_off"],ledger:[],data:{claims:{c:claim},
      findings:[{kind:"behavior_changed",claim:"c",sentence:attack},{kind:"step_changed",operation:"queue.put",change:"raised"}],
      gaps:[{kind:"unreached_symbol",symbol:"queue.remove"},{kind:"claim_without_obligation",id:"missing"}],
      unchecked:[{claim:"missing",sentence:"Not reached",operation:"put",change:"raised"}],
      missing_sources:[{path:attack,reason:"content_changed",claims:["c","missing"]}],sources_cut_off:[cutoff],
      new_checks:{sources_cut_off:[cutoff]}}}})
  })
  await page.goto(origin+"/#"+key)
  await expect(page.getByText("These are recorded observations. Gaps and unchecked cases are not findings.")).toBeVisible()
  const scope=page.locator(".scope-section")
  await expect(scope).toHaveCount(5)
  await expect(scope.nth(0)).toContainText("Behavior changed · "+attack)
  await expect(scope.nth(0)).toContainText("Step changed · queue.put · raised")
  await expect(scope.nth(1)).toContainText("No current evidence reaches queue.remove")
  await expect(scope.nth(2)).toContainText("Not reached · put · raised")
  await expect(scope.nth(3)).toContainText(attack+" · content changed")
  await expect(scope.nth(4).locator("li")).toHaveCount(1)
  await expect(scope.nth(4)).toContainText("one.py ↔ two.py")
  await expect(page.getByRole("button",{name:"View claim missing"})).toHaveCount(0)
  expect(await page.locator("img").count()).toBe(0)
  await scope.nth(0).getByText("Record details").first().press("Enter")
  expect(JSON.parse(await scope.nth(0).locator("pre").first().innerText()).sentence).toBe(attack)
  await scope.nth(3).getByRole("button",{name:"View claim c"}).press("Enter")
  await expect(page.getByRole("heading",{name:"Claim detail"})).toBeVisible()
  await expect(page.getByText("Undecided")).toHaveCount(0)
  await expect(page.getByText("Personally approved",{exact:false})).toHaveCount(0)
})

test("unavailable review fields do not appear as empty results",async({page})=>{
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    if (req.operation!=="get_guarantees") return route.fallback()
    return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",
      owner_session:true,permitted_to_block:false,holds:[],ledger:[],data:{claims:{c:claim},findings:"malformed",gaps:[],unchecked:null,missing_sources:null,new_checks:null}}})
  })
  await page.goto(origin+"/#"+key)
  const sections=page.locator(".scope-section")
  await expect(page.locator(".metrics div").nth(1)).toHaveText("—Findings")
  await expect(sections.nth(0)).toContainText("Not available in this review")
  await expect(sections.nth(1)).toContainText("No records")
  for (const i of [2,3,4]) await expect(sections.nth(i)).toContainText("Not available in this review")
  await expect(page.getByRole("heading",{name:"Change review"})).toBeVisible()
})

const finding="f".repeat(64)
const feedbackTip="b".repeat(64)
const feedbackItem={finding,claim:"c",check:"check-1",revision:"abc",network:"n",suggested_fix:attack,
  impact:2,rank:1,answer:null,seconds:null,case:"c".repeat(64),receipt:"d".repeat(64),current:true}

test("confirmed finding records an explicit personal response and shows history",async({page})=>{
  let answered=false
  const writes:unknown[]=[]
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    if(req.operation==="get_guarantees") return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:true,permitted_to_block:false,holds:[],ledger:[],data:{claims:{c:claim},findings:[],gaps:[],feedback:{tip:answered?"e".repeat(64):feedbackTip,weekly_limit:3,items:[{...feedbackItem,answer:answered?"fix":null,seconds:answered?42:null}]}}}})
    if(req.operation==="fix") {
      writes.push(req)
      answered=true
      return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:true,permitted_to_block:false,holds:[],ledger:[],data:{finding,tip:"e".repeat(64)}}})
    }
    return route.fallback()
  })
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Decision inbox",exact:true}).click()
  await expect(page.getByRole("heading",{name:"Confirmed findings"})).toBeVisible()
  expect((await new AxeBuilder({page}).analyze()).violations.map(v=>v.id)).toEqual([])
  await expect(page.getByText("Suggested fix · "+attack)).toBeVisible()
  expect(await page.locator("img").count()).toBe(0)
  await page.getByRole("button",{name:"Record response"}).click()
  expect(writes).toHaveLength(0)
  await page.getByLabel("Response for "+finding).selectOption("fix")
  await page.getByLabel("Response reason for "+finding).fill("I will fix the capacity guard")
  await page.getByLabel("Active review seconds for "+finding).fill("42")
  await page.getByRole("button",{name:"Record response"}).click()
  await expect(page.getByRole("heading",{name:"Ledger",exact:true})).toBeVisible()
  expect(writes).toEqual([{format:"hypertrial-review/1",operation:"fix",claim:"c",reason:"I will fix the capacity guard",expected_log:"before",feedback:{finding,tip:feedbackTip,seconds:42}}])
  await expect(page.getByText("Fix · 42 seconds")).toBeVisible()
  await expect(page.getByText("Suggested fix · "+attack)).toBeVisible()
  expect(await page.locator("img").count()).toBe(0)
})

test("stale or declined feedback stays unconfirmed until refresh",async({page})=>{
  let writes=0
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    if(req.operation==="get_guarantees") return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:true,permitted_to_block:false,holds:[],ledger:[],data:{claims:{c:claim},findings:[],gaps:[],feedback:{tip:feedbackTip,weekly_limit:3,items:[feedbackItem]}}}})
    if(req.operation==="not_useful") {writes++;return route.fulfill({status:409})}
    return route.fallback()
  })
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Decision inbox",exact:true}).click()
  await page.getByLabel("Response for "+finding).selectOption("not_useful")
  await page.getByLabel("Response reason for "+finding).fill("The check was irrelevant")
  await page.getByLabel("Active review seconds for "+finding).fill("15")
  await page.getByRole("button",{name:"Record response"}).click()
  await expect(page.getByRole("alert")).toContainText("Response unconfirmed")
  await expect(page.getByRole("button",{name:"Record response"})).toBeDisabled()
  expect(writes).toBe(1)
})

test("held, mismatched, malformed and unauthenticated feedback cannot be answered",async({page})=>{
  let mode="held"
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    if(req.operation!=="get_guarantees") return route.fallback()
    const item=mode==="unknown"?{...feedbackItem,claim:"missing"}:mode==="mismatch"?{...feedbackItem,network:"other"}:feedbackItem
    const feedback=mode==="malformed"?{tip:feedbackTip,weekly_limit:3,items:[{...item,seconds:1}]}:{tip:feedbackTip,weekly_limit:3,items:[item]}
    return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:mode!=="unauthenticated",permitted_to_block:false,holds:mode==="held"?["missing_sources"]:[],ledger:[],data:{claims:{c:claim},findings:[],gaps:[],feedback}}})
  })
  for(const next of ["held","unknown","mismatch","malformed","unauthenticated"]){
    mode=next
    await page.goto(origin+"/?case="+next+"#"+key)
    if(next==="unauthenticated") await expect(page.getByRole("alert")).toContainText("unavailable")
    else await page.getByRole("button",{name:"Decision inbox",exact:true}).click()
    await expect(page.getByRole("button",{name:"Record response"})).toHaveCount(0)
  }
})

test("feedback reports incomplete history and a paused category",async({page})=>{
  let malformed=false
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    if(req.operation!=="get_guarantees") return route.fallback()
    return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:true,permitted_to_block:false,holds:[],ledger:[],data:{claims:{c:claim},findings:[],gaps:[],feedback:{tip:feedbackTip,weekly_limit:3,items:[],history_complete:malformed?"false":false,behavior_changed_disabled:true}}}})
  })
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Decision inbox",exact:true}).click()
  await expect(page.getByText(/Earlier finding feedback is unavailable/)).toBeVisible()
  await expect(page.getByText(/reenable-feedback with a reviewed revision/)).toBeVisible()
  await page.getByRole("button",{name:"Ledger",exact:true}).click()
  await expect(page.getByText(/Earlier finding feedback is unavailable/)).toBeVisible()
  await expect(page.getByText(/reenable-feedback with a reviewed revision/)).toBeVisible()
  await expect(page.getByText("No finding feedback recorded")).toHaveCount(0)
  malformed=true
  await page.getByRole("button",{name:"Refresh"}).click()
  await expect(page.getByText(/Finding feedback is unavailable/)).toBeVisible()
  await expect(page.getByText(/reenable-feedback with a reviewed revision/)).toHaveCount(0)
})

test("a source without an optional line range shows its path and excerpt",async({page})=>{
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Decision inbox"}).click()
  await page.getByRole("button",{name:/Queue.add/}).click()
  await expect(page.getByText("doc",{exact:true})).toBeVisible()
  await expect(page.getByText("undefined–undefined",{exact:false})).toHaveCount(0)
  await expect(page.locator("pre").first()).toHaveText(attack)
})

for (const viewport of [{width:1210,height:650},{width:375,height:750}]) {
  test(`a refused response remains visible at ${viewport.width}px`,async({page})=>{
    await page.setViewportSize(viewport)
    let writes=0
    await page.route("**/review",async route=>{
      const req=route.request().postDataJSON()
      if(req.operation==="get_guarantees") return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:true,permitted_to_block:false,holds:[],ledger:[],data:{claims:{c:claim},findings:[],gaps:[],feedback:{tip:feedbackTip,weekly_limit:3,items:[feedbackItem]}}}})
      if(req.operation==="not_useful") {writes++;return route.fulfill({status:409})}
      return route.fallback()
    })
    await page.goto(origin+"/#"+key)
    await page.getByRole("button",{name:"Decision inbox",exact:true}).click()
    await page.getByLabel("Response for "+finding).selectOption("not_useful")
    await page.getByLabel("Response reason for "+finding).fill("The check was irrelevant")
    await page.getByLabel("Active review seconds for "+finding).fill("15")
    await page.getByRole("button",{name:"Record response"}).click()
    const alert=page.getByRole("alert")
    await expect(alert).toContainText("Response unconfirmed")
    await expect(alert).toBeInViewport()
    await expect(page.getByRole("button",{name:"Record response"})).toBeDisabled()
    expect(writes).toBe(1)
  })
}

test("keyboard navigation visibly focuses the destination heading",async({page})=>{
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Settings",exact:true}).press("Enter")
  const heading=page.getByRole("heading",{name:"Settings",exact:true})
  await expect(heading).toBeFocused()
  const outline=await heading.evaluate(node=>getComputedStyle(node).outlineStyle)
  expect(outline).not.toBe("none")
})

test("owner updates settings with current pins and sees the refreshed policy",async({page})=>{
  let policy={tip:"a".repeat(64),week:55,weekly_limit:3,next_weekly_limit:3,fast_seconds:120,nightly:false,
    used:2,registered_projects:2,transfers:{anthropic:attack,openai:"No permitted requests"}}
  const writes:unknown[]=[]
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    if(req.operation==="get_guarantees") return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:true,permitted_to_block:false,holds:[],ledger:[],data:{claims:{c:claim},findings:[],gaps:[],settings:policy}}})
    if(req.operation==="update_settings") {
      writes.push(req)
      policy={...policy,tip:"b".repeat(64),next_weekly_limit:req.settings.weekly_limit,fast_seconds:req.settings.fast_seconds,nightly:req.settings.nightly}
      return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:true,permitted_to_block:false,holds:[],ledger:[],data:{}}})
    }
    return route.fallback()
  })
  await page.setViewportSize({width:375,height:750})
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Settings",exact:true}).press("Enter")
  await expect(page.getByText("2 of 3 findings presented")).toBeVisible()
  await expect(page.getByText(/fresh biometric confirmation/)).toBeVisible()
  await expect(page.getByText(attack)).toBeVisible()
  expect(await page.locator("img").count()).toBe(0)
  expect((await new AxeBuilder({page}).analyze()).violations.map(v=>v.id)).toEqual([])
  expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
  await page.getByLabel("Finding allowance starting next week").fill("5")
  await page.getByLabel("Fast review target in seconds").fill("90")
  await page.getByLabel("Allow scheduled nightly sweeps").check()
  await page.getByRole("button",{name:"Update settings"}).click()
  await expect(page.getByLabel("Finding allowance starting next week")).toHaveValue("5")
  await expect(page.getByLabel("Fast review target in seconds")).toHaveValue("90")
  await expect(page.getByLabel("Allow scheduled nightly sweeps")).toBeChecked()
  expect(writes).toEqual([{format:"hypertrial-review/1",operation:"update_settings",expected_log:"before",settings:{tip:"a".repeat(64),week:55,weekly_limit:5,fast_seconds:90,nightly:true}}])
})

test("refused settings stay disabled until refresh and malformed settings cannot be changed",async({page})=>{
  let malformed=false
  let attempts=0
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    if(req.operation==="get_guarantees") return route.fulfill({json:{operation:req.operation,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:true,permitted_to_block:false,holds:[],ledger:[],data:{claims:{c:claim},findings:[],gaps:[],settings:{tip:malformed?"broken":"a".repeat(64),week:55,weekly_limit:3,next_weekly_limit:3,fast_seconds:120,nightly:false,used:0,registered_projects:1,transfers:{anthropic:"No",openai:"No"}}}}})
    if(req.operation==="update_settings") { attempts++; return route.fulfill({status:409}) }
    return route.fallback()
  })
  await page.goto(origin+"/#"+key)
  await page.getByRole("button",{name:"Settings",exact:true}).click()
  await page.getByLabel("Finding allowance starting next week").fill("1001")
  await page.getByRole("button",{name:"Update settings"}).click()
  expect(attempts).toBe(0)
  await page.getByLabel("Finding allowance starting next week").fill("2")
  await page.getByRole("button",{name:"Update settings"}).click()
  await expect(page.getByRole("alert")).toContainText("Settings unconfirmed")
  await expect(page.getByRole("button",{name:"Update settings"})).toBeDisabled()
  expect(attempts).toBe(1)
  malformed=true
  await page.getByRole("button",{name:"Refresh"}).click()
  await expect(page.getByText("Settings are unavailable. Refresh to try again.")).toBeVisible()
  await expect(page.getByRole("button",{name:"Update settings"})).toHaveCount(0)
})

test("late results remain visible while presentation is pending",async({page})=>{
  await page.route("**/review", async route=>{
    const req=route.request().postDataJSON()
    const data={claims:{c:claim},findings:[{kind:"behavior_changed",claim:"c",sentence:"Queue changed"}],gaps:[],
      timing:{observations:[{check:"chk-late",outcome:"failed",result_id:"late"}],initial_elapsed_ms:120001,first_result_status:"advisory",initial_within_budget:false,budget_seconds:120}}
    await route.fulfill({json:{operation:req.operation,data,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",
      owner_session:true,permitted_to_block:false,holds:[],ledger:[]}})
  })
  await page.goto(origin+"/#"+key)
  await expect(page.getByText(/First local result.*late/)).toBeVisible()
  await expect(page.getByText("chk-late",{exact:true})).toBeVisible()
  await expect(page.getByText("Independent confirmation or presentation pending")).toBeVisible()
  await expect(page.getByText("Behavior changed · Queue changed",{exact:true})).toBeVisible()
})

test("held agent drafts expose historical observations and handle missing receipts",async({page})=>{
  let incomplete = false
  await page.route("**/review", async route=>{
    const req=route.request().postDataJSON()
    const data={claims:{c:{...claim,approval_ready:false,status:"proposed",basis:"inferred"}},findings:[],gaps:[],
      onboarding:{existing_tests:{format:"hypertrial-existing-tests/1",tests:[{id:attack,outcome:"passed"}]},
        receipt:incomplete ? null : {format:"hypertrial-observation/1",outcome:"passed",control_outcome:"failed"}}}
    await route.fulfill({json:{operation:req.operation,data,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",
      owner_session:true,permitted_to_block:false,holds:["incomplete_update"],ledger:[]}})
  })
  await page.goto(origin+"/#"+key)
  await expect(page.getByText("On hold · incomplete update")).toBeVisible()
  await expect(page.getByText(attack,{exact:true})).toBeVisible()
  await expect(page.locator("img")).toHaveCount(0)
  await expect(page.getByText("Negative control",{exact:true})).toBeVisible()
  await expect(page.getByText("failed",{exact:true})).toBeVisible()
  incomplete=true
  await page.getByRole("button",{name:"Refresh"}).click()
  await expect(page.getByText("Draft observations are incomplete.")).toBeVisible()
  await expect(page.getByText("Negative control",{exact:true})).toHaveCount(0)
})

test("local reproductions stay separate from signed feedback and fail closed on changed authority", async ({page})=>{
  const local={format:"hypertrial-local-finding/1",claim:"c",check:"queue-capacity",case_sha256:key,
    assessment_sha256:"b".repeat(64),status:"reproduced_local_finding",reviewer_independence:"declared_unverified",
    independently_confirmed:false,permitted_to_block:false,permitted_to_publish:false,owner_approved:false}
  let held=false
  await page.route("**/review", async route=>{
    const req=route.request().postDataJSON()
    expect(req.allow_held_feedback).toBe(true)
    const data={claims:{c:claim},findings:[],gaps:[],feedback_held:true,...(held ? {local_findings_held:true} : {local_findings:[local]})}
    await route.fulfill({json:{operation:req.operation,data,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",
      owner_session:true,permitted_to_block:false,holds:[],ledger:[]}})
  })
  await page.goto(origin+"/#"+key)
  const heading=page.getByRole("heading",{name:"Reproduced local findings"})
  await expect(heading).toBeVisible()
  await expect(page.getByText(/Signed feedback and owner settings are on hold/)).toBeVisible()
  await expect(page.getByText(/declared independence, which remains unverified/)).toBeVisible()
  await expect(page.getByText("queue-capacity")).toBeVisible()
  await expect(page.getByRole("button",{name:"Fix",exact:true})).toHaveCount(0)
  local.independently_confirmed=true
  await page.getByRole("button",{name:"Refresh"}).click()
  await expect(page.getByText(/Local findings are on hold/)).toBeVisible()
  await expect(heading).toHaveCount(0)
  held=true
  await page.getByRole("button",{name:"Refresh"}).click()
  await expect(page.getByText(/Local findings are on hold/)).toBeVisible()
})

test("local review explains a verified difference and warns about incomplete cases and timing", async ({page})=>{
  const local={format:"hypertrial-local-finding/1",claim:"c",check:"queue-capacity",case_sha256:key,
    assessment_sha256:"b".repeat(64),status:"reproduced_local_finding",reviewer_independence:"declared_unverified",
    independently_confirmed:false,permitted_to_block:false,permitted_to_publish:false,owner_approved:false,
    difference:{expected:'{"raises":"QueueFull"}',observed:'{"returns":null}'}}
  await page.route("**/review", async route=>{
    const req=route.request().postDataJSON()
    const data=req.operation==="get_guarantees" ?
      {claims:{c:claim},findings:[],gaps:[],local_findings:[local],local_findings_incomplete:true,timing_held:true} :
      req.operation==="get_evidence" ? {claim,records:{},cited_text:{}} : {affected:[]}
    await route.fulfill({json:{operation:req.operation,data,format:req.format,target:"queue",network:"n",revision:"abc",log:"before",
      owner_session:true,permitted_to_block:false,holds:[],ledger:[]}})
  })
  await page.goto(origin+"/#"+key)
  await expect(page.getByText("Local findings are incomplete. A signed review is in progress and its finding is withheld.")).toBeVisible()
  await expect(page.getByText("Timing is unavailable. This review receives no timing credit.")).toBeVisible()
  await expect(page.getByText('{"raises":"QueueFull"}')).toBeVisible()
  await expect(page.getByText('{"returns":null}')).toBeVisible()
  await page.getByRole("button",{name:"View claim c",exact:true}).click()
  await expect(page.getByRole("heading",{name:"Claim detail"})).toBeVisible()
  await expect(page.getByText("Timing is unavailable. This review receives no timing credit.")).toBeVisible()
})

test("local finding details render bounded text and give a fallback for malformed differences", async ({page})=>{
  const local={format:"hypertrial-local-finding/1",claim:"c",check:"queue-capacity",case_sha256:key,
    assessment_sha256:"b".repeat(64),status:"reproduced_local_finding",reviewer_independence:"declared_unverified",
    independently_confirmed:false,permitted_to_block:false,permitted_to_publish:false,owner_approved:false,
    difference:{expected:attack,observed:"returned"}}
  await page.route("**/review", async route=>{
    const req=route.request().postDataJSON()
    await route.fulfill({json:{operation:req.operation,data:{claims:{c:claim},findings:[],gaps:[],local_findings:[local]},
      format:req.format,target:"queue",network:"n",revision:"abc",log:"before",owner_session:true,
      permitted_to_block:false,holds:[],ledger:[]}})
  })
  await page.goto(origin+"/#"+key)
  await expect(page.getByText(attack,{exact:true})).toBeVisible()
  await expect(page.locator("img")).toHaveCount(0)
  local.difference.expected="x".repeat(257)
  await page.getByRole("button",{name:"Refresh"}).click()
  await expect(page.getByText("The verified difference is unavailable in this view.")).toBeVisible()
})

test("preview shows the repaired history without owner actions",async({page})=>{
  const revisions=["a".repeat(40),"b".repeat(40),"c".repeat(40)]
  const networks=["a".repeat(64),"b".repeat(64),"c".repeat(64)]
  const history=revisions.map((revision,index)=>({revision,network:networks[index],observation:{
    label:"Observation from an unapproved draft",subject:"Queue.add",condition:"the queue is full",
    guarantee:"rejection preserves its contents",tests:[{id:"test_queue.QueueTests.test_rejects_full_queue",outcome:"passed"}],
    outcome:index===1 ? "failed" : "passed",comparison:["baseline","changed","repaired"][index],
    difference:index===1 ? {expected:"1",observed:"2"} : null,control_outcome:"failed",witness_reached:true,
    draft_sha256:key,log_sha256:key,snapshot_sha256:key,owner_approved:false,independently_confirmed:false,
    permitted_to_block:false,permitted_to_publish:false}}))
  let requested:string[]=[]
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    requested.push(req.operation)
    expect(["get_guarantees","get_evidence","change_impact"]).toContain(req.operation)
    const data=req.operation==="get_guarantees" ? {claims:{c:claim},findings:[],gaps:[],observation_history:history} :
      req.operation==="get_evidence" ? {claim,records:{},cited_text:{}} : {affected:[]}
    await route.fulfill({json:{operation:req.operation,data,format:req.format,target:"queue",network:networks[2],revision:revisions[2],log:"before",
      preview:true,owner_session:false,permitted_to_block:false,holds:["incomplete_update"],ledger:[]}})
  })
  await page.goto(origin+"/#"+key)
  await expect(page.getByText("Observation from an unapproved draft")).toBeVisible()
  await expect(page.getByText("On hold · incomplete update")).toBeVisible()
  await expect(page.getByText("repaired",{exact:true})).toBeVisible()
  await expect(page.getByText("test_queue.QueueTests.test_rejects_full_queue")).toBeVisible()
  await expect(page.getByRole("button",{name:"Decision inbox"})).toHaveCount(0)
  await expect(page.getByRole("button",{name:"Settings"})).toHaveCount(0)
  await expect(page.getByRole("button",{name:"Record decision"})).toHaveCount(0)
  await page.getByRole("button",{name:"View earlier observations"}).click()
  await expect(page.getByRole("heading",{name:"Observation history"})).toBeVisible()
  await expect(page.getByText("changed",{exact:true})).toBeVisible()
  await expect(page.getByText("1",{exact:true})).toBeVisible()
  await expect(page.getByText("2",{exact:true})).toBeVisible()
  await page.getByRole("button",{name:"View claim c"}).click()
  await expect(page.getByRole("heading",{name:"Claim detail"})).toBeVisible()
  await expect(page.getByRole("button",{name:"Record decision"})).toHaveCount(0)
  expect(requested).toContain("get_evidence")
})

test("preview holds unavailable, malformed and stale observations",async({page})=>{
  const revision="c".repeat(40), network="c".repeat(64)
  const observation={label:"Observation from an unapproved draft",subject:"Queue.add",condition:"full",guarantee:"preserve contents",
    tests:[{id:"test",outcome:"passed"}],outcome:"failed",comparison:"changed",difference:{expected:"1",observed:"2"},
    control_outcome:"failed",witness_reached:true,draft_sha256:key,log_sha256:key,snapshot_sha256:key,
    owner_approved:false,independently_confirmed:false,permitted_to_block:false,permitted_to_publish:false}
  const data:{claims:Record<string,typeof claim>, findings:unknown[], gaps:unknown[],
    observation_history:{revision:string,network:string,observation:typeof observation}[],observation_history_held?:boolean} =
    {claims:{c:claim},findings:[],gaps:[],observation_history:[{revision,network,observation}]}
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    await route.fulfill({json:{operation:req.operation,data,format:req.format,target:"queue",network,revision,log:"before",
      preview:true,owner_session:false,permitted_to_block:false,holds:["incomplete_update"],ledger:[]}})
  })
  await page.goto(origin+"/#"+key)
  await expect(page.getByText("Observation from an unapproved draft")).toBeVisible()
  observation.difference.expected="x".repeat(257)
  await page.getByRole("button",{name:"Refresh"}).click()
  await expect(page.getByText(/Observation history is unavailable/)).toBeVisible()
  observation.difference.expected="1"
  data.observation_history[0]!.revision="stale"
  await page.getByRole("button",{name:"Refresh"}).click()
  await expect(page.getByText(/Observation history is unavailable/)).toBeVisible()
  data.observation_history[0]!.revision=revision
  data.observation_history_held=true
  await page.getByRole("button",{name:"Refresh"}).click()
  await expect(page.getByText(/Observation history is unavailable/)).toBeVisible()
})

test("preview shows a current mismatch with the passing test and no approval",async({page})=>{
  const revision="b".repeat(40), network="b".repeat(64)
  const observation={label:"Observation from an unapproved draft",subject:"Queue.add",condition:"the queue is full",
    guarantee:"rejection preserves its contents",tests:[{id:"test_queue.QueueTests.test_rejects_full_queue",outcome:"passed"}],
    outcome:"failed",comparison:"changed",difference:{expected:"1",observed:"2"},control_outcome:"failed",witness_reached:true,
    draft_sha256:key,log_sha256:key,snapshot_sha256:key,owner_approved:false,independently_confirmed:false,
    permitted_to_block:false,permitted_to_publish:false}
  await page.route("**/review",async route=>{
    const req=route.request().postDataJSON()
    await route.fulfill({json:{operation:req.operation,data:{claims:{c:claim},findings:[],gaps:[],
      observation_history:[{revision,network,observation}]},format:req.format,target:"queue",network,revision,log:"before",
      preview:true,owner_session:false,permitted_to_block:false,holds:["incomplete_update"],ledger:[]}})
  })
  await page.setViewportSize({width:375,height:750})
  await page.goto(origin+"/#"+key)
  await expect(page.getByText("Observation from an unapproved draft")).toBeVisible()
  await expect(page.getByText("test_queue.QueueTests.test_rejects_full_queue")).toBeVisible()
  await expect(page.getByText("passed",{exact:true})).toBeVisible()
  await expect(page.getByText("1",{exact:true})).toBeVisible()
  await expect(page.getByText("2",{exact:true})).toBeVisible()
  await expect(page.getByText(/intent and source support are unreviewed/)).toBeVisible()
  expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
  expect((await new AxeBuilder({page}).analyze()).violations.map(v=>v.id)).toEqual([])
})
