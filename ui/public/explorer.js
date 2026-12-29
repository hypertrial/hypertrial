import { sameReview } from "./state.js";
import { createGraph } from "./graph.js";
const short = (s) => s.slice(0, 7);
const title = (s) => s.charAt(0).toUpperCase() + s.slice(1);
const result = (s) => s === "passed" ? "Pass" : s === "failed" ? "Fail" : "Incomplete";
function el(tag, text = "", cls = "") {
    const n = document.createElement(tag);
    n.textContent = text;
    n.className = cls;
    return n;
}
function button(label, click, cls = "") {
    const b = el("button", label, cls);
    b.type = "button";
    b.onclick = click;
    return b;
}
const icons = {
    search: "M16 9.5a6.5 6.5 0 1 1-13 0 6.5 6.5 0 1 1 13 0M14.5 14.5 21 21",
    refresh: "M20 10a8 8 0 1 0-1 6M20 4v6h-6",
    lock: "M5 10h14v11H5zM8 10V7a4 4 0 0 1 8 0v3",
    graph: "M2 3h7v6H2zM15 15h7v6h-7zM9 6h8v9",
    list: "M3 5h1m4 0h13M3 12h1m4 0h13M3 19h1m4 0h13",
    history: "M3 5v6h6M3 11a9 9 0 1 1 2 7M12 7v5l3 2"
};
function icon(name) {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    svg.classList.add("ex-icon");
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", icons[name]);
    svg.append(path);
    return svg;
}
function fold(label, data) {
    const d = el("details");
    d.append(el("summary", label), el("pre", JSON.stringify(data, null, 2)));
    return d;
}
// Direct links come from a validated network. Missing or damaged data cannot
// establish an empty neighborhood, even when a transitive impact list exists.
export function dependencies(claims, edges) {
    const ids = new Set(claims.map(c => c.id));
    if (ids.size !== claims.length || !Array.isArray(edges))
        return null;
    const counts = new Map(claims.map(c => [c.id, 0]));
    const children = new Map();
    for (const pair of edges) {
        if (!pair || !ids.has(pair.prerequisite) || !ids.has(pair.dependent))
            return null;
        const { prerequisite: a, dependent: b } = pair;
        if (!children.has(a))
            children.set(a, []);
        children.get(a).push(b);
        counts.set(b, counts.get(b) + 1);
    }
    const roots = [...ids].filter(id => !counts.get(id));
    for (const id of roots)
        for (const next of children.get(id) ?? []) {
            counts.set(next, counts.get(next) - 1);
            if (!counts.get(next))
                roots.push(next);
        }
    return roots.length === ids.size ? edges : null;
}
function pinnedHistory(view, id, rows) {
    if (!id || !Object.hasOwn(view.data.claims, id) || !rows?.length ||
        view.holds.some(h => h !== "incomplete_update"))
        return [];
    const claim = view.data.claims[id];
    const last = rows[rows.length - 1].observation;
    if (claim.id !== id || claim.subject !== last.subject || claim.statement.guarantee !== last.guarantee ||
        claim.statement.condition !== last.condition)
        return [];
    const bundle = view.data.onboarding;
    const onboarding = bundle?.claims ? bundle.claims[id] : bundle;
    if (onboarding?.draft_sha256 !== last.draft_sha256 || onboarding?.receipt?.evidence_sha256 !== last.log_sha256 ||
        onboarding.receipt.pins?.revision !== view.revision)
        return [];
    const revisions = new Set();
    for (const [i, row] of rows.entries()) {
        if (revisions.has(row.revision) || !/^[a-f0-9]{64}$/.test(row.network))
            return [];
        revisions.add(row.revision);
        const o = row.observation, prev = rows[i - 1]?.observation;
        if (o.outcome === "failed" && (!o.difference || o.difference.expected === o.difference.observed))
            return [];
        if (o.comparison === "repaired" && prev?.outcome !== "failed")
            return [];
        if (o.comparison === "unchanged" && prev?.outcome !== o.outcome)
            return [];
        if (o.comparison === "changed" && !prev)
            return [];
        if (o.comparison === "baseline" && i !== 0)
            return [];
        if (o.comparison !== "incomparable" && prev &&
            (prev.draft_sha256 !== o.draft_sha256 || prev.subject !== o.subject ||
                prev.condition !== o.condition || prev.guarantee !== o.guarantee ||
                prev.outcome === "incomplete" || o.outcome === "incomplete" ||
                prev.tests.length !== o.tests.length || prev.tests.some((t, j) => t.id !== o.tests[j]?.id)))
            return [];
    }
    return rows;
}
function latestChange(rows, index) {
    for (let i = index; i >= 0; i--) {
        const o = rows[i].observation;
        if (o.comparison === "incomparable" || o.outcome === "incomplete")
            break;
        if (o.comparison === "changed" || o.comparison === "repaired")
            return i;
    }
    return -1;
}
function historyPanel(panel, rows, sizes, index, pick) {
    const end = rows.length - 1;
    const change = latestChange(rows, end);
    const pivot = change >= 0 && rows[change].observation.comparison === "repaired" ? change - 1 : change;
    const cols = end <= 2 ? rows.map((_, i) => i)
        : [...new Set([Math.max(0, pivot > 0 ? pivot - 1 : end - 2), pivot > 0 ? pivot : end - 1, end])];
    if (!cols.includes(index)) {
        cols[0] = index;
        cols.sort((a, b) => a - b);
    }
    const head = el("div", "", "ex-line");
    head.append(el("h2", "Observation history"));
    if (end > 2) {
        const select = el("select");
        select.setAttribute("aria-label", "All observations");
        rows.forEach(({ revision, observation: o }, i) => select.add(new Option(short(revision) + " · " + title(o.comparison), String(i), false, i === index)));
        select.onchange = () => pick(Number(select.value));
        head.append(select);
    }
    head.querySelector("h2")?.prepend(icon("history"));
    const table = el("table");
    const header = table.createTHead().insertRow();
    header.append(el("th", "Revision"));
    for (const i of cols) {
        const label = i === end ? "Current" : i === 0 ? "Baseline" : i === pivot ? "Change" : "Earlier";
        const th = el("th");
        const b = button(label, () => pick(i));
        b.append(el("code", short(rows[i].revision)));
        b.dataset.revision = String(i);
        b.setAttribute("aria-pressed", String(i === index));
        th.append(b);
        header.append(th);
    }
    const body = table.createTBody();
    function line(label, read) {
        const row = body.insertRow();
        row.append(el("th", label));
        for (const i of cols) {
            const o = rows[i].observation;
            const value = read(o, i);
            const bad = value === "Fail" || (label === "Queue size" && o.outcome === "failed");
            const cell = el("td", value, bad ? "ex-fail" : value === "Pass" ? "ex-pass" : "");
            if (value === "Pass" || value === "Fail") {
                const mark = el("span", bad ? "×" : "✓", "ex-mark");
                mark.setAttribute("aria-hidden", "true");
                cell.prepend(mark);
            }
            if (i === index)
                cell.classList.add("ex-active");
            row.append(cell);
        }
    }
    line(rows.some(r => r.observation.tests.length > 1) ? "Existing tests" : "Existing test", o => o.tests.every(t => t.outcome === "passed") ? "Pass" : o.tests.some(t => t.outcome === "failed") ? "Fail" : "Incomplete");
    line("Draft check", o => result(o.outcome));
    if (sizes?.length === rows.length)
        line("Queue size", (_, i) => String(sizes[i]));
    else
        line("Comparison", o => title(o.comparison));
    panel.replaceChildren(head, table);
}
function testList(tests) {
    const group = el("details");
    const passed = tests.filter(t => t.outcome === "passed").length;
    const failed = tests.filter(t => t.outcome === "failed").length;
    const incomplete = tests.length - passed - failed;
    const filter = el("input");
    filter.type = "search";
    filter.placeholder = "Filter tests by name or outcome";
    filter.setAttribute("aria-label", "Filter tests");
    const count = el("p", "", "ex-muted");
    count.setAttribute("role", "status");
    const cases = el("div", "", "ex-cases");
    const rows = tests.map(t => el("p", result(t.outcome) + " · " + t.id, "ex-test"));
    cases.append(...rows);
    filter.oninput = () => {
        const q = filter.value.trim().toLowerCase();
        const outcome = q === "pass" ? "passed" : q === "fail" ? "failed" : q;
        const byOutcome = ["passed", "failed", "incomplete"].includes(outcome);
        let found = 0;
        for (const [i, row] of rows.entries()) {
            const test = tests[i];
            row.hidden = byOutcome ? test.outcome !== outcome : !test.id.toLowerCase().includes(q);
            if (!row.hidden)
                found++;
        }
        cases.scrollTop = 0;
        count.textContent = !q ? "" : found ? found + " of " + tests.length + " tests" : "No matching tests";
    };
    filter.onkeydown = e => {
        if (e.key !== "Escape" || !filter.value || e.isComposing)
            return;
        e.stopPropagation();
        e.preventDefault();
        filter.value = "";
        filter.dispatchEvent(new Event("input"));
    };
    group.append(el("summary", `${tests.length} tests · ${passed} passed · ${failed} failed · ${incomplete} incomplete`), filter, count, cases);
    return group;
}
// Describe expectations from the recorded draft, never as observed values.
function traceSteps(record) {
    const trace = record;
    const steps = trace.body?.steps;
    if (!Array.isArray(steps) || !steps.length)
        return;
    const list = el("ol", "", "ex-steps");
    for (const step of steps) {
        const item = el("li");
        const call = step?.call;
        const assign = step?.assign;
        const expect = step?.expect;
        if (typeof call?.operation === "string" && Array.isArray(call.args)) {
            item.append(el("code", call.operation + "(" + call.args.map((arg) => JSON.stringify(arg)).join(", ") + ")"));
        }
        else if (typeof assign?.name === "string")
            item.append(el("code", assign.name + " = " + JSON.stringify(assign.value)));
        else
            item.append(el("pre", JSON.stringify(step, null, 2)));
        if (expect) {
            const expected = typeof expect.raises === "string" ? "Raises " + expect.raises :
                expect.completes === true ? "Completes" : Object.hasOwn(expect, "returns") ? "Returns " + JSON.stringify(expect.returns) : JSON.stringify(expect);
            item.append(el("p", "Expected · " + expected));
        }
        if (typeof step?.save === "string")
            item.append(el("p", "Save as " + step.save));
        if (Array.isArray(step?.observations))
            for (const obs of step.observations) {
                const label = obs?.length ? "length of " + obs.length : obs?.name ?? obs?.saved;
                item.append(el("p", typeof label === "string" ? "Expect " + label + " = " + JSON.stringify(obs.value) : JSON.stringify(obs)));
            }
        list.append(item);
    }
    return list;
}
function evidencePanel(container, entry, collection) {
    const o = entry.observation;
    container.append(el("h3", "Recorded tests"));
    if (typeof collection === "string" && collection.length > 0 && collection.length <= 4096)
        container.append(el("p", collection, "ex-hold"));
    if (o.tests.length > 12)
        container.append(testList(o.tests));
    else
        for (const t of o.tests)
            container.append(el("p", result(t.outcome) + " · " + t.id, "ex-test"));
    if (o.outcome === "incomplete") {
        container.append(el("p", "Incomplete check. Control and witness are unverified.", "ex-hold"));
    }
    else {
        container.append(el("p", "Negative control failed as expected. The witness reached the target."));
    }
    const links = el("div");
    container.append(links, fold("Evidence identifiers", { revision: entry.revision, network: entry.network,
        draft: o.draft_sha256, log: o.log_sha256, snapshot: o.snapshot_sha256 }));
    return links;
}
function linkedEvidence(container, detail, current, error, recordId) {
    container.replaceChildren();
    if (!current)
        container.append(el("p", "Only the observation and its identifiers are available for this earlier revision.", "ex-hold"));
    else if (error)
        container.append(el("p", "Evidence unavailable. Refresh or reopen the review.", "ex-hold"));
    else if (!detail)
        container.append(el("p", "Loading evidence…"));
    else {
        const records = Object.values(detail.records);
        for (const r of records) {
            const label = { check: "Check steps", result: "Execution result", obligation: "Obligation", assumption: "Assumption", source: "Source" }[r.type];
            if (!label)
                continue;
            const range = r.lines && Number.isInteger(r.lines.start) && Number.isInteger(r.lines.end)
                ? ":" + r.lines.start + "–" + r.lines.end : "";
            const where = r.type === "source" && r.path ? r.path + range : r.id;
            const d = el("details");
            d.append(el("summary", label + " · " + where));
            const preview = r.type === "source" ? el("pre", detail.cited_text[r.id] ?? "Cited text unavailable", "ex-excerpt") :
                r.type === "check" ? traceSteps(r) : r.sentence ? el("p", r.sentence) : undefined;
            if (preview)
                d.append(preview, fold("Raw record", r));
            else
                d.append(el("pre", JSON.stringify(r, null, 2)));
            if (r.id === recordId)
                d.open = true;
            container.append(d);
            if (d.open)
                d.querySelector("summary")?.focus();
        }
        container.append(fold("All linked records", detail.records));
    }
}
function explain(panel, rows, index, recording) {
    const entry = rows[index];
    const o = entry.observation;
    const change = latestChange(rows, index);
    const repaired = change >= 0 && rows[change].observation.comparison === "repaired";
    const mismatch = o.difference ? index : repaired ? change - 1 : -1;
    const prior = rows[mismatch];
    panel.append(el("h3", "What changed"));
    if (o.outcome === "incomplete" || o.comparison === "incomparable") {
        panel.append(el("p", o.outcome === "incomplete" ? "Incomplete check. Verify the witness and control before comparing." : "These inputs are incomparable. Review this result separately.", "ex-hold"));
        if (!o.difference && index !== rows.length - 1)
            panel.append(el("p", "Full evidence unavailable for this earlier revision.", "ex-muted"));
        if (!o.difference)
            return;
    }
    if (prior?.observation.difference) {
        const diff = prior.observation.difference;
        const pair = el("div", "", "ex-pair");
        pair.append(el("span", "Expected " + diff.expected), el("span", "Observed " + diff.observed));
        panel.append(el("p", (recording ? "The queue grew after rejection" : "Mismatch") + " at " + short(prior.revision) + "."), pair);
        if (recording)
            panel.append(el("p", "The existing test checked only for QueueFull. The draft also checked the size."));
        else if (prior.observation.tests.every(t => t.outcome === "passed"))
            panel.append(el("p", "The selected tests passed on that revision."));
        if (repaired)
            panel.append(el("p", "✓ Repaired at " + short(rows[change].revision), "ex-positive"));
    }
    else {
        panel.append(el("p", title(o.comparison) + " · Draft check " + o.outcome + "."));
    }
    if (index !== rows.length - 1)
        panel.append(el("p", "Full evidence is unavailable for this earlier revision. The graph stays on " + short(rows[rows.length - 1].revision) + ".", "ex-muted"));
}
function searchBox(claims, pick) {
    const dialog = el("dialog", "", "ex-search");
    dialog.setAttribute("aria-label", "Claim search");
    const input = el("input");
    input.placeholder = "Find by behavior or symbol";
    input.setAttribute("aria-label", "Find a claim");
    const results = el("div");
    function filter() {
        const q = input.value.trim().toLowerCase();
        const hit = claims.filter(c => [c.title, c.subject, c.condition, c.guarantee].some(v => v.toLowerCase().includes(q)));
        results.replaceChildren(...hit.map(c => {
            const b = button(c.title, () => { dialog.close(); pick(c.id); });
            b.append(el("code", c.subject));
            return b;
        }));
        if (!hit.length)
            results.append(el("p", "No matching claims"));
    }
    input.oninput = filter;
    dialog.onkeydown = e => {
        if (e.isComposing)
            return;
        if (e.target === input && e.key === "Enter")
            results.querySelector("button")?.click();
        if (e.key !== "ArrowDown" && e.key !== "ArrowUp")
            return;
        const items = [input, ...Array.from(results.querySelectorAll("button"))];
        const i = items.indexOf(document.activeElement);
        if (i < 0)
            return;
        e.preventDefault();
        items[(i + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]?.focus();
    };
    dialog.onclose = () => { input.value = ""; filter(); };
    dialog.append(input, results, button("Close", () => dialog.close()));
    filter();
    return dialog;
}
export function explore(host, view, history, read, refresh) {
    const p = view.data.explorer;
    if (!p || !["stored", "recording"].includes(p.source))
        throw Error();
    const recording = p.source === "recording";
    const histories = new Map();
    for (const id of Object.keys(view.data.claims)) {
        const rows = Array.isArray(history) || history === null ? (id === p.observation_claim ? history : null) : history[id] ?? null;
        histories.set(id, pinnedHistory(view, id, rows));
    }
    const onboarding = view.data.onboarding;
    const real = Object.values(view.data.claims).sort((a, b) => a.id.localeCompare(b.id, "en", { numeric: true })).map(c => {
        const label = onboarding?.claims?.[c.id]?.title;
        return { id: c.id, subject: c.subject, condition: c.statement.condition, guarantee: c.statement.guarantee,
            title: recording ? "Rejection preserves size" : typeof label === "string" && label.length > 0 && label.length <= 200 ? label : c.statement.guarantee };
    });
    if (!real.length || (p.observation_claim && !Object.hasOwn(view.data.claims, p.observation_claim)))
        throw Error();
    const cache = new Map();
    function detail(id) {
        if (!cache.has(id))
            cache.set(id, read(id).then(response => {
                const d = response.data;
                const expected = view.data.claims[id];
                if (!sameReview(view, response) || !response.preview || d.claim.id !== id ||
                    d.claim.subject !== expected.subject || d.claim.statement.condition !== expected.statement.condition ||
                    d.claim.statement.guarantee !== expected.statement.guarantee ||
                    Object.entries(d.records).some(([key, r]) => key !== r.id || !("revision" in r) || r.revision !== view.revision))
                    throw Error();
                const latest = histories.get(id)?.at(-1)?.observation;
                const resultId = id === "draft-claim" ? "draft-result" : id.replace(/-claim$/, "-result");
                const result = d.records[resultId];
                if (!latest || !result || result.type !== "result" || !("log_digest" in result) || result.log_digest !== latest.log_sha256 ||
                    (latest.outcome !== "incomplete" && result.outcome !== latest.outcome))
                    throw Error();
                return d;
            }));
        return cache.get(id);
    }
    const root = el("div", "", "ex");
    const top = el("div", "", "ex-top");
    const brand = document.querySelector(".brand").cloneNode(true);
    const name = el("strong", p.name, "ex-name");
    const scope = el("span", "", "ex-scope");
    const search = button("Find a claim", () => dialog.showModal(), "ex-find");
    search.prepend(icon("search"));
    search.setAttribute("aria-keyshortcuts", "Meta+k Control+k");
    const picker = el("select");
    picker.setAttribute("aria-label", "Example");
    top.append(brand, name);
    if (recording && p.example) {
        picker.add(new Option("Recorded queue", "recording"));
        picker.add(new Option("Illustrative network", "example"));
        picker.onchange = () => start(picker.value === "example");
        top.append(picker);
    }
    const lock = el("strong", "Read only", "ex-lock");
    lock.prepend(icon("lock"));
    const reload = button("Refresh", refresh, "ex-refresh");
    reload.prepend(icon("refresh"));
    top.append(scope, search, lock, reload);
    root.append(top);
    const workspace = el("div", "", "ex-work");
    const actions = el("div", "", "ex-tools");
    const canvas = el("div", "", "ex-canvas");
    const timeline = el("section", "", "ex-history");
    const inspector = el("section", "", "ex-inspector");
    inspector.setAttribute("aria-label", "Inspector");
    const tabs = el("div", "", "ex-tabs");
    const info = el("div", "", "ex-detail");
    inspector.append(tabs, info);
    workspace.append(actions, canvas, timeline, inspector);
    root.append(workspace);
    let graph, dialog;
    let cleanup = () => { };
    const narrow = matchMedia("(max-width: 850px)");
    const drawer = el("dialog", "", "ex-drawer");
    drawer.setAttribute("aria-label", "Claim inspector");
    root.append(drawer);
    function resize() {
        drawer.close();
        if (narrow.matches)
            drawer.append(inspector);
        else
            workspace.append(inspector);
    }
    let drawerNode;
    let drawerOrigin = null;
    drawer.addEventListener("close", () => {
        // A resize can replace the originating card while its dialog is open.
        if (drawer.open)
            return;
        if (drawerNode) {
            const target = Array.from(canvas.querySelectorAll("[data-gx-focus]")).find(node => node.dataset.gxFocus === drawerNode);
            target?.focus();
        }
        else if (drawerOrigin?.isConnected)
            drawerOrigin.focus();
        drawerNode = undefined;
        drawerOrigin = null;
    });
    function reveal(nodeId) {
        if (narrow.matches && !drawer.open) {
            drawerNode = nodeId;
            drawerOrigin = document.activeElement instanceof HTMLElement ? document.activeElement : null;
            drawer.showModal();
        }
    }
    function start(illustration) {
        cleanup();
        const example = illustration && recording ? p.example : undefined;
        const claims = example?.claims ?? real;
        const links = dependencies(claims, example ? example.dependencies : p.dependencies);
        const mismatch = claims.find(c => histories.get(c.id)?.at(-1)?.observation.outcome === "failed");
        const changed = claims.map(c => ({ id: c.id, at: latestChange(histories.get(c.id) ?? [], (histories.get(c.id)?.length ?? 0) - 1) }))
            .filter(c => c.at >= 0).sort((a, b) => b.at - a.at)[0];
        const focus = example?.focus ?? p.observation_claim ?? mismatch?.id ?? changed?.id ?? claims[0].id;
        let selected = focus;
        let mode = !example && claims.length === 1 ? "Evidence" : "Claims";
        let list = false;
        let index = (histories.get(focus)?.length ?? 0) - 1;
        let evidence = false;
        let data, error = false, sequence = 0;
        name.textContent = example ? "Illustrative queue" : p.name;
        name.title = name.textContent;
        scope.textContent = example ? "Illustration · No execution" : (recording ? "" : "Stored project · ") + "Graph " + short(view.revision) + " · Committed only";
        graph = createGraph(canvas);
        const modes = ["Claims", "Evidence", "Changes"];
        const modeButtons = modes.map(m => button(m, () => { mode = m; draw(); }));
        const formatButtons = ["Graph", "List"].map((m, i) => button(m, () => { list = i === 1; draw(); }));
        formatButtons[0].prepend(icon("graph"));
        formatButtons[1].prepend(icon("list"));
        const group = el("div", "", "ex-segments");
        group.append(...formatButtons);
        // Totals always describe the pinned revision, even while viewing a prior
        // observation or one focused neighborhood. Comparisons are not outcomes.
        const counts = el("div", "", "ex-counts");
        const n = claims.length;
        const plural = n === 1 ? "" : "s";
        const outcomes = claims.map(c => histories.get(c.id)?.at(-1)?.observation.outcome ?? "unavailable");
        counts.append(el("strong", n + " claim" + plural));
        if (example) {
            counts.append(" · " + n + " not run · " + n + " unapproved");
        }
        else {
            for (const outcome of ["passed", "failed", "incomplete", "unavailable"]) {
                const total = outcomes.filter(value => value === outcome).length;
                if (total)
                    counts.append(" · ", el("span", total + " " + outcome, outcome === "passed" ? "ex-pass" : outcome === "failed" ? "ex-fail" : "ex-hold"));
            }
            counts.append(" · " + n + " draft" + plural);
        }
        const heading = el("div", "", "ex-overview");
        heading.append(el("h1", "Claim lineage"), counts);
        actions.replaceChildren(heading, ...modeButtons, group, button("Inspect", () => reveal(), "ex-show"));
        const claimTab = button("Claim", () => inspect(false));
        const evidenceTab = button("Evidence", () => inspect(true));
        tabs.replaceChildren(claimTab, evidenceTab, button("Close", () => drawer.close(), "ex-show"));
        dialog = searchBox(claims, select);
        root.append(dialog);
        cleanup = () => { sequence++; dialog.remove(); graph.destroy(); canvas.replaceChildren(); };
        function entries() {
            return !example ? histories.get(selected) ?? [] : [];
        }
        function draw(revealSelection = false) {
            modeButtons.forEach((b, i) => b.setAttribute("aria-pressed", String(mode === modes[i])));
            formatButtons.forEach((b, i) => b.setAttribute("aria-pressed", String(list === (i === 1))));
            const nodes = claims.map(c => {
                const o = !example ? histories.get(c.id)?.at(-1)?.observation : undefined;
                const status = example ? "Not run" : o ? title(o.outcome) : "Unavailable";
                const comparison = o && !["baseline", "unchanged"].includes(o.comparison) ? o.comparison : undefined;
                return { ...c, status, comparison, approval: example ? "Unapproved" : "Draft" };
            });
            graph.update({ claims: nodes, dependencies: links, selected, focus, mode, list,
                selectedOutcome: entries().at(-1)?.observation.outcome, records: data?.records ?? null, select,
                inspect: id => {
                    index = entries().length - 1;
                    historyView();
                    // Open the drawer before trying to focus its selected record.
                    reveal(id);
                    inspect(true, id);
                } }, revealSelection);
        }
        function historyView() {
            const history = entries();
            if (!history.length) {
                timeline.replaceChildren(el("h2", example ? "Illustrative network" : "Observation history"), el("p", example ? "Not run. These claims illustrate dependencies only. No observations or approvals." : "Observation history is unavailable. Refresh or reopen the stored review to verify its evidence."));
                return;
            }
            historyPanel(timeline, history, recording ? p.sizes : undefined, index, i => {
                const fromSelect = document.activeElement?.tagName === "SELECT";
                index = i;
                historyView();
                inspect(false);
                timeline.querySelector(fromSelect ? "select" : '[data-revision="' + i + '"]')?.focus();
                reveal();
            });
        }
        let recordPanel;
        function inspect(showEvidence, recordId) {
            recordPanel = undefined;
            evidence = showEvidence;
            const c = claims.find(item => item.id === selected);
            claimTab.setAttribute("aria-pressed", String(!evidence));
            evidenceTab.setAttribute("aria-pressed", String(evidence));
            const entry = entries()[index];
            const behavior = entry?.observation ?? c;
            const heading = entry && (behavior.subject !== c.subject || behavior.condition !== c.condition || behavior.guarantee !== c.guarantee) ? behavior.guarantee : c.title;
            info.replaceChildren(el("h2", heading), el("code", behavior.subject, "ex-symbol"));
            info.scrollTop = 0;
            if (entry)
                info.append(el("p", "Observation · " + short(entry.revision), "ex-rev"));
            if (!evidence) {
                const condition = behavior.condition.replace(/[.]$/, "");
                const statement = example ? "When " + condition + ", " + behavior.guarantee : condition + ". " + behavior.guarantee;
                info.append(el("p", statement + (/[.?!]$/.test(statement) ? "" : "."), "ex-statement"));
                if (example)
                    info.append(el("span", "Unapproved · Not run", "ex-badge"));
                else
                    info.append(el("span", "Observation from an unapproved draft", "ex-badge"));
                if (entry)
                    explain(info, entries(), index, recording);
                if (!example) {
                    info.append(el("p", "On hold · Intent and source support are unreviewed.", "ex-hold"));
                    const limits = index === entries().length - 1 ? onboarding?.claims?.[c.id]?.limits : undefined;
                    if (typeof limits === "string" && limits.length > 0 && limits.length <= 4096) {
                        const scopeNote = el("p", limits, "ex-muted");
                        scopeNote.prepend(el("strong", "Scope · "));
                        info.append(scopeNote);
                    }
                    for (const hold of view.holds)
                        if (hold !== "incomplete_update")
                            info.append(el("p", hold.replaceAll("_", " "), "ex-hold"));
                }
                if (links) {
                    const direct = new Set(links.filter(l => l.prerequisite === c.id).map(l => l.dependent));
                    const pin = entry && index !== entries().length - 1 ? " at graph " + short(view.revision) : "";
                    info.append(el("p", direct.size + " direct dependent" + (direct.size === 1 ? "" : "s") + pin, "ex-muted"));
                }
                else
                    info.append(el("p", "Claim relationships unavailable. Refresh to check the graph.", "ex-hold"));
                if (entry)
                    info.append(button("Evidence details", () => { inspect(true); evidenceTab.focus(); }, "ex-link"));
            }
            else if (entry) {
                info.append(el("span", entry.observation.label, "ex-badge"));
                recordPanel = evidencePanel(info, entry, index === entries().length - 1 ? onboarding?.collection : undefined);
                linkedEvidence(recordPanel, data, index === entries().length - 1, error, recordId);
            }
            else
                info.append(el("p", example ? "Illustrative claims have no execution evidence." : "Evidence unavailable. Refresh or reopen the review."));
            if (error && !evidence && index === entries().length - 1)
                info.append(el("p", "Current evidence unavailable. Refresh or reopen the review.", "ex-hold"));
        }
        function select(id, keepClosed = false) {
            selected = id;
            index = entries().length - 1;
            error = false;
            data = undefined;
            const ticket = ++sequence;
            draw(true);
            historyView();
            inspect(false);
            if (!keepClosed)
                reveal(id);
            if (example || !entries().length)
                return;
            detail(id).then(d => {
                if (ticket !== sequence)
                    return;
                data = d;
                draw();
                if (recordPanel && index === entries().length - 1)
                    linkedEvidence(recordPanel, data, true, false);
            }).catch(() => {
                if (ticket !== sequence)
                    return;
                error = true;
                if (index !== entries().length - 1)
                    return;
                if (recordPanel)
                    linkedEvidence(recordPanel, undefined, true, true);
                else
                    inspect(false);
            });
        }
        select(focus, true);
    }
    function keydown(e) {
        if (dialog.open || drawer.open)
            return;
        if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
            e.preventDefault();
            dialog.showModal();
        }
        else if (e.key === "Escape" && graph.back())
            e.preventDefault();
    }
    host.replaceChildren(root);
    document.body.classList.add("exploring");
    function close() {
        cleanup();
        document.removeEventListener("keydown", keydown);
        narrow.removeEventListener("change", resize);
        document.body.classList.remove("exploring");
        root.remove();
    }
    try {
        resize();
        start(false);
        document.addEventListener("keydown", keydown);
        narrow.addEventListener("change", resize);
    }
    catch (e) {
        close();
        throw e;
    }
    return close;
}
