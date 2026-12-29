export const format = "hypertrial-review/1"
export const screens = ["Change review", "Decision inbox", "Claim detail", "Trusted base", "Settings", "Ledger"] as const
export type Screen = typeof screens[number]
export interface Claim {
  id: string
  subject: string
  sentence: string
  statement: {condition: string, guarantee: string}
  status: string
  basis: string
  evidence_count: number
  approval_origin?: string | null
  continuity_break?: unknown
  intent_ruling?: boolean
  delegation_active?: boolean
  delegated_approval?: boolean
  quote_available?: boolean
  recorded_approval: boolean
  personal_approval: boolean
  approval_ready: boolean
  unqualified_records: string[]
}
export interface Entry {actor: string, at: string, operation: string, claim: string, reason: string}
export interface ResponseBody<T> {
  format: string
  operation: string
  owner_session: boolean
  preview?: boolean
  permitted_to_block: false
  revision: string
  network: string
  target: string
  log: string
  ledger: Entry[]
  holds: string[]
  data: T
}
export interface TrustPath {
  first_unestablished: string
  dependencies: string[]
  links: {from:string,to:string,status:string,missing_evidence?:string|null}[]
  observations: unknown[]
}
export interface FeedbackItem {
  timing?:unknown
  category?:unknown
  finding:string
  claim:string
  check:string
  revision:string
  network:string
  suggested_fix:string
  impact:number
  rank:number
  answer:null | "fix" | "not_useful"
  seconds:null | number
  case:string
  receipt:string
  current:boolean
}
export interface Feedback {tip:string,weekly_limit:number,items:FeedbackItem[],history_complete?:boolean,behavior_changed_disabled?:boolean,approved_break_disabled?:boolean}

export interface OwnerSettings {
  tip:string
  week:number
  weekly_limit:number
  next_weekly_limit:number
  fast_seconds:number
  nightly:boolean
  used:number
  registered_projects:number
  transfers:{anthropic:string,openai:string}
}

/** A malformed policy must never enable an owner action. */
export function validSettings(value:unknown): value is OwnerSettings {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false
  const settings = value as Record<string,unknown>
  const integer = (v:unknown, min:number, max:number) => typeof v === "number" && Number.isSafeInteger(v) && v >= min && v <= max
  const transfers = settings.transfers
  if (!transfers || typeof transfers !== "object" || Array.isArray(transfers)) return false
  const sources = transfers as Record<string,unknown>
  return typeof settings.tip === "string" && /^[a-f0-9]{64}$/.test(settings.tip) &&
    integer(settings.week,0,Number.MAX_SAFE_INTEGER) &&
    integer(settings.weekly_limit,1,1000) && integer(settings.next_weekly_limit,1,1000) &&
    integer(settings.fast_seconds,1,86400) && typeof settings.nightly === "boolean" &&
    integer(settings.used,0,Number.MAX_SAFE_INTEGER) && integer(settings.registered_projects,0,Number.MAX_SAFE_INTEGER) &&
    typeof sources.anthropic === "string" && typeof sources.openai === "string"
}

/** Refuse ambiguous feedback before offering a personal action. */
export function validFeedback(value:unknown): value is Feedback {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false
  const f = value as Record<string,unknown>
  if ((f.history_complete !== undefined && typeof f.history_complete !== "boolean") ||
      (f.approved_break_disabled !== undefined && typeof f.approved_break_disabled !== "boolean") ||
      (f.behavior_changed_disabled !== undefined && typeof f.behavior_changed_disabled !== "boolean")) return false
  const digest = (v:unknown) => typeof v === "string" && /^[a-f0-9]{64}$/.test(v)
  const integer = (v:unknown, min:number, max:number) => typeof v === "number" && Number.isSafeInteger(v) && v >= min && v <= max
  if (!digest(f.tip) || !integer(f.weekly_limit,1,1000) || !Array.isArray(f.items)) return false
  const seen = new Set<string>()
  return f.items.every((v:unknown)=>{
    if (!v || typeof v !== "object" || Array.isArray(v)) return false
    const i = v as Record<string,unknown>
    if (!digest(i.finding) || seen.has(i.finding as string) || !digest(i.case) || !digest(i.receipt) ||
        typeof i.claim !== "string" || !i.claim || typeof i.check !== "string" || !i.check ||
        typeof i.revision !== "string" || !i.revision || typeof i.network !== "string" || !i.network ||
        typeof i.suggested_fix !== "string" || !integer(i.impact,1,4) || !integer(i.rank,1,1000) ||
        typeof i.current !== "boolean" || ![null,"fix","not_useful"].includes(i.answer as null|string) ||
        !(i.seconds === null || integer(i.seconds,1,86400))) return false
    if ((i.answer === null) !== (i.seconds === null)) return false
    seen.add(i.finding as string)
    return true
  })
}
export interface Summary {
  observation_histories?:unknown
  observation_history?:unknown
  observation_history_held?:unknown
  feedback_held?:unknown
  local_findings?:unknown
  local_findings_held?:unknown
  local_findings_incomplete?:unknown
  onboarding?:unknown
  timing?:unknown
  timing_held?:unknown
  trust?: {paths: Record<string,TrustPath>,trusted_base: Record<string,{kind:string,record:unknown,claims:string[],personally_approved:string[],suspended_approvals?:string[]}>}
  claims: Record<string, Claim>
  findings: unknown[]
  gaps: unknown[]
  missing_sources: unknown
  sources_cut_off?: unknown
  suspected: unknown
  new_checks: unknown
  unchecked: unknown
  limits: unknown
  environment: unknown
  previous: unknown
  feedback?: unknown
  settings?: unknown
  spent_usd: string
}
export interface Evidence {
  claim: Claim
  records: Record<string, {type: string, id: string, path?: string, sentence?: string, lines?: {start:number, end:number}, outcome?:string, control_outcome?:string, witness_reached?:boolean}>
  cited_text: Record<string,string>
}
export interface HistoryEntry {
  revision: string
  network: string
  findings: number
  gaps: number
  questions: number
  unchecked: number | null
  missing_sources: number | null
  sources_cut_off: number | null
  stopped: boolean
}
export interface ReviewHistory {
  basis: "stored_reports_only"
  rerun: false
  older: {revision:string, network:string} | null
  entries: HistoryEntry[]
}

/** Only display complete, pinned history rows. Null counts mean omitted data. */
export function validHistory(value: unknown, revision: string, network: string): value is ReviewHistory {
  if (!value || typeof value !== "object") return false
  const data = value as Record<string, unknown>
  if (data.basis !== "stored_reports_only" || data.rerun !== false || !Array.isArray(data.entries) ||
      data.entries.length === 0 || data.entries.length > 256) return false
  if (data.older !== null && (!data.older || typeof data.older !== "object" ||
      typeof (data.older as Record<string, unknown>).revision !== "string" ||
      typeof (data.older as Record<string, unknown>).network !== "string")) return false
  const count = (n:unknown) => typeof n === "number" && Number.isSafeInteger(n) && n >= 0
  const optionalCount = (n:unknown) => n === null || count(n)
  if (!data.entries.every((entry:unknown) => {
    if (!entry || typeof entry !== "object") return false
    const e = entry as Record<string,unknown>
    return typeof e.revision === "string" && e.revision.length > 0 &&
      typeof e.network === "string" && e.network.length > 0 && typeof e.stopped === "boolean" &&
      count(e.findings) && count(e.gaps) && count(e.questions) &&
      optionalCount(e.unchecked) && optionalCount(e.missing_sources) && optionalCount(e.sources_cut_off)
  })) return false
  const current = data.entries[data.entries.length - 1] as HistoryEntry
  return current.revision === revision && current.network === network
}

export function historyCount(value: number | null) {
  return value === null ? "Unknown" : String(value)
}
export function inbox(log: Entry[]) {
  const pending = new Map<string, Entry[]>()
  for (const e of log) {
    if (e.operation === 'request_ruling' || e.operation === 'propose_amendment') {
      pending.set(e.claim, [...(pending.get(e.claim) ?? []), e])
    } else if (['approve','approve_intent','reject','bug','intended'].includes(e.operation)) {
      pending.delete(e.claim)
    }
  }
  return pending
}
export function sameReview(a:ResponseBody<unknown>, b:ResponseBody<unknown>) {
  return a.target === b.target && a.revision === b.revision && a.network === b.network && a.log === b.log
}

/** Preserve absent categories as unknown and merge duplicate cutoff records. */
export function cutoffRecords(main:unknown, checks:unknown): unknown[] | null {
  const nested = checks && typeof checks === "object" && !Array.isArray(checks)
    ? (checks as Record<string,unknown>).sources_cut_off : undefined
  const lists = [main,nested].filter(Array.isArray) as unknown[][]
  if (!lists.length) return null
  const seen = new Set<string>()
  return lists.flat().filter(item=>{
    const key = JSON.stringify(item)
    if (seen.has(key)) return false
    seen.add(key)
    return true
  })
}
