export const format = "hypertrial-review/1";
export const screens = ["Change review", "Decision inbox", "Claim detail", "Trusted base", "Settings", "Ledger"];
/** A malformed policy must never enable an owner action. */
export function validSettings(value) {
    if (!value || typeof value !== "object" || Array.isArray(value))
        return false;
    const settings = value;
    const integer = (v, min, max) => typeof v === "number" && Number.isSafeInteger(v) && v >= min && v <= max;
    const transfers = settings.transfers;
    if (!transfers || typeof transfers !== "object" || Array.isArray(transfers))
        return false;
    const sources = transfers;
    return typeof settings.tip === "string" && /^[a-f0-9]{64}$/.test(settings.tip) &&
        integer(settings.week, 0, Number.MAX_SAFE_INTEGER) &&
        integer(settings.weekly_limit, 1, 1000) && integer(settings.next_weekly_limit, 1, 1000) &&
        integer(settings.fast_seconds, 1, 86400) && typeof settings.nightly === "boolean" &&
        integer(settings.used, 0, Number.MAX_SAFE_INTEGER) && integer(settings.registered_projects, 0, Number.MAX_SAFE_INTEGER) &&
        typeof sources.anthropic === "string" && typeof sources.openai === "string";
}
/** Refuse ambiguous feedback before offering a personal action. */
export function validFeedback(value) {
    if (!value || typeof value !== "object" || Array.isArray(value))
        return false;
    const f = value;
    if ((f.history_complete !== undefined && typeof f.history_complete !== "boolean") ||
        (f.approved_break_disabled !== undefined && typeof f.approved_break_disabled !== "boolean") ||
        (f.behavior_changed_disabled !== undefined && typeof f.behavior_changed_disabled !== "boolean"))
        return false;
    const digest = (v) => typeof v === "string" && /^[a-f0-9]{64}$/.test(v);
    const integer = (v, min, max) => typeof v === "number" && Number.isSafeInteger(v) && v >= min && v <= max;
    if (!digest(f.tip) || !integer(f.weekly_limit, 1, 1000) || !Array.isArray(f.items))
        return false;
    const seen = new Set();
    return f.items.every((v) => {
        if (!v || typeof v !== "object" || Array.isArray(v))
            return false;
        const i = v;
        if (!digest(i.finding) || seen.has(i.finding) || !digest(i.case) || !digest(i.receipt) ||
            typeof i.claim !== "string" || !i.claim || typeof i.check !== "string" || !i.check ||
            typeof i.revision !== "string" || !i.revision || typeof i.network !== "string" || !i.network ||
            typeof i.suggested_fix !== "string" || !integer(i.impact, 1, 4) || !integer(i.rank, 1, 1000) ||
            typeof i.current !== "boolean" || ![null, "fix", "not_useful"].includes(i.answer) ||
            !(i.seconds === null || integer(i.seconds, 1, 86400)))
            return false;
        if ((i.answer === null) !== (i.seconds === null))
            return false;
        seen.add(i.finding);
        return true;
    });
}
/** Only display complete, pinned history rows. Null counts mean omitted data. */
export function validHistory(value, revision, network) {
    if (!value || typeof value !== "object")
        return false;
    const data = value;
    if (data.basis !== "stored_reports_only" || data.rerun !== false || !Array.isArray(data.entries) ||
        data.entries.length === 0 || data.entries.length > 256)
        return false;
    if (data.older !== null && (!data.older || typeof data.older !== "object" ||
        typeof data.older.revision !== "string" ||
        typeof data.older.network !== "string"))
        return false;
    const count = (n) => typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
    const optionalCount = (n) => n === null || count(n);
    if (!data.entries.every((entry) => {
        if (!entry || typeof entry !== "object")
            return false;
        const e = entry;
        return typeof e.revision === "string" && e.revision.length > 0 &&
            typeof e.network === "string" && e.network.length > 0 && typeof e.stopped === "boolean" &&
            count(e.findings) && count(e.gaps) && count(e.questions) &&
            optionalCount(e.unchecked) && optionalCount(e.missing_sources) && optionalCount(e.sources_cut_off);
    }))
        return false;
    const current = data.entries[data.entries.length - 1];
    return current.revision === revision && current.network === network;
}
export function historyCount(value) {
    return value === null ? "Unknown" : String(value);
}
export function inbox(log) {
    const pending = new Map();
    for (const e of log) {
        if (e.operation === 'request_ruling' || e.operation === 'propose_amendment') {
            pending.set(e.claim, [...(pending.get(e.claim) ?? []), e]);
        }
        else if (['approve', 'approve_intent', 'reject', 'bug', 'intended'].includes(e.operation)) {
            pending.delete(e.claim);
        }
    }
    return pending;
}
export function sameReview(a, b) {
    return a.target === b.target && a.revision === b.revision && a.network === b.network && a.log === b.log;
}
/** Preserve absent categories as unknown and merge duplicate cutoff records. */
export function cutoffRecords(main, checks) {
    const nested = checks && typeof checks === "object" && !Array.isArray(checks)
        ? checks.sources_cut_off : undefined;
    const lists = [main, nested].filter(Array.isArray);
    if (!lists.length)
        return null;
    const seen = new Set();
    return lists.flat().filter(item => {
        const key = JSON.stringify(item);
        if (seen.has(key))
            return false;
        seen.add(key);
        return true;
    });
}
