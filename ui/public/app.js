import { cutoffRecords, format, historyCount, inbox, sameReview, screens, validFeedback, validHistory } from "./state.js";
const secret = location.hash.slice(1);
history.replaceState(null, "", "/");
const content = document.querySelector("#content");
const nav = document.querySelector("nav");
const alertBox = document.querySelector('[role="alert"]');
let selected;
let screen = "Change review";
let generation = 0;
function node(tag, text = "", cls = "") {
    const el = document.createElement(tag);
    el.textContent = text;
    el.className = cls;
    return el;
}
function button(name, click, cls = "") {
    const el = node("button", name, cls);
    el.type = "button";
    el.onclick = click;
    return el;
}
function fold(name, value) {
    const details = node("details");
    details.append(node("summary", name), node("pre", value == null ? "No record available" : JSON.stringify(value, null, 2)));
    return details;
}
function row(label, value) {
    const line = node("div", "", "row");
    line.append(node("span", label, "muted"), node("strong", value));
    return line;
}
function recordObject(value) {
    return value && typeof value === "object" && !Array.isArray(value) ? value : {};
}
function recordText(value) { return typeof value === "string" ? value : ""; }
function recordIds(value) { return Array.isArray(value) ? value.filter((v) => typeof v === "string") : []; }
function scopeSummary(kind, value) {
    const item = recordObject(value);
    const word = (v) => recordText(v).replaceAll("_", " ");
    if (kind === "finding") {
        if (item.kind === "behavior_changed")
            return "Behavior changed · " + (recordText(item.sentence) || "Claim detail unavailable");
        if (item.kind === "step_changed")
            return "Step changed · " + ([recordText(item.operation), word(item.change)].filter(Boolean).join(" · ") || "Details unavailable");
    }
    if (kind === "gap") {
        if (item.kind === "unreached_symbol")
            return "No current evidence reaches " + (recordText(item.symbol) || "this symbol");
        if (item.kind === "obligation_without_check")
            return "Obligation has no check · " + (recordText(item.id) || "Unknown ID");
        if (item.kind === "check_without_result")
            return "Check has no result · " + (recordText(item.id) || "Unknown ID");
        if (item.kind === "claim_without_obligation")
            return "Claim has no obligation · " + (recordText(item.id) || "Unknown ID");
        if (typeof item.implementation === "string")
            return "Surviving implementation · " + item.implementation;
    }
    if (kind === "unchecked")
        return (recordText(item.sentence) || "Claim was not checked") + ([recordText(item.operation), word(item.change)].filter(Boolean).length ? " · " + [recordText(item.operation), word(item.change)].filter(Boolean).join(" · ") : "");
    if (kind === "missing source")
        return (recordText(item.path) || "Source path unavailable") + (word(item.reason) ? " · " + word(item.reason) : "");
    if (kind === "cut-off source comparison")
        return recordIds(item.sources).join(" ↔ ") || "Source paths unavailable";
    return recordText(value) || "Record details available below";
}
function scopeSection(title, kind, value, claims) {
    const section = node("section", "", "scope-section");
    section.append(node("h3", title));
    if (!Array.isArray(value)) {
        section.append(node("p", "Not available in this review", "muted"));
    }
    else if (!value.length) {
        section.append(node("p", "No records", "muted"));
    }
    else {
        const list = node("ul", "", "scope-list");
        for (const item of value) {
            const entry = node("li");
            const obj = recordObject(item);
            entry.append(node("p", scopeSummary(kind, item)));
            const ids = [recordText(obj.claim), ...recordIds(obj.claims), ...(obj.kind === "claim_without_obligation" ? [recordText(obj.id)] : [])];
            const unique = [...new Set(ids)].filter(id => Object.hasOwn(claims, id) && claims[id]?.id === id);
            for (const id of unique) {
                const claim = claims[id];
                entry.append(button("View claim " + id, () => showClaim(claim), "link scope-link"));
            }
            entry.append(fold("Record details", item));
            list.append(entry);
        }
        section.append(list);
    }
    return section;
}
async function api(operation, fields = {}) {
    if (!/^[a-f0-9]{64}$/.test(secret))
        throw Error();
    const r = await fetch("/review", { method: "POST", credentials: "omit", redirect: "error",
        headers: { "Content-Type": "application/json", "X-Session": secret },
        body: JSON.stringify({ format, operation, ...fields }) });
    if (!r.ok)
        throw Error();
    const value = await r.json();
    if (value.format !== format || value.operation !== operation || !value.owner_session ||
        value.permitted_to_block !== false || !value.network || !value.revision || !value.log)
        throw Error();
    return value;
}
function showClaim(c) {
    selected = c.id;
    void render("Claim detail");
}
function claimRow(c) {
    const el = button("", () => showClaim(c), "claim");
    const label = node("span");
    label.append(node("code", c.subject), node("span", "When " + c.statement.condition + ", " + c.statement.guarantee));
    const held = c.unqualified_records.length > 0;
    el.append(label, node("span", held ? "Check evidence" : c.status, held ? "warning" : ""), node("span", c.personal_approval ? "Personal" : c.intent_ruling ? "Intent only" : c.delegated_approval ? "Delegated" : c.delegation_active ? "Delegation open" : c.recorded_approval ? "Suspended" : "Undecided"), node("span", "›", "arrow"));
    return el;
}
function decisions(view, c) {
    const form = node("form");
    const reason = node("input");
    reason.id = "reason";
    reason.required = true;
    reason.maxLength = 1024;
    reason.placeholder = "Explain your decision";
    const label = node("label", "Reason");
    label.htmlFor = reason.id;
    const action = node("select");
    action.setAttribute("aria-label", "Decision");
    action.required = true;
    action.add(new Option("Choose a decision", ""));
    const actions = c.recorded_approval || c.intent_ruling || c.delegation_active ? { revoke: "Revoke decision or delegation" } :
        { ...(c.approval_ready ? { approve: "Approve this claim" } : {}), ...(c.quote_available ? { delegate_quote: "Delegate this exact quote" } : {}), approve_intent: "Approve intent only", reject: "Reject claim" };
    for (const [key, title] of Object.entries({ ...actions, intended: "Intended behavior", bug: "Bug" })) {
        action.add(new Option(title, key));
    }
    const submit = node("button", "Record decision", "primary");
    submit.type = "submit";
    form.append(node("h2", "Personal decision"), node("p", c.delegated_approval ? "Agent approved this exact quote for this revision only" :
        c.delegation_active ? "This revision has an open delegation for an exact documentation quote" :
            c.intent_ruling ? "The owner approved the intent only. This ruling cannot establish behavior or block a change." :
                c.personal_approval ? "Personally approved at " + (c.approval_origin ?? view.revision) :
                    c.recorded_approval ? "Approval suspended pending valid evidence" : c.approval_ready ? "Approval follows this claim while its meaning and support stay unchanged" : "Intent can be recorded now. Approval of the checked claim requires qualifying evidence.", "muted"), label, reason, action, submit);
    form.onsubmit = async (event) => {
        event.preventDefault();
        if (!reason.value.trim() || submit.disabled)
            return;
        submit.disabled = true;
        const ticket = generation;
        try {
            await api(action.value, { claim: c.id, reason: reason.value, expected_log: view.log });
            if (ticket === generation)
                await render("Ledger");
        }
        catch {
            if (ticket === generation)
                warn("Decision unconfirmed. Refresh and check the ledger before trying again.");
        }
    };
    return form;
}
async function detail(panel, view, c) {
    const evidence = await api("get_evidence", { claim: c.id });
    const impact = await api("change_impact", { claim: c.id });
    if (!sameReview(view, evidence) || !sameReview(view, impact) || evidence.data.claim.id !== c.id)
        throw Error();
    panel.append(button("‹ All claims", () => void render("Change review"), "link"), node("h2", c.subject), node("p", c.sentence, "lead"), row("Basis", c.basis), row("Stored status", c.status), row("Affected claims", impact.data.affected.join(", ")));
    if (c.continuity_break)
        panel.append(fold("Why an earlier approval cannot carry forward", c.continuity_break));
    if (c.unqualified_records.length)
        panel.append(node("p", "Review required for " + c.unqualified_records.join(", "), "warning"));
    const pending = inbox(view.ledger).get(c.id) ?? [];
    for (const e of pending)
        panel.append(node("p", "Agent proposal · " + e.reason, "note"));
    panel.append(node("h2", "Sources and checks"));
    for (const r of Object.values(evidence.data.records)) {
        if (r.type === "source") {
            panel.append(node("code", r.path + " · " + r.lines?.start + "–" + r.lines?.end), node("pre", evidence.data.cited_text[r.id] ?? "Citation unavailable"));
        }
        else if (r.type === "result") {
            panel.append(row(r.id + " · " + r.outcome, "Control " + r.control_outcome + " · Witness " + (r.witness_reached ? "reached" : "missing")));
        }
        else if (r.type === "obligation" || r.type === "assumption")
            panel.append(node("p", r.sentence));
    }
    panel.append(fold("All records and trace steps", evidence.data.records));
    const path = view.data.trust?.paths[c.id];
    if (path) {
        panel.append(node("h2", "What the evidence supports"), row("First unverified link", path.first_unestablished.replaceAll("_", " ")));
        for (const link of path.links)
            panel.append(row(link.from + " → " + link.to, link.status.replaceAll("_", " ")));
        panel.append(fold("Observed results", path.observations), fold("Dependencies", path.dependencies));
    }
    panel.append(decisions(view, c));
}
function warn(message) {
    alertBox.hidden = false;
    alertBox.textContent = message;
}
function feedbackNotices(panel, feedback) {
    if (feedback.history_complete === false)
        panel.append(node("p", "Earlier finding feedback is unavailable. This history is incomplete.", "note warning"));
    if (feedback.behavior_changed_disabled === true)
        panel.append(node("p", "Behavior-changed findings are paused. An owner can use reenable-feedback with a reviewed revision to re-enable the category.", "note warning"));
}
function feedbackCard(view, feedback, item) {
    const card = node("section", "", "feedback-card");
    const claim = view.data.claims[item.claim];
    card.append(node("h3", claim?.id === item.claim ? claim.subject : item.claim), node("p", "Confirmed finding · Priority " + item.impact + " · Rank " + item.rank), node("p", "Suggested fix · " + item.suggested_fix), row("Finding", item.finding), row("Check", item.check));
    if (claim?.id === item.claim)
        card.append(button("View claim " + item.claim, () => showClaim(claim), "link"));
    if (item.answer !== null) {
        card.append(node("p", (item.answer === "fix" ? "Fix" : "Not useful") + " · " + item.seconds + " seconds", "note"));
        return card;
    }
    if (!item.current || item.revision !== view.revision || item.network !== view.network ||
        !Object.hasOwn(view.data.claims, item.claim) || claim?.id !== item.claim || view.holds.length > 0) {
        card.append(node("p", "Response unavailable for this review", "note warning"));
        return card;
    }
    const form = node("form");
    const action = node("select");
    action.required = true;
    action.setAttribute("aria-label", "Response for " + item.finding);
    action.add(new Option("Choose a response", ""));
    action.add(new Option("Fix", "fix"));
    action.add(new Option("Not useful", "not_useful"));
    const reason = node("input");
    reason.id = "feedback-reason-" + item.finding;
    reason.required = true;
    reason.maxLength = 1024;
    reason.setAttribute("aria-label", "Response reason for " + item.finding);
    const seconds = node("input");
    seconds.id = "feedback-seconds-" + item.finding;
    seconds.type = "number";
    seconds.min = "1";
    seconds.max = "86400";
    seconds.step = "1";
    seconds.required = true;
    seconds.setAttribute("aria-label", "Active review seconds for " + item.finding);
    const submit = node("button", "Record response", "primary");
    submit.type = "submit";
    const reasonLabel = node("label", "Reason");
    reasonLabel.htmlFor = reason.id;
    const secondsLabel = node("label", "Active review time in seconds");
    secondsLabel.htmlFor = seconds.id;
    form.append(node("h4", "Your response"), node("p", "A fresh personal confirmation is required. The response records feedback and does not approve the claim or apply a fix.", "muted"), action, reasonLabel, reason, secondsLabel, seconds, submit);
    form.onsubmit = async (event) => {
        event.preventDefault();
        const duration = Number(seconds.value);
        if (!reason.value.trim() || !["fix", "not_useful"].includes(action.value) ||
            !Number.isSafeInteger(duration) || duration < 1 || duration > 86400 || submit.disabled)
            return;
        submit.disabled = true;
        const ticket = generation;
        try {
            const result = await api(action.value, { claim: item.claim, reason: reason.value, expected_log: view.log,
                feedback: { finding: item.finding, tip: feedback.tip, seconds: duration } });
            if (!sameReview(view, result) || result.data.finding !== item.finding)
                throw Error();
            if (ticket === generation)
                await render("Ledger");
        }
        catch {
            if (ticket === generation)
                warn("Response unconfirmed. Refresh and check the ledger before trying again.");
        }
    };
    card.append(form);
    return card;
}
async function showHistory(panel, view) {
    panel.append(node("h2", "Revision history"), node("p", "Stored observations for these revisions. They do not record owner decisions or establish a new check result.", "muted"));
    try {
        const history = await api("replay_history");
        if (!sameReview(view, history) || !validHistory(history.data, view.revision, view.network))
            throw Error();
        if (history.data.older)
            panel.append(node("p", "Earlier revisions are available outside this page. This history is incomplete.", "note warning"));
        const list = node("ol", "", "history");
        list.setAttribute("aria-label", "Revision history, oldest first");
        for (const entry of history.data.entries) {
            const item = node("li");
            const current = entry.revision === view.revision && entry.network === view.network;
            const title = node("strong", current ? "Current revision" : "Earlier revision");
            item.append(title, node("code", entry.revision), node("p", `Findings ${entry.findings} · Gaps ${entry.gaps} · Questions ${entry.questions}`), node("p", `Missing sources ${historyCount(entry.missing_sources)} · Unchecked ${historyCount(entry.unchecked)} · Sources cut off ${historyCount(entry.sources_cut_off)}`, entry.missing_sources !== null && entry.missing_sources > 0 ? "warning" : "muted"));
            if (entry.stopped)
                item.append(node("p", "Review stopped before completion", "warning"));
            list.append(item);
        }
        panel.append(list);
    }
    catch {
        panel.append(node("p", "Revision history is unavailable or changed. Refresh to try again.", "note warning"));
    }
}
async function render(next) {
    screen = next;
    const ticket = ++generation;
    alertBox.hidden = true;
    content.replaceChildren(node("p", "Loading review…"));
    nav.replaceChildren(...screens.map((name, i) => {
        const b = button("", () => void render(name));
        const number = node("span", "0" + (i + 1));
        number.setAttribute("aria-hidden", "true");
        b.append(number, name);
        if (name === next)
            b.setAttribute("aria-current", "page");
        return b;
    }));
    try {
        const view = await api("get_guarantees");
        if (ticket !== generation)
            return;
        document.querySelector("#target").textContent = view.target;
        document.querySelector("#revision").textContent = view.revision.slice(0, 12);
        const d = view.data;
        const claims = Object.values(d.claims);
        const panel = node("section");
        const title = node("h1", next);
        title.tabIndex = -1;
        panel.append(node("div", "Advisory review", "eyebrow"), title);
        if (view.holds.length)
            panel.append(node("p", "On hold · " + view.holds.map(s => s.replaceAll("_", " ")).join(", "), "note warning"));
        switch (next) {
            case "Change review": {
                const metrics = node("div", "", "metrics");
                for (const [n, label] of [[claims.length, "Claims"], [Array.isArray(d.findings) ? d.findings.length : undefined, "Findings"], [Array.isArray(d.gaps) ? d.gaps.length : undefined, "Gaps"], [inbox(view.ledger).size, "Awaiting decision"]]) {
                    const m = node("div");
                    m.append(node("strong", n?.toString() ?? "—"), node("span", label));
                    metrics.append(m);
                }
                panel.append(metrics, node("h2", "Claims at this revision"));
                if (claims.length) {
                    const head = node("div", "", "claim head");
                    head.append(node("span", "Behavior"), node("span", "Evidence"), node("span", "Approval"));
                    panel.append(head, ...claims.map(claimRow));
                }
                else
                    panel.append(node("p", "No claims recorded"));
                panel.append(node("h2", "Review scope"), node("p", "These are recorded observations. Gaps and unchecked cases are not findings.", "muted"), scopeSection("Findings", "finding", d.findings, d.claims), scopeSection("Gaps", "gap", d.gaps, d.claims), scopeSection("Unchecked cases", "unchecked", d.unchecked, d.claims), scopeSection("Missing sources", "missing source", d.missing_sources, d.claims), scopeSection("Cut-off source comparisons", "cut-off source comparison", cutoffRecords(d.sources_cut_off, d.new_checks), d.claims), fold("Questions", d.suspected), fold("New checks", d.new_checks), fold("Search limits", d.limits), fold("Previous network", d.previous));
                break;
            }
            case "Decision inbox": {
                const pending = inbox(view.ledger);
                panel.append(node("h2", "Confirmed findings"));
                if (d.feedback == null)
                    panel.append(node("p", "No confirmed findings available at this revision", "muted"));
                else if (!validFeedback(d.feedback))
                    panel.append(node("p", "Finding feedback is unavailable. Refresh to try again.", "note warning"));
                else {
                    feedbackNotices(panel, d.feedback);
                    const current = d.feedback.items.filter(i => i.current && i.revision === view.revision && i.network === view.network && i.answer === null);
                    if (!current.length)
                        panel.append(node("p", "No confirmed findings awaiting a response", "muted"));
                    for (const item of current)
                        panel.append(feedbackCard(view, d.feedback, item));
                }
                panel.append(node("h2", "Agent requests"));
                if (!pending.size)
                    panel.append(node("p", "No outstanding requests at this revision"));
                for (const [id, entries] of pending) {
                    if (d.claims[id])
                        panel.append(claimRow(d.claims[id]));
                    for (const e of entries)
                        panel.append(node("p", e.operation.replaceAll("_", " ") + " · " + e.reason, "note"));
                }
                break;
            }
            case "Claim detail":
                if (selected && d.claims[selected])
                    await detail(panel, view, d.claims[selected]);
                else
                    panel.append(node("p", claims.length ? "Choose a claim to inspect its evidence" : "No claims recorded"), ...claims.map(claimRow));
                break;
            case "Trusted base":
                panel.append(row("Revision", view.revision), row("Network", view.network), node("h2", "Execution environment"), node("pre", JSON.stringify(d.environment ?? "No environment recorded", null, 2)), node("p", "Trace evidence applies to the checked examples. Deployment correspondence remains unverified."));
                for (const [id, item] of Object.entries(d.trust?.trusted_base ?? {})) {
                    panel.append(node("h2", item.kind.replaceAll("_", " ")), fold(id, item.record), row("Personally approved claims", item.personally_approved.join(", ") || "None"));
                    for (const cid of item.claims)
                        if (d.claims[cid])
                            panel.append(claimRow(d.claims[cid]));
                }
                break;
            case "Settings":
                panel.append(node("p", "Session policy is read-only"), row("Access", "Local owner"), row("Enforcement", "Disabled"), row("Model calls", "Disabled in this session"), row("Review scope", "One revision and network"), row("Recorded model spend (USD)", d.spent_usd ?? "Unavailable"), fold("Stored run limits", d.limits));
                break;
            case "Ledger":
                panel.append(node("h2", "Owner decisions and requests"));
                if (!view.ledger.length)
                    panel.append(node("p", "No decisions or requests at this revision"));
                for (const entry of [...view.ledger].reverse()) {
                    panel.append(row(entry.at, entry.actor), node("p", entry.operation.replaceAll("_", " ") + " · " + entry.claim), node("p", entry.reason, "note"));
                }
                panel.append(node("h2", "Finding responses"));
                if (d.feedback == null)
                    panel.append(node("p", "No finding feedback available", "muted"));
                else if (!validFeedback(d.feedback))
                    panel.append(node("p", "Finding feedback is unavailable. Refresh to try again.", "note warning"));
                else {
                    feedbackNotices(panel, d.feedback);
                    if (!d.feedback.items.length && d.feedback.history_complete !== false)
                        panel.append(node("p", "No finding feedback recorded", "muted"));
                    for (const item of [...d.feedback.items].reverse()) {
                        panel.append(node("h3", item.current && item.revision === view.revision && item.network === view.network ? "Current revision" : "Earlier revision"), row("Claim", item.claim), row("Revision", item.revision), row("Finding", item.finding), node("p", item.answer === null ? "Awaiting response" : (item.answer === "fix" ? "Fix" : "Not useful") + " · " + item.seconds + " seconds"), node("p", "Suggested fix · " + item.suggested_fix, "muted"));
                    }
                }
                await showHistory(panel, view);
        }
        if (ticket !== generation)
            return;
        content.replaceChildren(panel);
        title.focus();
    }
    catch {
        if (ticket !== generation)
            return;
        content.replaceChildren();
        warn("Review unavailable. Refresh or reopen the private link from the terminal.");
    }
}
document.querySelector("#refresh").onclick = () => void render(screen);
void render(screen);
