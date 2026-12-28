// Independent byte check for approved, disposable Hypertrial object directories.
// Reads no reports, network links, log contents or credentials.
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { lstatSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { pathToFileURL } from "node:url"

const kinds = ["claim", "assumption", "source", "obligation", "check", "result",
  "depends_on", "rests_on", "cites", "derives", "discharges", "evidences", "succeeds"]

// Use ECMAScript's own primitive serialization and UTF-16 lexical order. Build
// object text explicitly since JS enumeration reorders integer-like field names.
export function canonical(value) {
  if (Array.isArray(value)) return "[" + value.map(canonical).join(",") + "]"
  if (value !== null && typeof value === "object") {
    return "{" + Object.keys(value).sort().map(key =>
      canonical(key) + ":" + canonical(value[key])).join(",") + "}"
  }
  if (typeof value === "string") assert(value.isWellFormed(), "invalid Unicode")
  if (typeof value === "number") assert(Number.isFinite(value), "non-finite number")
  return JSON.stringify(value)
}

function sentence(record) {
  const {subject, condition, guarantee} = record.statement
  assert.equal(typeof subject, "string")
  assert.equal(typeof condition, "string")
  if (record.type === "assumption") return "Assumption for " + subject + ": " + condition + "."
  assert.equal(typeof guarantee, "string")
  const prefix = record.type === "obligation" ? "Obligation for " : ""
  return prefix + subject + ": when " + condition + ", " + guarantee + "."
}

export function inspect(bytes) {
  const record = JSON.parse(new TextDecoder("utf-8", {fatal:true}).decode(bytes))
  assert(kinds.includes(record?.type), "unknown record type")
  assert(bytes.equals(Buffer.from(canonical(record))), "noncanonical record")
  const rendered = ["claim", "assumption", "obligation"].includes(record.type)
  if (rendered) assert(record.sentence === sentence(record), "rendered sentence differs")
  return {type:record.type, rendered}
}

export function audit(roots) {
  assert(roots.length, "supply at least one approved objects directory")
  const counts = Object.fromEntries(kinds.map(kind => [kind,0]))
  const inventory = []
  let sentences = 0
  for (const root of roots) {
    assert(lstatSync(root).isDirectory(), "invalid objects directory")
    const before = inventory.length
    for (const dir of readdirSync(root,{withFileTypes:true})) {
      assert(dir.isDirectory() && /^[a-f0-9]{2}$/.test(dir.name), "invalid object bucket")
      const bucket = join(root, dir.name)
      for (const file of readdirSync(bucket,{withFileTypes:true})) {
        assert(file.isFile() && /^[a-f0-9]{64}\.json$/.test(file.name), "invalid object path")
        const path = join(bucket,file.name)
        assert(lstatSync(path).size <= 16 * 1024 * 1024, "oversize record")
        const bytes = readFileSync(path)
        const hash = createHash("sha256").update(bytes).digest("hex")
        assert(hash.startsWith(dir.name) && hash + ".json" === file.name, "wrong object digest")
        const {type, rendered} = inspect(bytes)
        counts[type]++
        if (rendered) sentences++
        inventory.push(hash)
      }
    }
    assert(inventory.length > before, "empty store")
  }
  assert(Object.values(counts).every(n => n > 0), "missing record kind in combined audit")
  const inventory_sha256 = createHash("sha256").update(inventory.sort().join("\n")).digest("hex")
  return {format:"hypertrial-object-audit/1",objects:inventory.length,sentences,counts,inventory_sha256}
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  console.log(JSON.stringify(audit(process.argv.slice(2)),null,2))
}
