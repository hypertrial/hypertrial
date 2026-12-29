const ns = "http://www.w3.org/2000/svg";
const cardWidth = 186, cardHeight = 112, columnGap = 66, rowGap = 20, margin = 32;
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
function sortIds(items) { return items.sort((a, b) => a.id.localeCompare(b.id)); }
function statusClass(status) {
    const value = status.toLowerCase();
    return ["passed", "repaired"].includes(value) ? "gx-pass" :
        ["failed", "changed"].includes(value) ? "gx-fail" :
            ["incomplete", "incomparable"].includes(value) ? "gx-held" : "";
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
        const title = kind === "result" ? "Check result" : kind === "check" ? "Behavior check" : kind === "obligation" ? "Obligation" : kind === "source" ? "Source" : "Assumption";
        const status = kind === "result" && input.selectedOutcome === "incomplete" ? "Incomplete" :
            kind === "result" && typeof record.outcome === "string" ? record.outcome : "";
        const steps = Array.isArray(record.body?.steps) ? record.body.steps.length : undefined;
        const subject = kind === "source" && typeof record.path === "string" ? record.path :
            kind === "obligation" && typeof record.statement?.guarantee === "string" ? record.statement.guarantee :
                kind === "check" && steps !== undefined ? `${steps} trace steps` :
                    kind === "result" && record.method === "trace" ? "Executed trace" : id;
        nodes.push({ id, title, subject, status, approval: "", kind });
    }
    return { nodes, levels, edges: links.filter(e => levels.has(e.from) && levels.has(e.to)), leftHidden: 0, rightHidden: 0 };
}
export function createGraph(host) {
    let input;
    let focus = "", leftDepth = 1, rightDepth = 1, zoom = 1;
    let stageWidth = 0, stageHeight = 0;
    let evidenceFitted = false, destroyed = false;
    let observedWidth = 0, observedHeight = 0;
    const focusHistory = [];
    host.classList.add("gx-host");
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
        if (!input || !input.claims.some(c => c.id === input.selected) || focus === input.selected)
            return;
        focusHistory.push(focus);
        focus = input.selected;
        leftDepth = rightDepth = 1;
        render();
        fit(true);
    }, "Focus on selected claim");
    const minus = button("−", () => setZoom(zoom / 1.2), "Zoom out");
    const plus = button("+", () => setZoom(zoom * 1.2), "Zoom in");
    const fitButton = button("Fit", () => fit(), "Fit graph");
    overlay.append(focusButton, minus, plus, fitButton);
    host.replaceChildren(viewport, overlay);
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
        setZoom(readable ? Math.max(.85, fitScale) : fitScale);
        const selected = stage.querySelector(".gx-selected");
        viewport.scrollLeft = selected ? Math.max(0, (selected.offsetLeft + selected.offsetWidth / 2) * zoom - viewport.clientWidth / 2) : 0;
        viewport.scrollTop = selected ? Math.max(0, (selected.offsetTop + selected.offsetHeight / 2) * zoom - viewport.clientHeight / 2) : 0;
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
            const choose = button(node.title, () => node.kind === "claim" ? data.select(node.id) : data.inspect(node.id), `${node.kind === "claim" ? "Claim" : node.kind}: ${node.title}`);
            choose.dataset.gxFocus = node.id;
            if (node.id === data.selected)
                choose.setAttribute("aria-current", "true");
            const heading = element("div", "", "gx-list-heading");
            heading.append(choose, element("span", node.subject, "gx-symbol"), element("span", [node.status, node.approval].filter(Boolean).join(" · "), `gx-status ${statusClass(node.status)}`));
            if (data.mode === "Changes" && data.dependencies && node.status.toLowerCase() !== "not run") {
                const edges = data.dependencies.map(edge => ({ from: edge.prerequisite, to: edge.dependent, label: "depends on" }));
                if (data.claims.some(claim => claim.status.toLowerCase() === "changed" && claim.id !== node.id && distances(claim.id, edges, false).has(node.id))) {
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
        focusButton.hidden = data.claims.length === 1;
        overlay.hidden = data.list;
        const evidence = data.mode === "Evidence";
        const graph = evidence ? evidenceGraph(data) : claimsGraph(data, focus, leftDepth, rightDepth);
        const active = document.activeElement instanceof HTMLElement ? document.activeElement.getAttribute("data-gx-focus") : null;
        viewport.classList.toggle("gx-list-view", data.list);
        if (data.list) {
            const allClaims = new Set(data.claims.map(claim => claim.id));
            const allEdges = (data.dependencies ?? []).filter(edge => allClaims.has(edge.prerequisite) && allClaims.has(edge.dependent) && edge.prerequisite !== edge.dependent)
                .map(edge => ({ from: edge.prerequisite, to: edge.dependent, label: "depends on" }));
            const listed = evidence ? graph : { nodes: sortIds([...data.claims]).map(claim => ({ ...claim, kind: "claim" })), edges: allEdges, levels: new Map(), leftHidden: 0, rightHidden: 0 };
            renderList(listed, evidence);
            if (active)
                for (const item of Array.from(stage.querySelectorAll("[data-gx-focus]")))
                    if (item.dataset.gxFocus === active) {
                        item.focus();
                        break;
                    }
            return;
        }
        if (!evidence && data.dependencies === null) {
            stage.replaceChildren(element("p", "Claim relationships are unavailable. Refresh the review to retry.", "gx-unavailable"));
            stageWidth = 550;
            stageHeight = 180;
            stage.style.width = `${stageWidth}px`;
            stage.style.height = `${stageHeight}px`;
            setZoom(1);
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
        const rows = Math.max(1, ...[...groups.values()].map(nodes => nodes.length));
        // The recording has four sequential evidence cards. Keep them readable at laptop widths.
        const width = evidence ? 156 : cardWidth, gap = evidence ? 64 : columnGap, inset = evidence ? 16 : margin;
        const vertical = evidence && viewport.clientWidth < 580;
        stageWidth = vertical ? rows * (width + gap) - gap + inset * 2 : (maxLevel - minLevel + 1) * (width + gap) - gap + inset * 2;
        stageHeight = vertical ? (maxLevel - minLevel + 1) * (cardHeight + 48) - 48 + inset * 2 : Math.max(245, rows * (cardHeight + rowGap) - rowGap + margin * 2 + 52);
        stage.style.width = `${stageWidth}px`;
        stage.style.height = `${stageHeight}px`;
        const locations = new Map();
        for (const [level, nodes] of groups)
            nodes.forEach((node, index) => {
                const space = nodes.length * (cardHeight + rowGap) - rowGap;
                const x = vertical ? inset + index * (width + gap) : inset + (level - minLevel) * (width + gap);
                const y = vertical ? inset + (level - minLevel) * (cardHeight + 48) : 44 + (stageHeight - 60 - space) / 2 + index * (cardHeight + rowGap);
                locations.set(node.id, { x, y });
            });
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
            const y1 = vertical ? a.y + cardHeight : a.y + cardHeight / 2, y2 = vertical ? b.y : b.y + cardHeight / 2;
            // Same-layer and back edges use an orthogonal connector rather than implying an extra node.
            const path = svg("path");
            const line = vertical ? `M ${x1} ${y1} C ${x1} ${(y1 + y2) / 2}, ${x2} ${(y1 + y2) / 2}, ${x2} ${y2}` :
                x2 > x1 ? `M ${x1} ${y1} C ${(x1 + x2) / 2} ${y1}, ${(x1 + x2) / 2} ${y2}, ${x2} ${y2}` : `M ${x1} ${y1} L ${x1 + 14} ${y1} L ${x1 + 14} ${y2 - 12} L ${x2 - 14} ${y2 - 12} L ${x2 - 14} ${y2} L ${x2} ${y2}`;
            path.setAttribute("d", line);
            path.setAttribute("fill", "none");
            path.setAttribute("stroke", "#718097");
            path.setAttribute("stroke-width", "1.5");
            path.setAttribute("marker-end", "url(#gx-arrow)");
            drawing.append(path);
            if (evidence && (vertical ? y2 > y1 : x2 > x1)) {
                const label = svg("text");
                label.setAttribute("x", String(vertical ? x1 + 8 : (x1 + x2) / 2));
                label.setAttribute("y", String((y1 + y2) / 2 - 6));
                label.setAttribute("text-anchor", vertical ? "start" : "middle");
                label.setAttribute("class", "gx-edge-label");
                label.textContent = edge.label;
                drawing.append(label);
            }
        }
        const items = [drawing];
        if (!evidence) {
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
        const changed = data.mode === "Changes" ? data.claims.filter(c => c.status.toLowerCase() === "changed") : [];
        const rechecks = new Set(changed.flatMap(c => [...distances(c.id, fullEdges, false).keys()].filter(id => id !== c.id)));
        for (const node of graph.nodes) {
            const pos = locations.get(node.id);
            const mark = rechecks.has(node.id) && node.status.toLowerCase() !== "not run" ? "May need recheck" : "";
            const statusText = [node.status, node.approval].filter(Boolean).join(" · ");
            const parts = node.subject.split(".");
            const shortSubject = parts.length > 2 ? parts.slice(-2).join(".") : node.subject;
            const choose = button("", () => node.kind === "claim" ? data.select(node.id) : data.inspect(node.id));
            // Let the name come from the visible text so screen readers hear the
            // same symbol, title and status that appear on the card.
            choose.removeAttribute("aria-label");
            choose.className = "gx-node";
            const state = node.status.toLowerCase();
            if (data.mode === "Changes" && ["changed", "repaired", "incomplete", "incomparable"].includes(state))
                choose.classList.add(`gx-${state}`);
            if (mark)
                choose.classList.add("gx-recheck");
            choose.dataset.gxFocus = node.id;
            choose.style.left = `${pos.x}px`;
            choose.style.top = `${pos.y}px`;
            choose.style.width = `${width}px`;
            if (node.id === data.selected) {
                choose.classList.add("gx-selected");
                choose.setAttribute("aria-current", "true");
            }
            const symbol = element("span", shortSubject, "gx-symbol");
            symbol.title = node.subject;
            const title = element("strong", node.title, "gx-title");
            const status = element("span", statusText, `gx-status ${statusClass(node.status)}`);
            choose.append(title, document.createTextNode(" "), symbol, document.createTextNode(" "), status);
            if (mark)
                choose.append(document.createTextNode(" "), element("span", mark, "gx-recheck-label"));
            items.push(choose);
        }
        if (!evidence && graph.leftHidden) {
            const expand = button(`+ ${graph.leftHidden}`, () => { leftDepth++; render(); fit(true); }, `Show more prerequisites (${graph.leftHidden} hidden)`);
            expand.className = "gx-expand gx-left";
            items.push(expand);
        }
        if (!evidence && graph.rightHidden) {
            const expand = button(`+ ${graph.rightHidden}`, () => { rightDepth++; render(); fit(true); }, `Show more dependents (${graph.rightHidden} hidden)`);
            expand.className = "gx-expand gx-right";
            items.push(expand);
        }
        stage.replaceChildren(...items);
        setZoom(zoom);
        if (active)
            for (const item of Array.from(stage.querySelectorAll("[data-gx-focus]")))
                if (item.dataset.gxFocus === active) {
                    item.focus();
                    break;
                }
    }
    return {
        update(next) {
            const previous = input;
            const initial = !previous;
            const changedView = !!previous && (previous.mode !== next.mode || previous.list !== next.list);
            if (changedView)
                evidenceFitted = false;
            input = next;
            if (!focus || !next.claims.some(c => c.id === focus))
                focus = next.focus;
            // Search can select a claim outside the expanded neighborhood. Reveal it by
            // focusing that claim, while ordinary selections keep their current layout.
            const revealed = !next.list && next.mode !== "Evidence" &&
                !claimsGraph(next, focus, leftDepth, rightDepth).levels.has(next.selected) && next.claims.some(c => c.id === next.selected);
            if (revealed) {
                focusHistory.push(focus);
                focus = next.selected;
                leftDepth = rightDepth = 1;
            }
            const firstEvidence = next.mode === "Evidence" && next.records !== null && !evidenceFitted;
            if (firstEvidence)
                evidenceFitted = true;
            render();
            if (!next.list && (initial || changedView || firstEvidence || revealed))
                requestAnimationFrame(() => { if (!destroyed)
                    fit(true); });
        },
        destroy() { destroyed = true; observer.disconnect(); host.replaceChildren(); host.classList.remove("gx-host"); },
        back() {
            const previous = focusHistory.pop();
            if (!previous)
                return false;
            focus = previous;
            leftDepth = rightDepth = 1;
            input?.select(previous);
            render();
            fit(true);
            return true;
        },
    };
}
