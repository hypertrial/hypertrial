import { test } from "node:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { audit, canonical, inspect } from "./audit_record_bytes.mjs"

test("UTF-16 key order, integer names and numeric boundaries", () => {
  const keys = ["\ufb33","😀","€","\u0080","ö","1","\r","2","10"]
  const input = Object.fromEntries(keys.map(k=>[k,0]))
  assert.equal(canonical(input), '{"\\r":0,"1":0,"10":0,"2":0,"\u0080":0,"ö":0,"€":0,"😀":0,"\ufb33":0}')
  assert.equal(canonical([-0,1e-6,1e-7,1e21,5e-324]), "[0,0.000001,1e-7,1e+21,5e-324]")
  assert.throws(()=>canonical("\ud800"))
  assert.throws(()=>canonical(Infinity))
})

test("canonical comparison refuses duplicate keys, malformed bytes and stale sentences", () => {
  const claim = {type:"claim", statement:{subject:"q",condition:"full",guarantee:"reject"},
    sentence:"q: when full, reject."}
  assert.deepEqual(inspect(Buffer.from(canonical(claim))),{type:"claim",rendered:true})
  const bytes = canonical(claim)
  assert.throws(()=>inspect(Buffer.from('{"type":"claim",' + bytes.slice(1))), /noncanonical/)
  assert.throws(()=>inspect(Buffer.from(bytes + "\n")), /noncanonical/)
  assert.throws(()=>inspect(Buffer.from([0xff])))
  claim.statement.condition = "empty"
  assert.throws(()=>inspect(Buffer.from(canonical(claim))), /sentence differs/)
})

test("assumptions and obligations have separate sentence formats", () => {
  const assumption = {type:"assumption",statement:{subject:"q",condition:"one writer"},
    sentence:"Assumption for q: one writer."}
  const obligation = {type:"obligation",statement:{subject:"q",condition:"full",guarantee:"reject"},
    sentence:"Obligation for q: when full, reject."}
  for (const record of [assumption,obligation]) {
    assert.equal(inspect(Buffer.from(canonical(record))).rendered,true)
    record.sentence = record.sentence.slice(0,-1)
    assert.throws(()=>inspect(Buffer.from(canonical(record))), /sentence differs/)
  }
})

test("missing kinds, changed object contents and linked buckets are rejected", () => {
  const root = mkdtempSync(join(tmpdir(),"hypertrial-bytes-"))
  try {
    const bytes = Buffer.from(canonical({type:"source"}))
    const hash = createHash("sha256").update(bytes).digest("hex")
    const directory = join(root,hash.slice(0,2))
    mkdirSync(directory)
    const path = join(directory,hash + ".json")
    writeFileSync(path,bytes)
    assert.throws(()=>audit([root]), /missing record kind/)
    writeFileSync(path,Buffer.from(canonical({type:"check"})))
    assert.throws(()=>audit([root]), /wrong object digest/)
    writeFileSync(path,bytes)
    symlinkSync(directory,join(root,hash.startsWith("aa")?"bb":"aa"))
    assert.throws(()=>audit([root]), /invalid object bucket/)
  } finally {
    rmSync(root,{recursive:true})
  }
})
