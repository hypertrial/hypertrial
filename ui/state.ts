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
  links: {from:string,to:string,status:string}[]
  observations: unknown[]
}
export interface Summary {
  trust?: {paths: Record<string,TrustPath>,trusted_base: Record<string,{kind:string,record:unknown,claims:string[],personally_approved:string[]}>}
  claims: Record<string, Claim>
  findings: unknown[]
  gaps: unknown[]
  missing_sources: unknown
  suspected: unknown
  new_checks: unknown
  unchecked: unknown
  limits: unknown
  environment: unknown
  previous: unknown
  spent_usd: string
}
export interface Evidence {
  claim: Claim
  records: Record<string, {type: string, id: string, path?: string, sentence?: string, lines?: {start:number, end:number}, outcome?:string, control_outcome?:string, witness_reached?:boolean}>
  cited_text: Record<string,string>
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
