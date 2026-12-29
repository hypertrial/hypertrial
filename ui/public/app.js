import { cutoffRecords, format, historyCount, inbox, sameReview, screens, validFeedback, validHistory, validSettings } from "./state.js";
const secret = location.hash.slice(1);
history.replaceState(null, "", "/");
const content = document.querySelector("#content");
const nav = document.querySelector("nav");
const alertBox = document.querySelector('[role="alert"]');
let selected;
let screen = "Change review";
let generation = 0;
let previewMode;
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
    if (previewMode && !["get_guarantees", "get_evidence", "change_impact", "replay_history"].includes(operation))
        throw Error();
    const r = await fetch("/review", { method: "POST", credentials: "omit", redirect: "error",
        headers: { "Content-Type": "application/json", "X-Session": secret },
        body: JSON.stringify({ format, operation, ...fields }) });
    if (!r.ok)
        throw Error();
    const value = await r.json();
    const preview = value.preview === true && value.owner_session === false;
    if (value.format !== format || value.operation !== operation || (!preview && (!value.owner_session || value.preview === true)) ||
        value.permitted_to_block !== false || !value.network || !value.revision || !value.log)
        throw Error();
    if (previewMode !== undefined && previewMode !== preview)
        throw Error();
    previewMode = preview;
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
            const range = r.lines ? " · " + r.lines.start + "–" + r.lines.end : "";
            panel.append(node("code", r.path + range), node("pre", evidence.data.cited_text[r.id] ?? "Citation unavailable"));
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
        for (const link of path.links) {
            panel.append(row(link.from + " → " + link.to, link.status.replaceAll("_", " ")));
            if (typeof link.missing_evidence === "string")
                panel.append(node("p", link.missing_evidence, "muted"));
        }
        panel.append(fold("Observed results", path.observations), fold("Dependencies", path.dependencies));
    }
    if (!view.preview)
        panel.append(decisions(view, c));
}
function warn(message) {
    alertBox.hidden = false;
    alertBox.textContent = message;
    alertBox.tabIndex = -1;
    alertBox.focus();
}
function localFindings(panel, data) {
    const values = data.local_findings;
    if (values === undefined && data.local_findings_held === undefined)
        return;
    const rows = Array.isArray(values) ? values.map(recordObject) : [];
    const pin = (value) => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
    if (data.local_findings_held !== undefined || !Array.isArray(values) || rows.length > 256 ||
        (data.local_findings_incomplete !== undefined && data.local_findings_incomplete !== true) ||
        new Set(rows.map(r => r.case_sha256)).size !== rows.length ||
        rows.some(r => r.format !== "hypertrial-local-finding/1" || r.status !== "reproduced_local_finding" ||
            r.reviewer_independence !== "declared_unverified" || r.independently_confirmed !== false ||
            r.permitted_to_block !== false || r.permitted_to_publish !== false || r.owner_approved !== false ||
            !pin(r.case_sha256) || !pin(r.assessment_sha256) || !recordText(r.check) ||
            typeof r.claim !== "string" || !Object.hasOwn(data.claims, r.claim))) {
        panel.append(node("p", "Local findings are on hold. Check the case files and refresh.", "note warning"));
        return;
    }
    if (data.local_findings_incomplete === true) {
        panel.append(node("p", "Local findings are incomplete. A signed review is in progress and its finding is withheld.", "note warning"));
    }
    if (!rows.length)
        return;
    panel.append(node("h2", "Reproduced local findings"), node("p", "A fresh run reproduced each failure. The assessing agent declared independence, which remains unverified. These findings stay out of the signed inbox.", "muted"));
    for (const r of rows) {
        const claim = data.claims[recordText(r.claim)];
        const section = node("article");
        section.append(node("h3", claim.sentence), row("Failed check", recordText(r.check)));
        const difference = recordObject(r.difference);
        if (typeof difference.expected === "string" && difference.expected.length <= 256 &&
            typeof difference.observed === "string" && difference.observed.length <= 256) {
            section.append(row("Expected", difference.expected), row("Observed", difference.observed));
        }
        else {
            section.append(node("p", "The verified difference is unavailable in this view.", "muted"));
        }
        section.append(button("View claim " + claim.id, () => showClaim(claim), "link"), fold("Reproduction evidence", { claim: r.claim, case_sha256: r.case_sha256, assessment_sha256: r.assessment_sha256 }));
        panel.append(section);
    }
}
function draftObservations(panel, value) {
    const onboarding = recordObject(value);
    const existing = recordObject(onboarding.existing_tests);
    const receipt = recordObject(onboarding.receipt);
    const tests = existing.tests;
    panel.append(node("h2", "Agent draft and existing tests"), node("p", "These observations describe this revision only. They cannot establish intent or approve a claim.", "muted"));
    if (existing.format !== "hypertrial-existing-tests/1" || !Array.isArray(tests) || !tests.length ||
        !tests.every(t => t && typeof t.id === "string" && t.id && ["passed", "failed"].includes(t.outcome)) ||
        receipt.format !== "hypertrial-observation/1" || !recordText(receipt.outcome) || !recordText(receipt.control_outcome)) {
        panel.append(node("p", "Draft observations are incomplete.", "note warning"));
        return;
    }
    for (const test of tests)
        panel.append(row(test.id, test.outcome));
    panel.append(row("Draft trace", recordText(receipt.outcome)), row("Negative control", recordText(receipt.control_outcome)), fold("Draft digest and observation receipts", onboarding));
}
function feedbackNotices(panel, feedback) {
    if (feedback.history_complete === false)
        panel.append(node("p", "Earlier finding feedback is unavailable. This history is incomplete.", "note warning"));
    if (feedback.approved_break_disabled === true)
        panel.append(node("p", "Approved-claim break findings are paused. An owner may review and re-enable this category.", "note warning"));
    if (feedback.behavior_changed_disabled === true)
        panel.append(node("p", "Behavior-changed findings are paused. An owner can use reenable-feedback with a reviewed revision to re-enable the category.", "note warning"));
}
function settingsForm(view, settings) {
    const form = node("form");
    const weekly = node("input");
    weekly.id = "settings-weekly";
    weekly.type = "number";
    weekly.min = "1";
    weekly.max = "1000";
    weekly.step = "1";
    weekly.required = true;
    weekly.value = String(settings.next_weekly_limit);
    const weeklyLabel = node("label", "Finding allowance starting next week");
    weeklyLabel.htmlFor = weekly.id;
    const fast = node("input");
    fast.id = "settings-fast";
    fast.type = "number";
    fast.min = "1";
    fast.max = "86400";
    fast.step = "1";
    fast.required = true;
    fast.value = String(settings.fast_seconds);
    const fastLabel = node("label", "Fast review target in seconds");
    fastLabel.htmlFor = fast.id;
    const nightly = node("input");
    nightly.id = "settings-nightly";
    nightly.type = "checkbox";
    nightly.checked = settings.nightly;
    const nightlyLabel = node("label", "Allow scheduled nightly sweeps", "checkbox-label");
    nightlyLabel.htmlFor = nightly.id;
    const submit = node("button", "Update settings", "primary");
    submit.type = "submit";
    form.append(node("h2", "Review settings"), row("This week", `${settings.used} of ${settings.weekly_limit} findings presented`), row("Registered projects", String(settings.registered_projects)), node("p", "The allowance resets Monday at 00:00 UTC. An allowance change applies next week.", "muted"), node("p", "A fresh biometric confirmation is required for every settings change.", "note"), weeklyLabel, weekly, fastLabel, fast, nightlyLabel, nightly, node("p", "An external scheduler must start each nightly sweep.", "muted"), submit);
    form.onsubmit = async (event) => {
        event.preventDefault();
        const limit = Number(weekly.value);
        const seconds = Number(fast.value);
        if (!weekly.value || !fast.value || !Number.isSafeInteger(limit) || limit < 1 || limit > 1000 ||
            !Number.isSafeInteger(seconds) || seconds < 1 || seconds > 86400 || submit.disabled)
            return;
        submit.disabled = true;
        const ticket = generation;
        try {
            const result = await api("update_settings", { expected_log: view.log, settings: { tip: settings.tip, week: settings.week,
                    weekly_limit: limit, fast_seconds: seconds, nightly: nightly.checked } });
            if (!sameReview(view, result))
                throw Error();
            if (ticket === generation)
                await render("Settings");
        }
        catch {
            if (ticket === generation)
                warn("Settings unconfirmed. Refresh and check the current settings before trying again.");
        }
    };
    return form;
}
function reviewTiming(value, delivery = false) {
    if (value == null || typeof value !== "object" || Array.isArray(value))
        return null;
    const t = value;
    const duration = (n) => typeof n === "number" && Number.isSafeInteger(n) && n >= 0 ? (n / 1000).toFixed(2) + " s" : null;
    if (delivery) {
        const confirmed = duration(t.confirmation_elapsed_ms);
        const shown = duration(t.delivery_elapsed_ms);
        if (!confirmed || !shown || typeof t.timely_delivery !== "boolean")
            return null;
        return node("p", "Signed reviews verified after " + confirmed + " · Presented after " + shown +
            (t.timely_delivery ? " · Within budget" : " · No timely delivery credit"), "muted");
    }
    const elapsed = duration(t.initial_elapsed_ms);
    if (!elapsed || !Number.isSafeInteger(t.budget_seconds))
        return node("p", "First result pending", "note");
    const state = t.first_result_status !== "advisory" ? "incomplete" : t.initial_within_budget === true ? "within budget" : "late";
    return node("p", "First local result in " + elapsed + " · " + state + " · " + t.budget_seconds + " s budget", "note");
}
function feedbackCard(view, feedback, item) {
    const card = node("section", "", "feedback-card");
    const claim = view.data.claims[item.claim];
    card.append(node("h3", claim?.id === item.claim ? claim.subject : item.claim), node("p", "Confirmed finding · Priority " + item.impact + " · Rank " + item.rank), node("p", "Suggested fix · " + item.suggested_fix), row("Finding", item.finding), row("Check", item.check));
    if (item.category === "breaks_approved_claim")
        card.append(node("p", "Breaks an approved claim · Advisory only", "note"));
    const timing = reviewTiming(item.timing, true);
    if (timing)
        card.append(timing);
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
// Refuse a partial, malformed or stale sequence rather than presenting it as
// a clear review. Rendering uses textContent, including for target output.
function previewHistory(view, rows = view.data.observation_history) {
    if (view.data.observation_history_held !== undefined || !Array.isArray(rows) || !rows.length || rows.length > 256)
        return null;
    const text = (value) => typeof value === "string" && value.length > 0 && value.length <= 4096;
    const draftText = (value) => typeof value === "string" && value.length > 0 && new TextEncoder().encode(value).length <= 256 * 1024;
    const digest = (value) => typeof value === "string" && /^[a-f0-9]{64}$/.test(value);
    const valid = rows.every(value => {
        const entry = recordObject(value);
        const item = recordObject(entry.observation);
        const difference = item.difference === null ? null : recordObject(item.difference);
        return text(entry.revision) && text(entry.network) && item.label === "Observation from an unapproved draft" &&
            text(item.subject) && draftText(item.condition) && draftText(item.guarantee) &&
            Array.isArray(item.tests) && item.tests.length > 0 && item.tests.length <= 4096 && item.tests.every((t) => {
            const test = recordObject(t);
            return text(test.id) && test.id.length <= 1024 && ["passed", "failed", "incomplete"].includes(recordText(test.outcome));
        }) && ["passed", "failed", "incomplete"].includes(recordText(item.outcome)) &&
            ["baseline", "changed", "repaired", "unchanged", "incomparable"].includes(recordText(item.comparison)) &&
            (difference === null || (text(difference.expected) && text(difference.observed) &&
                difference.expected.length <= 256 && difference.observed.length <= 256)) &&
            text(item.control_outcome) && typeof item.witness_reached === "boolean" &&
            (item.outcome === "incomplete" || (item.control_outcome === "failed" && item.witness_reached === true)) &&
            (item.comparison !== "repaired" || item.outcome === "passed") &&
            (item.comparison !== "changed" || item.outcome === "failed") &&
            (difference === null || item.outcome === "failed") &&
            digest(item.draft_sha256) && digest(item.log_sha256) && digest(item.snapshot_sha256) &&
            item.owner_approved === false && item.independently_confirmed === false &&
            item.permitted_to_block === false && item.permitted_to_publish === false;
    });
    if (!valid)
        return null;
    const last = rows[rows.length - 1];
    if (last.revision !== view.revision || last.network !== view.network)
        return null;
    return rows;
}
function observationCard(entry, current, claims) {
    const o = entry.observation;
    const card = node("article", "", "observation-card");
    const title = current ? "Current revision" : "Earlier revision";
    card.append(node("p", o.label, "eyebrow"), node("h2", o.subject), node("p", o.condition + " · " + o.guarantee, "lead"), row(title, entry.revision), row("Draft check", o.outcome), row("Comparison", o.comparison));
    for (const test of o.tests)
        card.append(row("Existing test · " + test.id, test.outcome));
    if (o.difference)
        card.append(row("Expected", o.difference.expected), row("Observed", o.difference.observed));
    else if (o.outcome === "failed")
        card.append(node("p", "The verified difference is unavailable in this view.", "note warning"));
    card.append(row("Negative control", o.control_outcome), row("Witness", o.witness_reached ? "Reached" : "Not reached"), node("p", "The draft's intent and source support are unreviewed. This observation does not approve the behavior.", "muted"), fold("Evidence pins", { network: entry.network, snapshot_sha256: o.snapshot_sha256, draft_sha256: o.draft_sha256, log_sha256: o.log_sha256 }));
    const claim = current ? Object.values(claims).find(c => c.subject === o.subject) : undefined;
    if (claim)
        card.append(button("View claim " + claim.id, () => showClaim(claim), "link"));
    return card;
}
function previewReview(panel, view, next) {
    const entries = previewHistory(view);
    if (!entries) {
        panel.append(node("p", "Observation history is unavailable, incomplete or changed. Reopen the review to check the evidence.", "note warning"));
        return;
    }
    if (next === "Change review") {
        panel.append(observationCard(entries[entries.length - 1], true, view.data.claims));
        if (entries.length > 1)
            panel.append(button("View earlier observations", () => void render("Ledger"), "link"));
    }
    else {
        panel.append(node("h2", "Observation history"), node("p", "Recorded checks for these revisions. Earlier observations remain available after a repair.", "muted"));
        for (const [index, entry] of entries.entries())
            panel.append(observationCard(entry, index === entries.length - 1, view.data.claims));
    }
}
function navigation(next, preview) {
    const visible = preview ? ["Change review", "Claim detail", "Ledger"] : screens;
    nav.replaceChildren(...visible.map((name, i) => {
        const b = button("", () => void render(name));
        const number = node("span", "0" + (i + 1));
        number.setAttribute("aria-hidden", "true");
        b.append(number, name);
        if (name === next)
            b.setAttribute("aria-current", "page");
        return b;
    }));
}
let closeExplorer;
async function render(next) {
    closeExplorer?.();
    closeExplorer = undefined;
    screen = next;
    const ticket = ++generation;
    alertBox.hidden = true;
    content.replaceChildren(node("p", "Loading review…"));
    if (previewMode === undefined)
        nav.replaceChildren();
    else
        navigation(next, previewMode);
    try {
        const view = await api("get_guarantees", { allow_held_feedback: true });
        if (ticket !== generation)
            return;
        if (view.preview && "explorer" in view.data) {
            const { explore } = await import("./explorer.js");
            if (ticket !== generation)
                return;
            const histories = recordObject(view.data.observation_histories);
            const byClaim = Object.fromEntries(Object.entries(histories).map(([id, rows]) => [id, previewHistory(view, rows)]));
            closeExplorer = explore(content, view, Object.keys(histories).length ? byClaim : previewHistory(view), id => api("get_evidence", { claim: id }), () => void render("Change review"));
            return;
        }
        navigation(next, view.preview === true);
        document.querySelector("#target").textContent = view.target;
        document.querySelector("#revision").textContent = view.revision.slice(0, 12);
        const d = view.data;
        const claims = Object.values(d.claims);
        const panel = node("section");
        const title = node("h1", next);
        title.tabIndex = -1;
        panel.append(node("div", view.preview ? "Local preview · Read only" : "Advisory review", "eyebrow"), title);
        if (view.preview)
            panel.append(node("p", "Only committed files are reviewed. Uncommitted changes are excluded.", "note warning"));
        if (view.holds.length)
            panel.append(node("p", "On hold · " + view.holds.map(s => s.replaceAll("_", " ")).join(", "), "note warning"));
        if (d.feedback_held === true) {
            panel.append(node("p", "Signed feedback and owner settings are on hold. Local review remains available.", "note warning"));
        }
        if (d.timing_held === true) {
            panel.append(node("p", "Timing is unavailable. This review receives no timing credit.", "note warning"));
        }
        if (view.preview && (next === "Change review" || next === "Ledger")) {
            previewReview(panel, view, next);
            if (ticket !== generation)
                return;
            content.replaceChildren(panel);
            title.focus();
            return;
        }
        switch (next) {
            case "Change review": {
                const metrics = node("div", "", "metrics");
                for (const [n, label] of [[claims.length, "Claims"], [Array.isArray(d.findings) ? d.findings.length : undefined, "Findings"], [Array.isArray(d.gaps) ? d.gaps.length : undefined, "Gaps"], [inbox(view.ledger).size, "Awaiting decision"]]) {
                    const m = node("div");
                    m.append(node("strong", n?.toString() ?? "—"), node("span", label));
                    metrics.append(m);
                }
                panel.append(metrics);
                if (d.onboarding != null)
                    draftObservations(panel, d.onboarding);
                localFindings(panel, d);
                const timing = reviewTiming(d.timing);
                if (timing) {
                    panel.append(timing);
                    const records = d.timing.observations;
                    if (Array.isArray(records) && records.length) {
                        panel.append(node("h2", "First sweep observations"));
                        for (const record of records) {
                            if (record && typeof record.check === "string" && typeof record.outcome === "string") {
                                panel.append(row(record.check, record.outcome.replaceAll("_", " ")));
                            }
                        }
                        panel.append(node("p", "These observations need review before they can support a finding.", "muted"));
                    }
                    const delivered = validFeedback(d.feedback) ? d.feedback.items.filter(i => i.current && i.revision === view.revision && i.network === view.network) : [];
                    for (const item of delivered) {
                        const detail = reviewTiming(item.timing, true);
                        if (detail)
                            panel.append(detail);
                    }
                    if (!delivered.length && Array.isArray(d.findings) && d.findings.length)
                        panel.append(node("p", "Independent confirmation or presentation pending", "muted"));
                }
                panel.append(node("h2", "Claims at this revision"));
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
                if (d.feedback_held === true)
                    panel.append(node("p", "The signed journal could not be verified.", "muted"));
                else if (d.feedback == null)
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
                    panel.append(node("h2", item.kind.replaceAll("_", " ")), fold(id, item.record), row("Personally approved claims", item.personally_approved.join(", ") || "None"), row("Suspended approvals", item.suspended_approvals?.join(", ") || "None"));
                    for (const cid of item.claims)
                        if (d.claims[cid])
                            panel.append(claimRow(d.claims[cid]));
                }
                break;
            case "Settings":
                panel.append(row("Access", "Local owner"), row("Enforcement", "Disabled"), row("Model calls", "Disabled in this session"), row("Review scope", "One revision and network"), row("Recorded model spend (USD)", d.spent_usd ?? "Unavailable"), fold("Stored run limits", d.limits));
                if (d.settings == null)
                    panel.append(node("p", "Session policy is read-only"));
                else if (!validSettings(d.settings))
                    panel.append(node("p", "Settings are unavailable. Refresh to try again.", "note warning"));
                else {
                    panel.append(settingsForm(view, d.settings), node("h2", "Transfer permissions"), node("p", "Transfer permissions are managed by the owner outside this screen.", "muted"), row("Anthropic", d.settings.transfers.anthropic), row("OpenAI", d.settings.transfers.openai));
                }
                break;
            case "Ledger":
                panel.append(node("h2", "Owner decisions and requests"));
                if (!view.ledger.length)
                    panel.append(node("p", "No decisions or requests at this revision"));
                for (const entry of [...view.ledger].reverse()) {
                    panel.append(row(entry.at, entry.actor), node("p", entry.operation.replaceAll("_", " ") + " · " + entry.claim), node("p", entry.reason, "note"));
                }
                panel.append(node("h2", "Finding responses"));
                if (d.feedback_held === true)
                    panel.append(node("p", "The signed journal could not be verified.", "muted"));
                else if (d.feedback == null)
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
