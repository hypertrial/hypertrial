const ns = "http://www.w3.org/2000/svg";
const cardWidth = 186, cardHeight = 100, columnGap = 66, rowGap = 20, margin = 32;
function element(tag, text = "", cls = "") {
    const result = document.createElement(tag);
    result.textContent = text;
    result.className = cls;
    return result;
}
function button(text, action, name = text) {
    const result = element("button", text);
    result.type = "button";
    result.setAttribute("aria-label", name);
    result.onclick = action;
    return result;
}
function svg(tag) {
    return document.createElementNS(ns, tag);
}
function sortIds(items) { return items.sort((a, b) => a.id.localeCompare(b.id, undefined, { numeric: true })); }
function statusClass(status) {
    const value = status.toLowerCase();
    return ["passed", "repaired"].includes(value) ? "gx-pass" :
        ["failed", "changed"].includes(value) ? "gx-fail" :
            ["incomplete", "incomparable"].includes(value) ? "gx-held" : "";
}
function statusLabel({ status, approval, comparison }) {
    const label = element("span", "", `gx-status ${statusClass(status)}`);
    if (status)
        label.append(element("span", status, "gx-outcome"));
    if (status && approval)
        label.append(document.createTextNode(" · "));
    if (approval)
        label.append(element("span", approval, "gx-approval"));
    if (comparison) {
        const text = comparison.charAt(0).toUpperCase() + comparison.slice(1);
        label.append(" ", element("span", text, "gx-comparison " + statusClass(comparison)));
    }
    return label;
}
/** Traverse only edges that are present. Keep shared descendants unique. */
function distances(start, edges, reverse) {
    const result = new Map([[start, 0]]);
    const queue = [start];
    for (let at = 0; at < queue.length; at++) {
        const current = queue[at];
        const next = edges.filter(e => (reverse ? e.to : e.from) === current)
            .map(e => reverse ? e.from : e.to).sort();
        for (const id of next)
            if (!result.has(id)) {
                result.set(id, result.get(current) + 1);
                queue.push(id);
            }
    }
    return result;
}
function claimsGraph(input, focus, leftDepth, rightDepth) {
    const claims = sortIds([...input.claims]);
    const ids = new Set(claims.map(c => c.id));
    const all = (input.dependencies ?? []).filter(e => ids.has(e.prerequisite) && ids.has(e.dependent) && e.prerequisite !== e.dependent)
        .map(e => ({ from: e.prerequisite, to: e.dependent, label: "depends on" }));
    const before = distances(focus, all, true), after = distances(focus, all, false);
    const levels = new Map([[focus, 0]]);
    for (const [id, depth] of before)
        if (depth && depth <= leftDepth)
            levels.set(id, -depth);
    for (const [id, depth] of after)
        if (depth && depth <= rightDepth)
            levels.set(id, depth);
    return {
        nodes: claims.filter(c => levels.has(c.id)).map(c => ({ ...c, kind: "claim" })),
        edges: all.filter(e => levels.has(e.from) && levels.has(e.to)), levels,
        leftHidden: [...before.values()].filter(d => d > leftDepth).length,
        rightHidden: [...after.values()].filter(d => d > rightDepth).length,
    };
}
/** Lay out the complete validated network. Disconnected claims remain visible. */
function overviewGraph(input) {
    const nodes = sortIds([...input.claims]).map(c => ({ ...c, kind: "claim" }));
    const ids = new Set(nodes.map(c => c.id));
    const edges = (input.dependencies ?? []).filter(e => ids.has(e.prerequisite) && ids.has(e.dependent) && e.prerequisite !== e.dependent)
        .map(e => ({ from: e.prerequisite, to: e.dependent, label: "depends on" }));
    const levels = new Map(nodes.map(c => [c.id, 0]));
    // The caller validates that the direct relationships form a DAG. Repeated
    // relaxation assigns a dependent after each of its prerequisites.
    for (let i = 0; i < nodes.length; i++)
        for (const edge of edges) {
            levels.set(edge.to, Math.max(levels.get(edge.to), levels.get(edge.from) + 1));
        }
    return { nodes, edges, levels, leftHidden: 0, rightHidden: 0 };
}
function evidenceGraph(input) {
    const selected = input.claims.find(c => c.id === input.selected);
    const root = selected ? { ...selected, kind: "claim" } : { id: input.selected, title: "Claim unavailable", subject: "", status: "Unavailable", approval: "", kind: "claim" };
    const records = input.records ?? {};
    const links = [];
    // Orient each evidence relationship from the claim toward its supporting record.
    for (const entry of Object.values(records)) {
        if (!entry || typeof entry !== "object")
            continue;
        let from = entry.from, to = entry.to;
        if (entry.type === "discharges" || entry.type === "evidences")
            [from, to] = [to, from];
        const labels = { derives: "requires", discharges: "checked by", evidences: "result", cites: "cites", rests_on: "rests on" };
        if (typeof from === "string" && typeof to === "string" && labels[entry.type])
            links.push({ from, to, label: labels[entry.type] });
    }
    const levels = distances(root.id, links, false);
    const nodes = [root];
    for (const [id] of levels) {
        if (id === root.id)
            continue;
        const record = records[id];
        if (!record || typeof record !== "object" || !["source", "assumption", "obligation", "check", "result"].includes(record.type)) {
            levels.delete(id);
            continue;
        }
        const kind = String(record.type);
        const path = typeof record.path === "string" ? record.path : "";
        const sourceTitle = record.role === "test" ? "Test source" : record.role === "doc" ? "Documentation" : record.role === "code" ? "Code source" : "Source";
        const title = kind === "result" ? "Check result" : kind === "check" ? "Behavior check" : kind === "obligation" ? "Obligation" : kind === "source" ? sourceTitle : "Assumption";
        const status = kind === "result" && input.selectedOutcome === "incomplete" ? "Incomplete" :
            kind === "result" && typeof record.outcome === "string" ? record.outcome : "";
        const steps = Array.isArray(record.body?.steps) ? record.body.steps.length : undefined;
        const range = record.lines && Number.isInteger(record.lines.start) && Number.isInteger(record.lines.end) ? `:${record.lines.start}–${record.lines.end}` : "";
        const subject = kind === "source" && path ? `${path.split("/").at(-1)}${range}` :
            kind === "obligation" && typeof record.statement?.guarantee === "string" ? record.statement.guarantee :
                kind === "check" && steps !== undefined ? `${steps} trace steps` :
                    kind === "result" && record.method === "trace" ? "Executed trace" : id;
        nodes.push({ id, title, subject, status, approval: "", kind, sourcePath: kind === "source" && path ? path + range : undefined });
    }
    return { nodes, levels, edges: links.filter(e => levels.has(e.from) && levels.has(e.to)), leftHidden: 0, rightHidden: 0 };
}
export function createGraph(host) {
    let input;
    let focus = "", leftDepth = 1, rightDepth = 1, zoom = 1, overview = true;
    let stageWidth = 0, stageHeight = 0;
    let evidenceFitted = false, destroyed = false;
    let observedWidth = 0, observedHeight = 0;
    const focusHistory = [];
    host.classList.add("gx-host");
    const notice = element("p", "", "gx-notice");
    const viewport = element("div", "", "gx-viewport");
    viewport.tabIndex = 0;
    viewport.setAttribute("role", "region");
    viewport.setAttribute("aria-label", "Claim graph. Use arrow keys to pan.");
    const frame = element("div", "", "gx-frame");
    const stage = element("div", "", "gx-stage");
    frame.append(stage);
    viewport.append(frame);
    const overlay = element("div", "", "gx-controls");
    const focusButton = button("Focus", () => {
        if (!input || !input.claims.some(c => c.id === input.selected) || (!overview && focus === input.selected))
            return;
        focusHistory.push({ focus, selected: input.selected, overview, leftDepth, rightDepth });
        focus = input.selected;
        overview = false;
        leftDepth = rightDepth = 1;
        render();
        fit(true);
    }, "Focus on selected claim");
    const allButton = button("Show all", () => {
        if (overview)
            return;
        overview = true;
        focusHistory.length = 0;
        render();
        fit(true);
        focusButton.focus();
    });
    const minus = button("−", () => setZoom(zoom / 1.2), "Zoom out");
    const plus = button("+", () => setZoom(zoom * 1.2), "Zoom in");
    const fitButton = button("Fit", () => fit(), "Fit graph");
    overlay.append(focusButton, allButton, minus, plus, fitButton);
    host.replaceChildren(notice, viewport, overlay);
    function setZoom(value) {
        zoom = Math.max(.35, Math.min(2, value));
        const width = Math.max(viewport.clientWidth, stageWidth * zoom);
        const height = Math.max(viewport.clientHeight, stageHeight * zoom);
        stage.style.transform = `scale(${zoom})`;
        frame.style.width = `${width}px`;
        frame.style.height = `${height}px`;
        stage.style.left = `${Math.max(0, (width - stageWidth * zoom) / 2)}px`;
        stage.style.top = `${Math.max(0, (height - stageHeight * zoom) / 2)}px`;
    }
    function fit(readable = false) {
        if (!stageWidth || !stageHeight)
            return;
        const fitScale = Math.min(1, (viewport.clientWidth - 24) / stageWidth, (viewport.clientHeight - 24) / stageHeight);
        // Keep cards readable when a large overview needs scrolling, especially
        // on a narrow screen.
        const minimum = overview && input?.mode !== "Evidence" && viewport.clientWidth < 580 ? .9 : .85;
        setZoom(readable ? Math.max(minimum, fitScale) : fitScale);
        const selected = stage.querySelector(".gx-selected");
        viewport.scrollLeft = selected ? Math.max(0, stage.offsetLeft + (selected.offsetLeft + selected.offsetWidth / 2) * zoom - viewport.clientWidth / 2) : 0;
        viewport.scrollTop = selected ? Math.max(0, stage.offsetTop + (selected.offsetTop + selected.offsetHeight / 2) * zoom - viewport.clientHeight / 2) : 0;
    }
    function revealSelected() {
        const selected = stage.querySelector(".gx-selected");
        if (!selected)
            return;
        const card = selected.getBoundingClientRect(), view = viewport.getBoundingClientRect();
        if (card.left < view.left)
            viewport.scrollLeft -= view.left - card.left;
        else if (card.right > view.right)
            viewport.scrollLeft += card.right - view.right;
        if (card.top < view.top)
            viewport.scrollTop -= view.top - card.top;
        else if (card.bottom > view.bottom)
            viewport.scrollTop += card.bottom - view.bottom;
    }
    const observer = new ResizeObserver(entries => {
        const box = entries[0]?.contentRect;
        if (!box || (box.width === observedWidth && box.height === observedHeight))
            return;
        observedWidth = box.width;
        observedHeight = box.height;
        if (input)
            requestAnimationFrame(() => { if (!destroyed) {
                render();
                if (!input?.list)
                    fit(true);
            } });
    });
    observer.observe(viewport);
    viewport.addEventListener("keydown", event => {
        if (event.target !== viewport || input?.list)
            return;
        const step = 80;
        const directions = { ArrowLeft: [-step, 0], ArrowRight: [step, 0], ArrowUp: [0, -step], ArrowDown: [0, step] };
        if (directions[event.key]) {
            event.preventDefault();
            const [x, y] = directions[event.key];
            viewport.scrollBy(x, y);
        }
        else if (event.key === "+" || event.key === "=") {
            event.preventDefault();
            setZoom(zoom * 1.2);
        }
        else if (event.key === "-") {
            event.preventDefault();
            setZoom(zoom / 1.2);
        }
    });
    viewport.addEventListener("wheel", event => {
        if (input?.list || (!event.ctrlKey && !event.metaKey))
            return;
        event.preventDefault();
        setZoom(zoom * (event.deltaY < 0 ? 1.08 : 1 / 1.08));
    }, { passive: false });
    function renderList(graph, evidence) {
        if (!input)
            return;
        const data = input;
        const list = element("ul", "", "gx-list");
        if (!evidence && data.dependencies === null)
            list.append(element("li", "Claim relationships are unavailable. Refresh the review to retry.", "gx-unavailable"));
        if (!evidence && data.dependencies?.length === 0)
            list.append(element("li", "No recorded claim dependencies.", "gx-relations"));
        for (const node of graph.nodes) {
            const li = element("li", "", "gx-list-item");
            const label = `${node.kind === "claim" ? "Claim" : node.kind}: ${node.title}`;
            const choose = button(node.title, () => node.kind === "claim" ? data.select(node.id) : data.inspect(node.id), node.sourcePath ? label + " · " + node.sourcePath : label);
            choose.dataset.gxFocus = node.id;
            if (node.id === data.selected)
                choose.setAttribute("aria-current", "true");
            const heading = element("div", "", "gx-list-heading");
            heading.append(choose, element("span", node.sourcePath ?? node.subject, "gx-symbol"), statusLabel(node));
            if (data.mode === "Changes" && data.dependencies && node.status.toLowerCase() !== "not run") {
                const edges = data.dependencies.map(edge => ({ from: edge.prerequisite, to: edge.dependent, label: "depends on" }));
                if (data.claims.some(claim => claim.comparison === "changed" && claim.id !== node.id && distances(claim.id, edges, false).has(node.id))) {
                    heading.append(element("span", "May need recheck", "gx-recheck-label"));
                }
            }
            li.append(heading);
            const before = graph.edges.filter(edge => edge.to === node.id).map(edge => graph.nodes.find(n => n.id === edge.from)?.title ?? edge.from);
            const after = graph.edges.filter(edge => edge.from === node.id).map(edge => graph.nodes.find(n => n.id === edge.to)?.title ?? edge.to);
            if (evidence) {
                const links = graph.edges.filter(edge => edge.from === node.id).map(edge => `${edge.label} ${graph.nodes.find(n => n.id === edge.to)?.title ?? edge.to}`);
                li.append(element("p", links.length ? links.join(" · ") : "No supporting records shown", "gx-relations"));
            }
            else if (data.dependencies !== null && data.dependencies.length > 0)
                li.append(element("p", `Prerequisites: ${before.join(", ") || "None"} · Dependents: ${after.join(", ") || "None"}`, "gx-relations"));
            list.append(li);
        }
        stage.replaceChildren(list);
        stageWidth = Math.max(1, viewport.clientWidth);
        stageHeight = Math.max(150, list.children.length * 100 + 48);
        stage.style.width = `${stageWidth}px`;
        stage.style.height = "auto";
        stage.style.left = "0";
        stage.style.top = "0";
        stage.style.transform = "none";
        frame.style.width = "100%";
        frame.style.height = "auto";
    }
    function render() {
        if (!input)
            return;
        const data = input;
        focusButton.hidden = data.claims.length === 1 || data.mode === "Evidence";
        focusButton.disabled = data.dependencies === null;
        focusButton.title = data.dependencies === null ? "Claim relationships are unavailable" : "";
        allButton.hidden = overview || data.mode === "Evidence";
        overlay.hidden = data.list;
        const evidence = data.mode === "Evidence";
        notice.hidden = data.list || evidence || (data.dependencies !== null && data.dependencies.length > 0);
        notice.textContent = notice.hidden ? "" : data.dependencies === null ? "Claim relationships are unavailable. Refresh the review to retry." : "No recorded claim dependencies.";
        notice.classList.toggle("gx-notice-unavailable", data.dependencies === null);
        const graph = evidence ? evidenceGraph(data) : data.list || overview ? overviewGraph(data) : claimsGraph(data, focus, leftDepth, rightDepth);
        const active = document.activeElement instanceof HTMLElement ? document.activeElement.getAttribute("data-gx-focus") : null;
        const expanding = stage.querySelector(".gx-expand:focus")?.dataset.side;
        viewport.classList.toggle("gx-list-view", data.list);
        if (data.list) {
            renderList(graph, evidence);
            if (active)
                for (const item of Array.from(stage.querySelectorAll("[data-gx-focus]")))
                    if (item.dataset.gxFocus === active) {
                        item.focus();
                        break;
                    }
            return;
        }
        const groups = new Map();
        for (const node of graph.nodes) {
            const level = graph.levels.get(node.id) ?? 0;
            const bucket = groups.get(level) ?? [];
            bucket.push(node);
            groups.set(level, bucket);
        }
        for (const nodes of groups.values())
            sortIds(nodes);
        const minLevel = Math.min(0, ...groups.keys()), maxLevel = Math.max(0, ...groups.keys());
        const independent = overview && !evidence && graph.edges.length === 0;
        const compact = independent && graph.nodes.length > 6;
        const linkedOverview = overview && !evidence && !independent;
        const independentWidth = compact ? 192 : 230, independentGap = compact ? 8 : 16, independentInset = compact ? 8 : 16;
        const columns = independent ? Math.max(1, Math.min(graph.nodes.length, Math.ceil(Math.sqrt(graph.nodes.length * 1.5)), Math.floor((viewport.clientWidth - independentInset * 2 + independentGap) / (independentWidth + independentGap)))) : 0;
        const rows = independent ? Math.ceil(graph.nodes.length / columns) : Math.max(1, ...[...groups.values()].map(nodes => nodes.length));
        // The recording has four sequential evidence cards. Keep them readable at laptop widths.
        const shortcuts = evidence ? [] : graph.edges.filter(e => graph.levels.get(e.to) - graph.levels.get(e.from) !== 1);
        const width = evidence ? 156 : independent ? independentWidth : linkedOverview ? 170 : cardWidth;
        const gap = evidence ? 64 : Math.max(linkedOverview ? 30 : columnGap, Math.min(80, 20 + shortcuts.length * 8));
        const inset = evidence ? 16 : linkedOverview ? 10 : margin;
        const compactEvidence = evidence && rows >= 4 && viewport.clientWidth >= 580;
        const denseEvidence = compactEvidence && rows >= 5 && [...groups.values()].every(nodes => nodes.length === 1 || nodes.every(node => node.kind === "source" || node.kind === "obligation"));
        const height = compactEvidence ? denseEvidence ? 52 : 76 : compact ? 90 : cardHeight;
        const verticalGap = compactEvidence ? 6 : linkedOverview ? 10 : rowGap;
        const vertical = evidence && viewport.clientWidth < 580;
        stageWidth = independent ? columns * (width + independentGap) - independentGap + independentInset * 2 : vertical ? rows * (width + gap) - gap + inset * 2 : (maxLevel - minLevel + 1) * (width + gap) - gap + inset * 2;
        stageHeight = independent ? rows * (height + independentGap) - independentGap + independentInset * 2 : vertical ? (maxLevel - minLevel + 1) * (height + 48) - 48 + inset * 2 : linkedOverview || compactEvidence ? rows * (height + verticalGap) - verticalGap + 20 : Math.max(245, rows * (height + rowGap) - rowGap + margin * 2 + 52);
        const locations = new Map();
        for (const [level, nodes] of groups)
            nodes.forEach((node, index) => {
                const nodeHeight = denseEvidence && nodes.length === 1 ? 88 : height;
                const space = nodes.length * (nodeHeight + verticalGap) - verticalGap;
                const x = independent ? independentInset + (index % columns) * (width + independentGap) : vertical ? inset + index * (width + gap) : inset + (level - minLevel) * (width + gap);
                const y = independent ? independentInset + Math.floor(index / columns) * (height + independentGap) : vertical ? inset + (level - minLevel) * (height + 48) : linkedOverview || compactEvidence ? 10 + (stageHeight - 20 - space) / 2 + index * (nodeHeight + verticalGap) : 44 + (stageHeight - 60 - space) / 2 + index * (height + verticalGap);
                locations.set(node.id, { x, y, height: nodeHeight });
            });
        // A direct link can coexist with a longer path between the same claims.
        // Route nonadjacent links below the cards, with space for each arrow.
        const lanes = new Map();
        for (const [index, edge] of shortcuts.entries()) {
            const fraction = shortcuts.length === 1 ? .5 : index / (shortcuts.length - 1);
            // Separate the vertical legs in each gutter and fan out shared endpoints.
            lanes.set(edge, { bottom: stageHeight + 6, leg: 12 + fraction * (gap / 2 - 14), port: 38 - 24 * fraction });
            stageHeight += 14;
        }
        stage.style.width = `${stageWidth}px`;
        stage.style.height = `${stageHeight}px`;
        const drawing = svg("svg");
        drawing.setAttribute("class", "gx-edges");
        drawing.setAttribute("width", String(stageWidth));
        drawing.setAttribute("height", String(stageHeight));
        drawing.setAttribute("aria-hidden", "true");
        const defs = svg("defs"), marker = svg("marker"), arrow = svg("path");
        marker.setAttribute("id", "gx-arrow");
        marker.setAttribute("markerWidth", "8");
        marker.setAttribute("markerHeight", "8");
        marker.setAttribute("refX", "7");
        marker.setAttribute("refY", "4");
        marker.setAttribute("orient", "auto");
        arrow.setAttribute("d", "M 0 0 L 8 4 L 0 8 z");
        arrow.setAttribute("fill", "#718097");
        marker.append(arrow);
        defs.append(marker);
        drawing.append(defs);
        for (const edge of graph.edges) {
            const a = locations.get(edge.from), b = locations.get(edge.to);
            if (!a || !b)
                continue;
            const x1 = vertical ? a.x + width / 2 : a.x + width, x2 = vertical ? b.x + width / 2 : b.x;
            const y1 = vertical ? a.y + a.height : a.y + a.height / 2, y2 = vertical ? b.y : b.y + b.height / 2;
            const lane = lanes.get(edge);
            const path = svg("path");
            const line = lane ? `M ${x1} ${y1 + lane.port} h ${lane.leg} V ${lane.bottom} H ${x2 - lane.leg} V ${y2 + lane.port} H ${x2}` :
                vertical ? `M ${x1} ${y1} C ${x1} ${(y1 + y2) / 2}, ${x2} ${(y1 + y2) / 2}, ${x2} ${y2}` :
                    x2 > x1 ? `M ${x1} ${y1} C ${(x1 + x2) / 2} ${y1}, ${(x1 + x2) / 2} ${y2}, ${x2} ${y2}` : `M ${x1} ${y1} L ${x1 + 14} ${y1} L ${x1 + 14} ${y2 - 12} L ${x2 - 14} ${y2 - 12} L ${x2 - 14} ${y2} L ${x2} ${y2}`;
            path.setAttribute("d", line);
            path.setAttribute("fill", "none");
            path.setAttribute("stroke", "#718097");
            path.setAttribute("stroke-width", "1.5");
            path.setAttribute("marker-end", "url(#gx-arrow)");
            drawing.append(path);
            if (evidence && (vertical ? y2 > y1 : x2 > x1)) {
                const label = svg("text");
                // Outgoing links share an origin. Label each vertical link at its destination.
                label.setAttribute("x", String(vertical ? x2 + 8 : (x1 + x2) / 2));
                label.setAttribute("y", String(vertical ? y2 - 10 : (y1 + y2) / 2 - 6));
                label.setAttribute("text-anchor", vertical ? "start" : "middle");
                label.setAttribute("class", "gx-edge-label");
                label.textContent = edge.label;
                drawing.append(label);
            }
        }
        const items = [drawing];
        if (!evidence && !overview) {
            const headings = [[minLevel, "Prerequisites"], [0, "Focus"], [maxLevel, "Dependents"]];
            for (const [level, label] of headings) {
                if ((label === "Prerequisites" && minLevel === 0) || (label === "Dependents" && maxLevel === 0))
                    continue;
                const heading = element("span", label, "gx-column");
                heading.style.left = `${inset + (level - minLevel) * (width + gap)}px`;
                heading.style.width = `${width}px`;
                items.push(heading);
            }
        }
        const fullEdges = (data.dependencies ?? []).map(e => ({ from: e.prerequisite, to: e.dependent, label: "depends on" }));
        const changed = data.mode === "Changes" ? data.claims.filter(c => c.comparison === "changed") : [];
        const rechecks = new Set(changed.flatMap(c => [...distances(c.id, fullEdges, false).keys()].filter(id => id !== c.id)));
        for (const node of graph.nodes) {
            const pos = locations.get(node.id);
            const mark = rechecks.has(node.id) && node.status.toLowerCase() !== "not run" ? "May need recheck" : "";
            const parts = node.subject.split(".");
            const shortSubject = node.kind === "claim" && parts.length > 2 ? parts.slice(-2).join(".") : node.subject;
            const choose = button("", () => node.kind === "claim" ? data.select(node.id) : data.inspect(node.id));
            // Identical basenames need the full path even when the card is compact.
            choose.title = node.sourcePath ? node.title + " · " + node.sourcePath : node.title;
            if (node.sourcePath)
                choose.setAttribute("aria-label", choose.title);
            else
                choose.removeAttribute("aria-label");
            choose.className = "gx-node";
            if (compact || linkedOverview || compactEvidence || node.comparison)
                choose.classList.add("gx-compact");
            const state = node.comparison ?? node.status.toLowerCase();
            if (data.mode === "Changes" && ["changed", "repaired", "incomplete", "incomparable"].includes(state))
                choose.classList.add(`gx-${state}`);
            if (mark)
                choose.classList.add("gx-recheck");
            choose.dataset.gxFocus = node.id;
            choose.style.left = `${pos.x}px`;
            choose.style.top = `${pos.y}px`;
            choose.style.width = `${width}px`;
            choose.style.height = `${pos.height}px`;
            if (node.id === data.selected) {
                choose.classList.add("gx-selected");
                choose.setAttribute("aria-current", "true");
            }
            const symbol = element("span", shortSubject, "gx-symbol");
            symbol.title = node.sourcePath ?? node.subject;
            const title = element("strong", node.title, "gx-title");
            const status = statusLabel(node);
            choose.append(title, document.createTextNode(" "), symbol, document.createTextNode(" "), status);
            if (mark)
                choose.append(document.createTextNode(" "), element("span", mark, "gx-recheck-label"));
            items.push(choose);
        }
        function expansion(side, count) {
            if (!count)
                return;
            const label = side === "left" ? "prerequisites" : "dependents";
            const expand = button(`+ ${count}`, () => {
                if (side === "left")
                    leftDepth++;
                else
                    rightDepth++;
                render();
                fit(true);
                const next = stage.querySelector(".gx-" + side) ??
                    Array.from(stage.querySelectorAll(".gx-node")).find(card => !graph.levels.has(card.dataset.gxFocus));
                next?.focus();
            }, `Show more ${label} (${count} hidden)`);
            expand.className = "gx-expand gx-" + side;
            expand.dataset.side = side;
            items.push(expand);
        }
        expansion("left", graph.leftHidden);
        expansion("right", graph.rightHidden);
        stage.replaceChildren(...items);
        setZoom(zoom);
        if (expanding)
            stage.querySelector(".gx-" + expanding)?.focus();
        if (active)
            for (const item of Array.from(stage.querySelectorAll("[data-gx-focus]")))
                if (item.dataset.gxFocus === active) {
                    item.focus();
                    break;
                }
    }
    return {
        update(next, reveal = false) {
            const previous = input;
            const initial = !previous;
            const changedView = !!previous && (previous.mode !== next.mode || previous.list !== next.list);
            if (changedView)
                evidenceFitted = false;
            input = next;
            if (!focus || !next.claims.some(c => c.id === focus))
                focus = next.focus;
            // Searching or selecting in List can leave the current neighborhood.
            // Return to the overview so the selected claim remains visible.
            const selectedChanged = !!previous && previous.selected !== next.selected;
            const outside = !overview &&
                !claimsGraph(next, focus, leftDepth, rightDepth).levels.has(next.selected);
            if (next.dependencies === null) {
                overview = true;
                focusHistory.length = 0;
            }
            else if (selectedChanged && outside) {
                focusHistory.push({ focus, selected: previous.selected, overview, leftDepth, rightDepth });
                overview = true;
            }
            const firstEvidence = next.mode === "Evidence" && next.records !== null && !evidenceFitted;
            if (firstEvidence)
                evidenceFitted = true;
            render();
            if (next.list && (changedView || reveal))
                stage.querySelector('[aria-current="true"]')?.scrollIntoView({ block: "nearest" });
            else if (!next.list && (initial || changedView || firstEvidence))
                requestAnimationFrame(() => { if (!destroyed && !input?.list) {
                    fit(true);
                    revealSelected();
                } });
            else if (!next.list && reveal)
                requestAnimationFrame(() => { if (!destroyed)
                    revealSelected(); });
        },
        destroy() { destroyed = true; observer.disconnect(); host.replaceChildren(); host.classList.remove("gx-host"); },
        back() {
            const previous = focusHistory.pop();
            if (!previous)
                return false;
            focus = previous.focus;
            overview = previous.overview;
            leftDepth = previous.leftDepth;
            rightDepth = previous.rightDepth;
            if (input?.selected !== previous.selected)
                input?.select(previous.selected, true);
            render();
            if (!input?.list && input?.mode !== "Evidence")
                fit(true);
            for (const item of Array.from(stage.querySelectorAll("[data-gx-focus]")))
                if (item.dataset.gxFocus === previous.selected) {
                    item.focus();
                    break;
                }
            return true;
        },
    };
}
