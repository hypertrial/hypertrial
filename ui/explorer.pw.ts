import {test, expect, type Page} from "@playwright/test"
import AxeBuilder from "@axe-core/playwright"
import {readFileSync} from "node:fs"
import {resolve} from "node:path"

const origin = "http://127.0.0.1:9901"
const secret = "a".repeat(64)
const recorded = JSON.parse(readFileSync(resolve("../engine/examples/python-queue/review.json"), "utf8"))
const subjects = [
  {id:"full",title:"At capacity means full",subject:"Queue.full",condition:"at capacity",guarantee:"the queue is full"},
  {id:"reject",title:"Full queues reject new items",subject:"Queue.reject",condition:"the queue is full",guarantee:"new items are rejected"},
  {id:"preserve",title:"Rejection preserves size",subject:"Queue.enqueue",condition:"an enqueue is rejected",guarantee:"the size is unchanged"},
  {id:"size",title:"Size stays within capacity",subject:"Queue.size",condition:"after enqueue",guarantee:"size stays within capacity"},
  {id:"free",title:"Free space stays at zero",subject:"Queue.remaining",condition:"after rejection",guarantee:"free space stays at zero"},
  {id:"safe",title:"Capacity invariant",subject:"Queue.invariant",condition:"after mutation",guarantee:"capacity is respected"},
]
const dependencies = [
  {prerequisite:"full",dependent:"preserve"}, {prerequisite:"reject",dependent:"preserve"},
  {prerequisite:"preserve",dependent:"size"}, {prerequisite:"preserve",dependent:"free"},
  {prerequisite:"size",dependent:"safe"}, {prerequisite:"free",dependent:"safe"},
]
const graph = {source:"recording",name:"Prerecorded synthetic queue",dependencies:[],observation_claim:"draft-claim",sizes:[1,2,1],
  example:{focus:"preserve",claims:subjects,dependencies}}
type Recording = typeof recorded
async function serve(page:Page, mutate:(responses:Recording)=>void = ()=>{}, delayEvidence?:()=>Promise<void>) {
  const responses:Recording = structuredClone(recorded)
  responses.get_guarantees.data.explorer = structuredClone(graph)
  mutate(responses)
  const operations:string[] = []
  const outside:string[] = []
  await page.route("**/*", async route=>{
    const url = new URL(route.request().url())
    if (url.origin !== origin) { outside.push(url.origin); return route.abort() }
    if (url.pathname !== "/review") {
      const asset = url.pathname === "/" ? "index.html" : url.pathname.slice(1)
      return route.fulfill({path:resolve("public",asset)})
    }
    expect(route.request().headers()["x-session"]).toBe(secret)
    const req=route.request().postDataJSON()
    operations.push(req.operation)
    if (req.operation === "get_evidence" && delayEvidence) await delayEvidence()
    const response=responses[req.operation]
    if (!response) return route.fulfill({status:409})
    return route.fulfill({json:response})
  })
  await page.goto(origin+"/#"+secret)
  return {responses,operations,outside}
}

// The queue recording has one claim. Evidence nodes cannot be presented as
// dependencies, and the comparison belongs to its own verified revision.
test("recorded queue opens on the repair and retains the earlier mismatch",async({page})=>{
  await page.setViewportSize({width:1229,height:800}) // 1536px MacBook viewport at 125%
  const {operations,outside}=await serve(page)
  await expect(page.getByText(/Prerecorded synthetic queue/).first()).toBeVisible()
  await expect(page.getByText("Observation from an unapproved draft").first()).toBeVisible()
  await expect(page.getByText(/repaired/i).first()).toBeVisible()
  await expect(page.getByText(/expected 1/i).first()).toBeVisible()
  await expect(page.getByText(/observed 2|saw 2/i).first()).toBeVisible()
  await expect(page.getByText(/unapproved/i).first()).toBeVisible()
  await expect(page.getByRole("button",{name:/Rejection preserves size/})).toHaveCount(1)
  await expect(page.getByRole("button",{name:/Show more (prerequisites|dependents)/})).toHaveCount(0)
  await page.getByRole("button",{name:/Change.*ba1d610/i}).click()
  await expect(page.getByText(/ba1d610/).first()).toBeVisible()
  await expect(page.getByText(/269f0b2/).first()).toBeVisible()
  await expect(page.getByText(/expected 1/i).first()).toBeVisible()
  await expect(page.getByText(/observed 2|saw 2/i).first()).toBeVisible()
  await expect(page.getByText(/evidence.*(unavailable|current revision)|current.*evidence/i).first()).toBeVisible()
  await expect(page.locator("form")).toHaveCount(0)
  expect(operations.every(o=>["get_guarantees","get_evidence","change_impact","replay_history"].includes(o))).toBe(true)
  expect(outside).toEqual([])
  expect(page.url()).toBe(origin+"/")
  expect((await new AxeBuilder({page}).analyze()).violations.map(v=>({id:v.id,nodes:v.nodes.map(n=>({html:n.html, failure:n.failureSummary}))}))).toEqual([])
})

test("the illustrative graph preserves direct relationships and contains no execution results",async({page})=>{
  const {operations}=await serve(page)
  await page.getByLabel("Example").selectOption({label:"Illustrative network"})
  await expect(page.getByText(/illustrat/i).first()).toBeVisible()
  await expect(page.getByRole("button",{name:/Rejection preserves size/})).toBeVisible()
  await expect(page.getByText(/not run/i).first()).toBeVisible()
  await expect(page.getByText(/unapproved/i).first()).toBeVisible()
  await expect(page.getByText(/expected 1/i)).toHaveCount(0)
  const canvas=page.getByRole("region",{name:/Claim graph/})
  await expect(canvas.getByRole("button",{name:/At capacity means full|Full queues reject new items|Rejection preserves size|Size stays within capacity|Free space stays at zero|Capacity invariant/})).toHaveCount(6)
  await expect(canvas.locator("path[marker-end]")).toHaveCount(6)
  await page.getByRole("button",{name:"List",exact:true}).click()
  await expect(page.getByText("At capacity means full").first()).toBeVisible()
  await expect(page.getByText("Size stays within capacity").first()).toBeVisible()
  await expect(page.getByText("Free space stays at zero").first()).toBeVisible()
  const selectedRow = page.getByRole("listitem").filter({has:page.getByRole("button",{name:/Rejection preserves size/})})
  await expect(selectedRow).toContainText("Prerequisites: At capacity means full, Full queues reject new items")
  await expect(selectedRow).toContainText("Size stays within capacity")
  await expect(selectedRow).toContainText("Free space stays at zero")
  await expect(selectedRow).not.toContainText("Capacity invariant")
  await page.getByRole("button",{name:"Graph",exact:true}).click()
  await expect(page.getByRole("button",{name:/Capacity invariant/})).toBeVisible()
  await page.getByRole("button",{name:"Focus on selected claim"}).click()
  await page.getByRole("button",{name:"Show more dependents (1 hidden)"}).click()
  await expect(page.getByRole("button",{name:/Capacity invariant/})).toHaveCount(1)
  await page.getByRole("button",{name:/Size stays within capacity/}).press("Enter")
  await expect(page.getByText("Size stays within capacity").first()).toBeVisible()
  await page.getByRole("button",{name:"Focus on selected claim"}).click()
  await page.keyboard.press("Escape")
  await expect(page.getByRole("button",{name:/Rejection preserves size/})).toBeVisible()
  expect(operations.filter(o=>o==="get_guarantees")).toHaveLength(1)
})

test("missing relationship information and held history remain unavailable",async({page})=>{
  await serve(page, responses=>{
    responses.get_guarantees.data.explorer.dependencies = null
    responses.get_guarantees.data.observation_history_held = true
    delete responses.get_guarantees.data.observation_history
  })
  await expect(page.getByText(/(lineage|relationships|dependencies).*(unavailable|unknown)/i).first()).toBeVisible()
  await expect(page.getByText(/(history|observation).*(unavailable|incomplete)/i).first()).toBeVisible()
  await expect(page.getByText(/repaired/i)).toHaveCount(0)
  await expect(page.getByText(/zero (dependencies|dependents)/i)).toHaveCount(0)
})

test("preview is keyboard accessible on a narrow window without external requests",async({page})=>{
  await page.setViewportSize({width:375,height:700})
  await page.emulateMedia({reducedMotion:"reduce"})
  const {outside}=await serve(page)
  await page.getByRole("button",{name:"Find a claim"}).press("Enter")
  const search=page.getByRole("textbox",{name:/search|find/i})
  await expect(search).toBeFocused()
  await search.fill("WaitingQueue.enqueue")
  await expect(page.getByText(/WaitingQueue.enqueue/).first()).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(page.getByRole("button",{name:"Find a claim"})).toBeFocused()
  expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
  expect(outside).toEqual([])
  expect((await new AxeBuilder({page}).analyze()).violations.map(v=>({id:v.id,nodes:v.nodes.map(n=>({html:n.html, failure:n.failureSummary}))}))).toEqual([])
  await expect(page.locator("form")).toHaveCount(0)
})

test("evidence with a different revision or network is not shown as the selected claim",async({page})=>{
  await serve(page, responses=>{
    responses.get_evidence.network="f".repeat(64)
    responses.get_evidence.data.claim.sentence="STALE DETAIL MUST NOT APPEAR"
  })
  await page.getByRole("button",{name:"Evidence",exact:true}).last().click()
  await expect(page.getByText(/(evidence|detail).*(unavailable|changed|stale)/i).first()).toBeVisible()
  await expect(page.getByText("STALE DETAIL MUST NOT APPEAR")).toHaveCount(0)
})

test("stored projects never offer the illustrative example switcher",async({page})=>{
  await serve(page, responses=>{
    responses.get_guarantees.data.explorer.source="stored"
    responses.get_guarantees.data.explorer.name="local-project"
    delete responses.get_guarantees.data.explorer.example
    delete responses.get_guarantees.data.explorer.sizes
  })
  await expect(page.getByText(/stored project/i).first()).toBeVisible()
  await expect(page.getByLabel("Example")).toHaveCount(0)
  await expect(page.getByText(/local-project/i).first()).toBeVisible()
})

// An in-flight response from the recorded review cannot overwrite a new example.
test("switching examples discards a late evidence response",async({page})=>{
  let release!:()=>void
  const delayed=new Promise<void>(resolve=>{release=resolve})
  const evidenceStarted=page.waitForRequest(r=>r.url().endsWith("/review") && r.postDataJSON()?.operation==="get_evidence")
  await serve(page, responses=>{responses.get_evidence.data.claim.sentence="OLD EVIDENCE MUST NOT APPEAR"},()=>delayed)
  await evidenceStarted
  await page.getByLabel("Example").selectOption({label:"Illustrative network"})
  release()
  await expect(page.getByText(/no execution/i).first()).toBeVisible()
  await page.getByRole("button",{name:"Evidence",exact:true}).last().click()
  await expect(page.getByText(/no execution evidence/i)).toBeVisible()
  await expect(page.getByText("OLD EVIDENCE MUST NOT APPEAR")).toHaveCount(0)
})

test("a longer comparable history summarizes the last change and can inspect earlier observations",async({page})=>{
  await serve(page, responses=>{
    const data=responses.get_guarantees.data
    const [a,b,c]=data.observation_history
    const repeated=(source:any,revision:string,network:string,comparison:string)=>{
      const row=structuredClone(source)
      row.revision=revision
      row.network=network
      row.observation.comparison=comparison
      return row
    }
    data.observation_history=[
      repeated(a,"1".repeat(40),"1".repeat(64),"baseline"),
      repeated(b,"2".repeat(40),"2".repeat(64),"changed"),
      repeated(c,"3".repeat(40),"3".repeat(64),"repaired"),
      repeated(c,"4".repeat(40),"4".repeat(64),"unchanged"),
      repeated(c,responses.get_guarantees.revision,responses.get_guarantees.network,"unchanged"),
    ]
    data.explorer.sizes=[1,2,1,1,1]
  })
  const inspector=page.getByRole("region",{name:"Inspector"})
  await expect(inspector.getByText(/repaired/i).first()).toBeVisible()
  await expect(inspector.getByText(/expected 1/i).first()).toBeVisible()
  await expect(inspector.getByText(/observed 2|saw 2/i).first()).toBeVisible()
  await page.getByLabel("All observations").selectOption("2")
  await expect(inspector.getByText(/3333333/).first()).toBeVisible()
  await expect(page.getByText(/269f0b2/).first()).toBeVisible()
  await expect(page.getByText(/evidence.*unavailable.*earlier revision/i).first()).toBeVisible()
})

// A current pass must not turn into a repair when the failed predecessor is absent.
test("a missing failed predecessor cannot be shown as a repair",async({page})=>{
  await serve(page, responses=>{
    const data=responses.get_guarantees.data
    data.observation_history.splice(1,1)
    data.explorer.sizes=[1,1]
  })
  await expect(page.getByText(/(history|observation).*(unavailable|incomplete)/i).first()).toBeVisible()
  await expect(page.getByText(/repaired/i)).toHaveCount(0)
  await expect(page.getByText(/expected 1/i)).toHaveCount(0)
})

for (const corruption of ["witness", "control"] as const) {
  test(`a broken ${corruption} cannot support the recorded repair`,async({page})=>{
    await serve(page, responses=>{
      const failure=responses.get_guarantees.data.observation_history[1].observation
      if (corruption==="witness") failure.witness_reached=false
      else failure.control_outcome="passed"
    })
    await expect(page.getByText(/(history|observation).*(unavailable|incomplete)/i).first()).toBeVisible()
    await expect(page.getByText(/repaired/i)).toHaveCount(0)
  })
}

test("view changes reuse the pinned review and selected claim evidence",async({page})=>{
  const {operations}=await serve(page)
  await expect(page.getByRole("button",{name:/Rejection preserves size/})).toBeVisible()
  await page.getByRole("button",{name:"Changes",exact:true}).click()
  await page.getByRole("button",{name:"List",exact:true}).click()
  await page.getByRole("button",{name:"Graph",exact:true}).click()
  await page.getByRole("button",{name:"Evidence",exact:true}).first().click()
  await page.getByRole("button",{name:/Rejection preserves size/}).click()
  await expect(page.getByText(/repaired/i).first()).toBeVisible()
  expect(operations.filter(o=>o==="get_guarantees")).toHaveLength(1)
  expect(operations.filter(o=>o==="get_evidence")).toHaveLength(1)
})

test("a claim selected from List remains visible and selected when returning to Graph",async({page})=>{
  await serve(page)
  await page.getByLabel("Example").selectOption({label:"Illustrative network"})
  await page.getByRole("button",{name:"List",exact:true}).click()
  await page.getByRole("button",{name:/Capacity invariant/}).click()
  await page.getByRole("button",{name:"Graph",exact:true}).click()
  const selected=page.getByRole("button",{name:/Capacity invariant/})
  await expect(selected).toBeVisible()
  await expect(selected).toHaveAttribute("aria-current","true")
})

test("an earlier observation shows its own subject when a changed draft makes the latest revision incomparable",async({page})=>{
  await serve(page,responses=>{
    const data=responses.get_guarantees.data
    data.explorer.source="stored"
    delete data.explorer.example
    delete data.explorer.sizes
    for (const row of data.observation_history.slice(0,2)) {
      row.observation.subject="legacy.Queue.push"
      row.observation.condition="legacy queue is full"
      row.observation.guarantee="legacy enqueue has no side effect"
      row.observation.draft_sha256="d".repeat(64)
    }
    data.observation_history[2].observation.comparison="incomparable"
  })
  await page.getByRole("button",{name:/Earlier.*ba1d610/i}).click()
  const inspector=page.getByRole("region",{name:"Inspector"})
  await expect(inspector.getByText("legacy.Queue.push")).toBeVisible()
  await expect(inspector.getByText(/legacy queue is full/)).toBeVisible()
  await expect(inspector.getByText(/legacy enqueue has no side effect/).first()).toBeVisible()
  await expect(inspector.getByText("waiting_queue.WaitingQueue.enqueue")).toHaveCount(0)
  await expect(page.getByText(/Graph 269f0b2/)).toBeVisible()
})

test("an incomplete current observation keeps raw control and witness flags unverified",async({page})=>{
  await serve(page,responses=>{
    const observation=responses.get_guarantees.data.observation_history[2].observation
    observation.outcome="incomplete"
    observation.comparison="incomparable"
    // The underlying receipt still contains these raw flags.
    observation.control_outcome="failed"
    observation.witness_reached=true
  })
  await expect(page.getByRole("button",{name:/Rejection preserves size/})).toContainText(/incomplete/i)
  await page.getByRole("button",{name:"Evidence",exact:true}).last().click()
  await expect(page.getByText("Control and witness are unverified.")).toBeVisible()
  await expect(page.getByText("Negative control failed as expected.")).toHaveCount(0)
  await expect(page.getByText("Witness reached the target.")).toHaveCount(0)
})

test("the laptop header and comparison fit together at compact desktop widths",async({page})=>{
  await page.setViewportSize({width:1512,height:812})
  await serve(page)
  await expect(page.locator(".gx-node")).toHaveCount(4)
  for (const width of [1210,1152,1080]) {
    await page.setViewportSize({width,height:650})
    await expect.poll(()=>page.locator(".gx-host").evaluate(host=>{
      const box=host.getBoundingClientRect()
      return [...host.querySelectorAll(".gx-node")].every(node=>{
        const card=node.getBoundingClientRect()
        return card.left>=box.left-1 && card.right<=box.right+1
      })
    })).toBe(true)
    const layout=await page.evaluate(()=>{
      const height=(s:string)=>document.querySelector(s)!.getBoundingClientRect().height
      return {
        brand:document.querySelector(".ex .brand")!.scrollHeight,
        refresh:height(".ex-refresh"),
        comparison:document.querySelector(".ex-history table")!.getBoundingClientRect().bottom,
        width:document.documentElement.scrollWidth
      }
    })
    expect(layout.brand).toBeLessThan(36)
    expect(layout.refresh).toBeLessThan(40)
    expect(layout.comparison).toBeLessThanOrEqual(650)
    expect(layout.width).toBeLessThanOrEqual(width)
  }
})

// Multiple independent drafts share the revision and test run, but retain
// their own observation history and evidence. No dependency edges are added.
async function serveIndependentClaims(page:Page, corrupt = false, manyTests = false, edit?:(summary:any,details:any)=>void, count = 2) {
  const responses:Recording = structuredClone(recorded)
  const summary = responses.get_guarantees.data
  const originalClaim = summary.claims["draft-claim"]
  const originalHistory = summary.observation_history
  const originalOnboarding = summary.onboarding
  const originalEvidence = responses.get_evidence
  const details:Record<string,any> = {}
  const claims:Record<string,any> = {}
  const histories:Record<string,any> = {}
  const onboarding:Record<string,any> = {}
  for (const n of Array.from({length:count},(_,i)=>i+1)) {
    const id=`draft-${n}-claim`
    const subject=`example.Queue.behavior${n}`
    const condition=`condition ${n}`
    const guarantee=`Guarantee ${n}`
    const rename=(value:any)=>JSON.parse(JSON.stringify(value).replaceAll('draft-',`draft-${n}-`))
    const claim=rename(originalClaim)
    Object.assign(claim,{id,subject,statement:{subject,condition,guarantee}})
    const rows=structuredClone(originalHistory)
    for (const row of rows) Object.assign(row.observation,{subject,condition,guarantee,draft_sha256:n.toString(16).repeat(64)})
    if (n>=2) for (const [i,row] of rows.entries()) {
      row.observation.outcome="passed"
      row.observation.difference=null
      row.observation.comparison=i===0?"baseline":"unchanged"
      row.observation.log_sha256=((n+2)%16).toString(16).repeat(64)
    }
    if (manyTests) for (const row of rows) row.observation.tests=Array.from({length:145},(_,i)=>({id:`tests/test_case.py::test_value[${i}]`,outcome:"passed"}))
    const receipt=structuredClone(originalOnboarding.receipt)
    receipt.evidence_sha256=rows.at(-1).observation.log_sha256
    const evidence=rename(originalEvidence)
    evidence.data.claim=claim
    evidence.data.records[id]=claim
    evidence.data.records[`source-${n}`]={type:"source",id:`source-${n}`,revision:responses.get_guarantees.revision,path:`tests/test_${n}.py`,lines:{start:3,end:9}}
    evidence.data.cited_text[`source-${n}`]="Test source"
    evidence.data.records[`draft-${n}-result`].log_digest=corrupt && n===2 ? "f".repeat(64) : receipt.evidence_sha256
    claims[id]=claim
    histories[id]=rows
    onboarding[id]={draft_sha256:n.toString(16).repeat(64),receipt,title:`Guarantee ${n}`,limits:`Sampled condition ${n}`}
    details[id]=evidence
  }
  summary.claims=claims
  summary.explorer={source:"stored",name:"local-project",dependencies:[],observation_claim:null}
  summary.observation_histories=histories
  delete summary.observation_history
  summary.onboarding={claims:onboarding,existing_tests:originalOnboarding.existing_tests,collection:"Default test discovery may exclude configured paths."}
  edit?.(summary,details)
  const operations:string[]=[]
  await page.route("**/*",async route=>{
    const url=new URL(route.request().url())
    if(url.origin!==origin) return route.abort()
    if(url.pathname!=="/review") return route.fulfill({path:resolve("public",url.pathname==="/"?"index.html":url.pathname.slice(1))})
    const req=route.request().postDataJSON()
    operations.push(req.operation+(req.claim?":"+req.claim:""))
    const response=req.operation==="get_evidence"?details[req.claim]:responses[req.operation]
    if(!response) return route.fulfill({status:409})
    return route.fulfill({json:response})
  })
  await page.goto(origin+"/#"+secret)
  return {summary,operations}
}

test("independent stored claims are discoverable with their own histories and evidence",async({page})=>{
  await page.setViewportSize({width:1210,height:650})
  const {operations}=await serveIndependentClaims(page)
  await expect(page.getByRole("button",{name:"Graph",exact:true})).toHaveAttribute("aria-pressed","true")
  await page.getByRole("button",{name:"List",exact:true}).click()
  await expect(page.getByRole("button",{name:"Claim: Guarantee 1"})).toBeVisible()
  await page.getByRole("button",{name:"Claim: Guarantee 2"}).click()
  const inspector=page.getByRole("region",{name:"Inspector"})
  await expect(inspector.getByRole("heading",{name:"Guarantee 2"})).toBeVisible()
  await expect(inspector.getByText("example.Queue.behavior2")).toBeVisible()
  await expect(inspector.getByText("condition 2. Guarantee 2.")).toBeVisible()
  await expect(page.getByText("No recorded claim dependencies.")).toBeVisible()
  await expect(inspector.getByText(/unchanged/i)).toBeVisible()
  await expect(inspector.getByText(/expected 1/i)).toHaveCount(0)
  await inspector.getByRole("button",{name:"Evidence",exact:true}).click()
  await expect(inspector.getByText(/Check steps/)).toBeVisible()
  await expect(inspector.getByText("Source · tests/test_2.py:3–9")).toBeVisible()
  await expect(inspector.getByText(/Evidence identifiers/)).toBeVisible()
  expect(operations.filter(o=>o==="get_evidence:draft-2-claim")).toHaveLength(1)
  await page.getByRole("button",{name:"Claim: Guarantee 1"}).click()
  await expect(inspector.getByText(/expected 1/i)).toBeVisible()
  await expect(page.getByLabel("Example")).toHaveCount(0)
  expect((await new AxeBuilder({page}).analyze()).violations).toEqual([])
})

test("a different claim's evidence cannot be accepted as the selected result",async({page})=>{
  await serveIndependentClaims(page,true)
  await page.getByRole("button",{name:"List",exact:true}).click()
  await page.getByRole("button",{name:"Claim: Guarantee 2"}).click()
  const inspector=page.getByRole("region",{name:"Inspector"})
  await inspector.getByRole("button",{name:"Evidence",exact:true}).click()
  await expect(inspector.getByText(/Evidence unavailable/)).toBeVisible()
  await expect(inspector.getByText(/Check steps/)).toHaveCount(0)
})


test("a large native suite is summarized and its cases remain inspectable",async({page})=>{
  await serveIndependentClaims(page,false,true)
  const inspector=page.getByRole("region",{name:"Inspector"})
  await expect(inspector.getByText("Sampled condition 1")).toBeVisible()
  await inspector.getByRole("button",{name:"Evidence",exact:true}).click()
  await expect(inspector.getByText("Default test discovery may exclude configured paths.")).toBeVisible()
  await inspector.getByText("145 tests · 145 passed · 0 failed · 0 incomplete").click()
  await expect(inspector.getByText("Pass · tests/test_case.py::test_value[144]")).toBeVisible()
})

test("the independent claim list remains usable with a keyboard in the narrow drawer",async({page})=>{
  await page.setViewportSize({width:375,height:700})
  await page.emulateMedia({reducedMotion:"reduce"})
  await serveIndependentClaims(page)
  await page.getByRole("button",{name:"List",exact:true}).click()
  await page.getByRole("button",{name:"Claim: Guarantee 2"}).press("Enter")
  const drawer=page.getByRole("dialog",{name:"Claim inspector"})
  await expect(drawer.getByRole("heading",{name:"Guarantee 2"})).toBeVisible()
  await drawer.getByRole("button",{name:"Close"}).press("Enter")
  await expect(drawer).not.toBeVisible()
  expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
})


test("resizing the independent claim list keeps content within the narrow viewport",async({page})=>{
  await page.setViewportSize({width:1210,height:650})
  await serveIndependentClaims(page)
  await page.getByRole("button",{name:"List",exact:true}).click()
  await page.setViewportSize({width:390,height:700})
  await expect.poll(()=>page.locator(".gx-viewport").evaluate(e=>e.scrollWidth-e.clientWidth)).toBeLessThanOrEqual(1)
  const buttons=await page.locator(".ex-find,.ex-refresh").evaluateAll(nodes=>nodes.map(n=>n.getBoundingClientRect().top))
  expect(buttons[0]).toEqual(buttons[1])
  await expect.poll(()=>page.locator(".ex-name").evaluate(n=>n.scrollWidth<=n.clientWidth)).toBe(true)
})


test("a current mismatch takes initial focus over an unchanged first claim",async({page})=>{
  await serveIndependentClaims(page,false,false,(summary,details)=>{
    const first=summary.observation_histories["draft-1-claim"]
    const second=summary.observation_histories["draft-2-claim"]
    for (const [i,row] of first.entries()) { row.observation.comparison=i===0?"baseline":"unchanged"; row.observation.outcome="passed"; row.observation.difference=null }
    const last=second.at(-1).observation
    last.outcome="failed";last.comparison="changed";last.difference={expected:"1",observed:"2"}
    details["draft-2-claim"].data.records["draft-2-result"].outcome="failed"
  })
  await expect(page.getByRole("region",{name:"Inspector"}).getByRole("heading",{name:"Guarantee 2"})).toBeVisible()
  await expect(page.getByRole("region",{name:"Inspector"}).getByText("Expected 1")).toBeVisible()
})

test("long valid draft text remains visible",async({page})=>{
  const long="x".repeat(5000)
  await serveIndependentClaims(page,false,false,(summary,details)=>{
    const id="draft-1-claim"
    summary.claims[id].statement.condition=long
    for(const row of summary.observation_histories[id]) row.observation.condition=long
    details[id].data.claim.statement.condition=long
    details[id].data.records[id].statement.condition=long
  })
  const inspector=page.getByRole("region",{name:"Inspector"})
  await expect(inspector.getByText(long,{exact:false})).toBeVisible()
  await expect(inspector.getByText(/history is unavailable/i)).toHaveCount(0)
})


test("narrow drawer restores focus to the selected claim after evidence loads",async({page})=>{
  await page.setViewportSize({width:390,height:700})
  const {operations}=await serveIndependentClaims(page)
  await page.getByRole("button",{name:"List",exact:true}).click()
  const claim=page.getByRole("button",{name:"Claim: Guarantee 2"})
  await claim.focus()
  await claim.press("Enter")
  await expect.poll(()=>operations.includes("get_evidence:draft-2-claim")).toBe(true)
  await page.getByRole("dialog",{name:"Claim inspector"}).getByRole("button",{name:"Evidence",exact:true}).click()
  await expect(page.getByRole("dialog",{name:"Claim inspector"}).getByText(/Check steps/)).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(claim).toBeFocused()
  await page.keyboard.press("Tab")
  await expect(claim).not.toBeFocused()
  expect(await page.evaluate(()=>document.activeElement?.tagName)).not.toBe("BODY")
})

for (const count of [6,11]) {
  test(`the default graph shows all ${count} independent claims and their current status`,async({page})=>{
    await page.setViewportSize({width:1210,height:650})
    const {operations}=await serveIndependentClaims(page,false,false,undefined,count)
    const canvas=page.getByRole("region",{name:/Claim graph/})
    await expect(page.getByRole("button",{name:"Graph",exact:true})).toHaveAttribute("aria-pressed","true")
    await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(count)
    await expect.poll(()=>canvas.evaluate((viewport,expected)=>{
      const box=viewport.getBoundingClientRect()
      const cards=[...viewport.querySelectorAll<HTMLElement>(".gx-node")]
      return cards.length===expected && cards.every(card=>{
        const r=card.getBoundingClientRect()
        return r.left>=box.left-1 && r.right<=box.right+1 && r.top>=box.top-1 && r.bottom<=box.bottom+1
      })
    },count)).toBe(true)
    await expect(page.locator(".ex-counts")).toContainText(`${count} claims`)
    await expect(page.locator(".ex-counts")).toContainText(`${count} passed`)
    await expect(page.locator(".ex-counts")).toContainText(`${count} drafts`)
    await expect(canvas.locator("path[marker-end]")).toHaveCount(0)

    // Selecting another card updates the inspector without hiding its peers.
    await canvas.getByRole("button",{name:/Guarantee 2/}).click()
    await expect(page.getByRole("region",{name:"Inspector"}).getByRole("heading",{name:"Guarantee 2"})).toBeVisible()
    await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(count)
    await page.getByRole("button",{name:/Baseline.*19d57be/}).click()
    await expect(page.locator(".ex-counts")).toContainText(`${count} passed`)
    await page.getByRole("button",{name:/Current.*269f0b2/}).click()
    await page.getByRole("button",{name:"Focus on selected claim"}).click()
    await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(1)
    await expect(page.locator(".ex-counts")).toContainText(`${count} claims`)
    await page.getByRole("button",{name:"Show all"}).click()
    await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(count)
    await expect(canvas.getByRole("button",{name:/Guarantee 2/})).toHaveAttribute("aria-current","true")

    await page.getByRole("button",{name:"Focus on selected claim"}).click()
    await page.keyboard.press("Escape")
    await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(count)
    await page.getByRole("button",{name:"List",exact:true}).click()
    await expect(page.getByRole("button",{name:/Claim: Guarantee \d+/})).toHaveCount(count)
    await expect(page.locator(".ex-counts")).toContainText(`${count} claims`)
    expect(operations.filter(o=>o==="get_guarantees")).toHaveLength(1)
  })
}

test("overview totals count current execution outcomes, including unavailable evidence",async({page})=>{
  await serveIndependentClaims(page,false,false,(summary,details)=>{
    const fail=summary.observation_histories["draft-2-claim"].at(-1).observation
    fail.outcome="failed";fail.comparison="changed";fail.difference={expected:"1",observed:"2"}
    details["draft-2-claim"].data.records["draft-2-result"].outcome="failed"
    const incomplete=summary.observation_histories["draft-3-claim"].at(-1).observation
    incomplete.outcome="incomplete";incomplete.comparison="incomparable";incomplete.difference=null
    delete summary.observation_histories["draft-4-claim"]
  },6)
  const counts=page.locator(".ex-counts")
  await expect(counts).toContainText("6 claims")
  await expect(counts).toContainText("3 passed")
  await expect(counts).toContainText("1 failed")
  await expect(counts).toContainText("1 incomplete")
  await expect(counts).toContainText("1 unavailable")
  await expect(counts).toContainText("6 drafts")
  await page.getByRole("button",{name:"Evidence",exact:true}).first().click()
  await expect(counts).toContainText("3 passed")
  await page.getByRole("button",{name:"List",exact:true}).click()
  await expect(counts).toContainText("1 unavailable")
})

test("eleven independent claims remain reachable by keyboard in the narrow graph",async({page})=>{
  await page.setViewportSize({width:390,height:700})
  await page.emulateMedia({reducedMotion:"reduce"})
  await serveIndependentClaims(page,false,false,undefined,11)
  await expect(page.getByRole("button",{name:"Graph",exact:true})).toHaveAttribute("aria-pressed","true")
  await page.getByRole("button",{name:"Find a claim"}).press("Enter")
  await page.getByRole("textbox",{name:/search|find/i}).fill("Guarantee 11")
  await page.getByRole("dialog").getByRole("button",{name:/Guarantee 11/}).press("Enter")
  const drawer=page.getByRole("dialog",{name:"Claim inspector"})
  await expect(drawer.getByRole("heading",{name:"Guarantee 11"})).toBeVisible()
  await drawer.getByRole("button",{name:"Close"}).press("Enter")
  await expect(drawer).not.toBeVisible()
  const selected=page.getByRole("region",{name:/Claim graph/}).getByRole("button",{name:/Guarantee 11/})
  await expect(selected).toBeFocused()
  await page.keyboard.press("Tab")
  await expect(selected).not.toBeFocused()
  expect(await page.evaluate(()=>document.activeElement?.tagName)).toBe("BUTTON")
  await expect(page.locator(".ex-counts")).toContainText("11 claims")
  expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
})

test("searching outside a focused neighborhood reveals the selection and Escape restores focus",async({page})=>{
  await serveIndependentClaims(page,false,false,undefined,6)
  const canvas=page.getByRole("region",{name:/Claim graph/})
  await page.getByRole("button",{name:"Focus on selected claim"}).click()
  await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(1)
  await page.getByRole("button",{name:"Find a claim"}).click()
  const search=page.getByRole("dialog",{name:"Claim search"})
  await search.getByRole("textbox",{name:"Find a claim"}).fill("Guarantee 6")
  await search.getByRole("button",{name:/Guarantee 6/}).click()
  await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(6)
  await expect(canvas.getByRole("button",{name:/Guarantee 6/})).toHaveAttribute("aria-current","true")
  await page.keyboard.press("Escape")
  await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(1)
  await expect(canvas.getByRole("button",{name:/Guarantee 1/})).toHaveAttribute("aria-current","true")
})

test("unknown dependencies keep every claim visible below the warning", async({page})=>{
  await page.setViewportSize({width:390,height:750})
  await serveIndependentClaims(page,false,false,summary=>{summary.explorer.dependencies=null},11)
  const notice=page.locator(".gx-host").getByText(/relationships are unavailable/)
  await expect(notice).toBeVisible()
  await expect(page.locator(".gx-node")).toHaveCount(11)
  await expect(page.getByRole("button",{name:"Focus on selected claim"})).toBeDisabled()
  await expect(page.locator(".gx-edges path[marker-end]")).toHaveCount(0)
  await expect.poll(()=>notice.evaluate(n=>n.getBoundingClientRect().bottom<=document.querySelector(".gx-node")!.getBoundingClientRect().top)).toBe(true)
})

test("restoring focused graph after closing the narrow inspector keeps it closed",async({page})=>{
  await page.setViewportSize({width:390,height:750})
  await serveIndependentClaims(page,false,false,undefined,6)
  const canvas=page.getByRole("region",{name:/Claim graph/})
  await page.getByRole("button",{name:"Focus on selected claim"}).click()
  await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(1)
  await page.getByRole("button",{name:"Find a claim"}).click()
  const search=page.getByRole("dialog",{name:"Claim search"})
  await search.getByRole("textbox",{name:"Find a claim"}).fill("Guarantee 6")
  await search.getByRole("button",{name:/Guarantee 6/}).click()
  const drawer=page.getByRole("dialog",{name:"Claim inspector"})
  await expect(drawer.getByRole("heading",{name:"Guarantee 6"})).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(drawer).not.toBeVisible()
  await page.keyboard.press("Escape")
  await expect(canvas.getByRole("button",{name:/Guarantee \d+/})).toHaveCount(1)
  const restored=canvas.getByRole("button",{name:/Guarantee 1/})
  await expect(restored).toHaveAttribute("aria-current","true")
  await expect(restored).toBeFocused()
  await expect(drawer).not.toBeVisible()
})

test("filtering a large test suite preserves recorded totals and can be cleared",async({page})=>{
  await serveIndependentClaims(page,false,true)
  const inspector=page.getByRole("region",{name:"Inspector"})
  await inspector.getByRole("button",{name:"Evidence",exact:true}).click()
  const summary=inspector.getByText("145 tests · 145 passed · 0 failed · 0 incomplete")
  await summary.click()
  const filter=inspector.getByRole("searchbox",{name:"Filter tests"})
  await filter.fill("test_value[144]")
  await expect(inspector.getByText("Pass · tests/test_case.py::test_value[144]")).toBeVisible()
  await expect(inspector.getByText("Pass · tests/test_case.py::test_value[143]")).not.toBeVisible()
  await expect(summary).toHaveText("145 tests · 145 passed · 0 failed · 0 incomplete")
  await filter.fill("no such case")
  await expect(inspector.getByText("No matching tests")).toBeVisible()
  await expect(summary).toHaveText("145 tests · 145 passed · 0 failed · 0 incomplete")
  await filter.fill("")
  await expect(inspector.getByText("Pass · tests/test_case.py::test_value[143]")).toBeVisible()
  await expect(inspector.getByText("Pass · tests/test_case.py::test_value[144]")).toBeVisible()
})

test("source excerpts open before their optional raw records",async({page})=>{
  await serveIndependentClaims(page)
  const inspector=page.getByRole("region",{name:"Inspector"})
  await inspector.getByRole("button",{name:"Evidence",exact:true}).click()
  const source=inspector.locator("details").filter({has:page.getByText("Source · tests/test_1.py:3–9")})
  await source.getByText("Source · tests/test_1.py:3–9").click()
  await expect(source.getByText("Test source",{exact:true})).toBeVisible()
  const raw=source.getByText("Raw record",{exact:true})
  await expect(raw).toBeVisible()
  await expect(source.getByText('"path": "tests/test_1.py"',{exact:false})).not.toBeVisible()
  await raw.click()
  await expect(source.getByText('"path": "tests/test_1.py"',{exact:false})).toBeVisible()
})

test("Escape clears the test filter before restoring graph focus",async({page})=>{
  await serveIndependentClaims(page,false,true,undefined,6)
  const canvas=page.getByRole("region",{name:/Claim graph/})
  await page.getByRole("button",{name:"Focus on selected claim"}).click()
  await page.getByRole("button",{name:"Find a claim"}).click()
  const search=page.getByRole("dialog",{name:"Claim search"})
  await search.getByRole("textbox",{name:"Find a claim"}).fill("Guarantee 6")
  await search.getByRole("button",{name:/Guarantee 6/}).click()
  const inspector=page.getByRole("region",{name:"Inspector"})
  await inspector.getByRole("button",{name:"Evidence",exact:true}).click()
  await inspector.getByText("145 tests · 145 passed · 0 failed · 0 incomplete").click()
  const filter=inspector.getByRole("searchbox",{name:"Filter tests"})
  await filter.fill("test_value[144]")
  await page.keyboard.press("Escape")
  await expect(filter).toHaveValue("")
  await expect(inspector.getByText("Pass · tests/test_case.py::test_value[143]")).toBeVisible()
  await expect(canvas.getByRole("button",{name:/Guarantee 6/})).toHaveAttribute("aria-current","true")
  await page.keyboard.press("Escape")
  await expect(canvas.getByRole("button",{name:/Guarantee 1/})).toHaveAttribute("aria-current","true")
})

test("earlier observations do not inherit the current draft limits or test collection",async({page})=>{
  await serveIndependentClaims(page)
  const inspector=page.getByRole("region",{name:"Inspector"})
  await expect(inspector.getByText("Sampled condition 1")).toBeVisible()
  await inspector.getByRole("button",{name:"Evidence",exact:true}).click()
  await expect(inspector.getByText("Default test discovery may exclude configured paths.")).toBeVisible()
  await page.getByRole("button",{name:/Change.*ba1d610/}).click()
  await expect(inspector.getByText("Sampled condition 1")).toHaveCount(0)
  await inspector.getByRole("button",{name:"Evidence",exact:true}).click()
  await expect(inspector.getByText("Default test discovery may exclude configured paths.")).toHaveCount(0)
  await expect(inspector.getByText(/Only the observation and its identifiers are available for this earlier revision/)).toBeVisible()
})

test("evidence graph fits multiple recorded sources and lists their full paths",async({page})=>{
  await page.setViewportSize({width:1210,height:650})
  const sources=[
    {path:"tests/behavior_spec.py",role:"doc",label:"Documentation"},
    {path:"docs/queue_implementation.md",role:"code",label:"Code source"},
    {path:"lib/queue_checks.py",role:"test",label:"Test source"},
    {path:"tests/unclassified.py",label:"Source"},
    {path:"docs/unclassified.api.md",label:"Source"},
  ]
  await serveIndependentClaims(page,false,false,(summary,details)=>{
    const evidence=details["draft-1-claim"].data
    for (const [index,source] of sources.entries()) {
      const id=`extra-source-${index}`
      const link=`extra-citation-${index}`
      evidence.records[id]={id,type:"source",revision:summary.onboarding.claims["draft-1-claim"].receipt.pins.revision,
        path:source.path,lines:{start:3,end:9},...(source.role ? {role:source.role} : {})}
      evidence.cited_text[id]=`Recorded excerpt ${index}`
      evidence.records[link]={id:link,type:"cites",revision:summary.onboarding.claims["draft-1-claim"].receipt.pins.revision,
        from:"draft-1-claim",to:id}
    }
  })
  await page.getByRole("button",{name:"Evidence",exact:true}).first().click()
  const canvas=page.getByRole("region",{name:/Claim graph/})
  await expect(canvas.locator(".gx-node")).toHaveCount(9)
  await expect(canvas.locator("path[marker-end]")).toHaveCount(8)
  await expect.poll(()=>canvas.evaluate(view=>{
    const bounds=view.getBoundingClientRect()
    return [...view.querySelectorAll(".gx-node")].every(node=>{
      const rect=node.getBoundingClientRect()
      return rect.left>=bounds.left-1 && rect.right<=bounds.right+1 && rect.top>=bounds.top-1 && rect.bottom<=bounds.bottom+1
    })
  })).toBe(true)
  for (const source of sources) {
    const basename=source.path.split("/").at(-1)!
    await expect(canvas.getByRole("button",{name:new RegExp(`^${source.label}.*${basename.replaceAll(".","\\.")}`)})).toBeVisible()
  }
  await page.getByRole("button",{name:"List",exact:true}).click()
  for (const source of sources) {
    const row=page.getByRole("listitem").filter({hasText:source.path+":3–9"})
    await expect(row.getByRole("button",{name:`source: ${source.label}`})).toBeVisible()
    await expect(row.getByText(source.path+":3–9",{exact:true})).toBeVisible()
  }
})

test("test filters recognize recorded outcomes even when names suggest the opposite",async({page})=>{
  await serveIndependentClaims(page,false,true,(summary)=>{
    for (const row of summary.observation_histories["draft-1-claim"]) {
      row.observation.tests[0]={id:"tests/test_should_fail.py::test_case",outcome:"passed"}
      row.observation.tests[1]={id:"tests/test_should_pass.py::test_case",outcome:"failed"}
    }
  })
  const inspector=page.getByRole("region",{name:"Inspector"})
  await inspector.getByRole("button",{name:"Evidence",exact:true}).click()
  await inspector.getByText("145 tests · 144 passed · 1 failed · 0 incomplete").click()
  const filter=inspector.getByRole("searchbox",{name:"Filter tests"})
  const passed=inspector.getByText("Pass · tests/test_should_fail.py::test_case")
  const failed=inspector.getByText("Fail · tests/test_should_pass.py::test_case")
  await filter.fill("passed")
  await expect(passed).toBeVisible()
  await expect(failed).not.toBeVisible()
  await filter.fill("failed")
  await expect(failed).toBeVisible()
  await expect(passed).not.toBeVisible()
})

test("opening a result from the narrow graph focuses its evidence in the drawer",async({page})=>{
  await page.setViewportSize({width:375,height:520})
  await serve(page)
  const canvas=page.getByRole("region",{name:/Claim graph/})
  const resultNode=canvas.getByRole("button",{name:/Check result/})
  await resultNode.press("Enter")
  const drawer=page.getByRole("dialog",{name:"Claim inspector"})
  const result=drawer.locator("summary").filter({hasText:"Execution result · draft-result"})
  await expect(result).toBeVisible()
  await expect(result).toBeFocused()
  await expect(result).toBeInViewport()
  await expect(result.locator("..")).toHaveAttribute("open","")
  const original=await page.locator('[data-gx-focus="draft-result"]').elementHandle()
  await page.setViewportSize({width:345,height:520})
  await expect.poll(()=>original.evaluate(node=>node.isConnected)).toBe(false)
  await page.keyboard.press("Escape")
  await expect(drawer).not.toBeVisible()
  await expect(resultNode).toBeFocused()
})

test("narrow evidence links have readable, separate relationship labels",async({page})=>{
  await page.setViewportSize({width:390,height:750})
  await serveIndependentClaims(page,false,false,(summary,details)=>{
    const evidence=details["draft-1-claim"].data
    for (const [index,path] of ["docs/a.md","src/b.py"].entries()) {
      const id=`narrow-source-${index}`
      const link=`narrow-citation-${index}`
      evidence.records[id]={id,type:"source",revision:summary.onboarding.claims["draft-1-claim"].receipt.pins.revision,path,lines:{start:1,end:2}}
      evidence.cited_text[id]="Recorded source"
      evidence.records[link]={id:link,type:"cites",revision:summary.onboarding.claims["draft-1-claim"].receipt.pins.revision,from:"draft-1-claim",to:id}
    }
  })
  await page.getByRole("button",{name:"Evidence",exact:true}).first().click()
  const labels=page.locator(".gx-edges text").filter({hasText:/^(requires|cites)$/})
  await expect(labels).toHaveCount(3)
  const boxes=await labels.evaluateAll(nodes=>nodes.map(node=>{
    const r=node.getBoundingClientRect()
    return {left:r.left,right:r.right,top:r.top,bottom:r.bottom}
  }))
  for (let i=0;i<boxes.length;i++) for (let j=i+1;j<boxes.length;j++) {
    const a=boxes[i]!, b=boxes[j]!
    expect(a.right<=b.left || b.right<=a.left || a.bottom<=b.top || b.bottom<=a.top).toBe(true)
  }
})

test("same-named sources are distinguishable by accessible name in graph and list",async({page})=>{
  const paths=["src/first/shared.py","src/second/shared.py"]
  await serveIndependentClaims(page,false,false,(summary,details)=>{
    const evidence=details["draft-1-claim"].data
    for (const [index,path] of paths.entries()) {
      const id=`shared-source-${index}`
      const link=`shared-citation-${index}`
      evidence.records[id]={id,type:"source",role:"code",revision:summary.onboarding.claims["draft-1-claim"].receipt.pins.revision,path,lines:{start:3,end:9}}
      evidence.cited_text[id]=`Recorded source ${index}`
      evidence.records[link]={id:link,type:"cites",revision:summary.onboarding.claims["draft-1-claim"].receipt.pins.revision,from:"draft-1-claim",to:id}
    }
  })
  await page.getByRole("button",{name:"Evidence",exact:true}).first().click()
  const canvas=page.getByRole("region",{name:/Claim graph/})
  for (const path of paths) await expect(canvas.getByRole("button",{name:new RegExp(path.replaceAll(".","\\."))})).toBeVisible()
  await page.getByRole("button",{name:"List",exact:true}).click()
  for (const path of paths) await expect(canvas.getByRole("button",{name:new RegExp(path.replaceAll(".","\\."))})).toBeVisible()
})

test("incomparable observations retain their individual execution outcomes",async({page})=>{
  await serveIndependentClaims(page,false,false,(summary,details)=>{
    for (const n of [1,2]) {
      const observation=summary.observation_histories[`draft-${n}-claim`].at(-1).observation
      observation.comparison="incomparable"
      observation.outcome=n===1?"passed":"failed"
      observation.difference=n===1?null:{expected:"1",observed:"2"}
      details[`draft-${n}-claim`].data.records[`draft-${n}-result`].outcome=observation.outcome
    }
  })
  const canvas=page.getByRole("region",{name:/Claim graph/})
  for (const [number,outcome] of [[1,"Passed"],[2,"Failed"]] as const) {
    const card=canvas.getByRole("button",{name:new RegExp(`Guarantee ${number}`)})
    await expect(card).toContainText(outcome)
    await expect(card).toContainText("Incomparable")
  }
  await page.getByRole("button",{name:"List",exact:true}).click()
  for (const [number,outcome] of [[1,"Passed"],[2,"Failed"]] as const) {
    const row=canvas.getByRole("listitem").filter({has:page.getByRole("button",{name:`Claim: Guarantee ${number}`})})
    await expect(row).toContainText(outcome)
    await expect(row).toContainText("Incomparable")
  }
})

test("keyboard expansion moves focus to the newly revealed claim in both directions",async({page})=>{
  await serve(page,responses=>{
    const example=responses.get_guarantees.data.explorer.example
    example.claims=subjects.slice(0,5)
    example.focus="preserve"
    example.dependencies=[
      {prerequisite:"full",dependent:"reject"}, {prerequisite:"reject",dependent:"preserve"},
      {prerequisite:"preserve",dependent:"size"}, {prerequisite:"size",dependent:"free"},
    ]
  })
  await page.getByLabel("Example").selectOption({label:"Illustrative network"})
  await page.getByRole("button",{name:"Focus on selected claim"}).click()
  for (const [side,title] of [["prerequisites","At capacity means full"],["dependents","Free space stays at zero"]] as const) {
    const expand=page.getByRole("button",{name:`Show more ${side} (1 hidden)`})
    await expand.focus()
    const before=await expand.elementHandle()
    await page.setViewportSize({width:side==="prerequisites"?1100:1220,height:720})
    await expect.poll(()=>before.evaluate(b=>b.isConnected)).toBe(false)
    await expect(expand).toBeFocused()
    await page.keyboard.press("Enter")
    await expect(page.getByRole("region",{name:/Claim graph/}).getByRole("button",{name:new RegExp(title)})).toBeFocused()
  }
})

test("a direct dependency remains visible when another claim lies on a longer path",async({page})=>{
  await serve(page,responses=>{
    const example=responses.get_guarantees.data.explorer.example
    example.claims=subjects.slice(0,3)
    example.focus="reject"
    example.dependencies=[
      {prerequisite:"full",dependent:"reject"}, {prerequisite:"reject",dependent:"preserve"},
      {prerequisite:"full",dependent:"preserve"},
    ]
  })
  await page.getByLabel("Example").selectOption({label:"Illustrative network"})
  const canvas=page.getByRole("region",{name:/Claim graph/})
  async function expectDirectLinkVisible() {
    const visible=await canvas.evaluate(region=>{
      const cards=[...region.querySelectorAll<HTMLElement>(".gx-node")]
      const a=cards.find(card=>card.textContent?.includes("At capacity means full"))!.getBoundingClientRect()
      const b=cards.find(card=>card.textContent?.includes("Full queues reject new items"))!.getBoundingClientRect()
      const c=cards.find(card=>card.textContent?.includes("Rejection preserves size"))!.getBoundingClientRect()
      const paths=[...region.querySelectorAll<SVGPathElement>("path[marker-end]")]
      return paths.some(path=>{
        const matrix=path.getScreenCTM()
        if (!matrix) return false
        const point=(i:number)=>{const p=path.getPointAtLength(path.getTotalLength()*i);return new DOMPoint(p.x,p.y).matrixTransform(matrix)}
        const first=point(0),last=point(1)
        const onCard=(p:DOMPoint,card:DOMRect)=>p.x>=card.left-3 && p.x<=card.right+3 && p.y>=card.top-3 && p.y<=card.bottom+3
        const startsAtA=onCard(first,a)
        const endsAtC=onCard(last,c)
        const intersectsB=Array.from({length:101},(_,i)=>point(i/100)).some(p=>p.x>b.left+1 && p.x<b.right-1 && p.y>b.top+1 && p.y<b.bottom-1)
        return startsAtA && endsAtC && !intersectsB
      })
    })
    expect(visible).toBe(true)
  }
  await expectDirectLinkVisible()
  await page.getByRole("button",{name:"Focus on selected claim"}).click()
  await expectDirectLinkVisible()
})

test("direct links across two chains use separate vertical segments and arrowheads",async({page})=>{
  await serve(page,responses=>{
    responses.get_guarantees.data.explorer.example.dependencies=[
      {prerequisite:"full",dependent:"reject"},{prerequisite:"reject",dependent:"preserve"},
      {prerequisite:"size",dependent:"free"},{prerequisite:"free",dependent:"safe"},
      {prerequisite:"full",dependent:"preserve"},{prerequisite:"size",dependent:"safe"},
      {prerequisite:"full",dependent:"safe"},
    ]
  })
  await page.getByLabel("Example").selectOption({label:"Illustrative network"})
  const routes=await page.locator("path[marker-end]").evaluateAll(paths=>
    (paths as SVGPathElement[]).filter(p=>p.getBBox().width>170).map(p=>{
      const end=p.getTotalLength()
      return [p.getPointAtLength(30).x,p.getPointAtLength(end-30).x,p.getPointAtLength(end).y]
    }))
  expect(routes).toHaveLength(3)
  for (const i of [0,1,2]) expect(new Set(routes.map(route=>route[i])).size).toBe(3)
})

test("list search and focus restoration bring the selected row into view",async({page})=>{
  await page.setViewportSize({width:1050,height:520})
  await serveIndependentClaims(page,false,false,undefined,11)
  const canvas=page.getByRole("region",{name:/Claim graph/})
  await page.getByRole("button",{name:"Focus on selected claim"}).click()
  await page.getByRole("button",{name:"List",exact:true}).click()
  const search=page.getByRole("dialog",{name:"Claim search"})
  const last=canvas.getByRole("button",{name:"Claim: Guarantee 11"})
  for (let attempt=0;attempt<2;attempt++) {
    await canvas.evaluate(view=>view.scrollTop=0)
    await expect(last).not.toBeInViewport()
    await page.getByRole("button",{name:"Find a claim"}).click()
    await search.getByRole("textbox",{name:"Find a claim"}).fill("Guarantee 11")
    await search.getByRole("button",{name:/Guarantee 11/}).click()
    await expect(last).toHaveAttribute("aria-current","true")
    await expect(last).toBeInViewport()
  }
  await page.keyboard.press("Escape")
  const first=canvas.getByRole("button",{name:"Claim: Guarantee 1",exact:true})
  await expect(first).toHaveAttribute("aria-current","true")
  await expect(first).toBeFocused()
  await expect(first).toBeInViewport()
})
