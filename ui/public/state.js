export const format = "hypertrial-review/1";
export const screens = ["Change review", "Decision inbox", "Claim detail", "Trusted base", "Settings", "Ledger"];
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
