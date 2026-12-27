export const format = "hypertrial-review/1";
export const screens = ["Change review", "Decision inbox", "Claim detail", "Trusted base", "Settings", "Ledger"];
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
