// The parser supplies a flat list in source order. Every parent precedes its
// children. Resolve orientation against the parent and origo against the widget.
(function () {
    'use strict';

    function anchor(value) {
        const key = (value || '').toLowerCase().replace(/[_ -]/g, '');
        const center = key.includes('center') || key.includes('centre');
        return {
            x: key.includes('right') ? 1 : key.includes('left') ? 0 : center ? 0.5 : 0,
            y: /lower|bottom|down/.test(key) ? 1 : /upper|top|up/.test(key) ? 0 : center ? 0.5 : 0,
        };
    }

    function number(value, fallback) {
        const n = Number(value);
        return Number.isFinite(n) && Math.abs(n) <= 100000 ? n : fallback;
    }

    function size(value, fallback, max, parent) {
        if (value === 'max_resolution') return max;
        if (typeof value === 'string' && value.endsWith('%')) {
            return Math.max(0, number(value.slice(0, -1), 0) * parent / 100);
        }
        return Math.max(0, number(value, fallback));
    }

    function layout(nodes, sprites, width, height) {
        const screen = { x: 0, y: 0, w: width, h: height, scale: 1, level: -1 };
        const boxes = [];
        const ids = new Map();
        for (const [i, node] of nodes.entries()) {
            const parent = boxes[node.parent] || screen;
            const name = node.sprite || node.background;
            const texture = name && Object.hasOwn(sprites, name) ? sprites[name] : undefined;
            const frames = texture && texture.frames > 1 && texture.frames <= texture.width ? texture.frames : 1;
            const frame = Math.max(0, Math.min(frames - 1, Math.trunc(number(node.frame, 1)) - 1));
            const scale = parent.scale * Math.max(0.01, Math.min(number(node.scale, 1), 20));
            const fullscreen = /^(yes|1)$/i.test(node.fullscreen);
            const container = /window|dialog|layout/.test(node.kind);
            const button = node.kind.includes('button');
            const text = node.kind.includes('text') || !!node.text;
            // An unsized nested window is an origin, with no implicit half-parent
            // offset for CENTER-aligned children.
            const naturalW = texture ? texture.size?.width ?? Math.floor(texture.width / frames) : container ? 0 : button || text ? 160 : 32;
            const naturalH = texture ? texture.size?.height ?? texture.height : container ? 0 : text && !button ? 22 : 32;
            const w = fullscreen ? width : size(node.size?.x ?? node.size?.width ?? node.maxwidth, naturalW, width, parent.w / parent.scale) * scale;
            const h = fullscreen ? height : size(node.size?.y ?? node.size?.height ?? node.maxheight, naturalH, height, parent.h / parent.scale) * scale;
            const align = anchor(node.orientation);
            const origin = anchor(node.origo);
            const x = parent.x + align.x * parent.w + number(node.position?.x, 0) * parent.scale - origin.x * w;
            const y = parent.y + align.y * parent.h + number(node.position?.y, 0) * parent.scale - origin.y * h;
            const base = (parent.id || '') + '/' + JSON.stringify([node.kind, node.name]);
            const suffix = ids.get(base) || 0;
            ids.set(base, suffix + 1);
            boxes.push({
                x, y, w, h, scale, texture, frames, frame, container, button,
                root: parent.root ?? i, level: parent.level + 1, id: base + ':' + suffix,
            });
        }
        return boxes;
    }

    if (typeof module !== 'undefined') {
        module.exports = { layout, anchor };
        return;
    }

    const api = window.previewApi;
    const gui = window.GuiState;
    const get = id => document.getElementById(id);
    const viewport = get('viewport');
    const screen = get('screen');
    const outline = get('outline');
    const filter = get('filter');
    const tags = get('tags');
    const roots = get('roots');
    const resolution = get('resolution');
    const simulation = get('simulation');
    const progress = get('progress');
    const missingLabel = get('missing').textContent;
    const dynamicLabel = get('dynamic').textContent;
    const alternateLabel = get('alternate').textContent;
    const unresolvedLabel = get('unresolved').textContent;
    const state = api.getState()?.gui || {};
    let data, view, views, model, width, height, extent;
    let nodes = [], boxes = [];
    let selected = -1;
    let mode = 'auto';
    let overrides = new Map();
    let choices = {};
    let bounds = state.bounds ?? false;
    let sidebar = state.sidebar ?? (window.innerWidth >= 1100);
    let fitting = state.fitting ?? true;
    let zoom = state.zoom ?? 1;
    let x = state.x ?? 0;
    let y = state.y ?? 0;
    resolution.value = state.resolution || resolution.value;

    function save() {
        if (!view) return;
        api.setState({ ...api.getState(), gui: {
            uri: data.uri, selected: boxes[selected].id, view: view.id, mode,
            overrides: [...overrides], choices, progress: progress.value,
            sidebar, bounds, resolution: resolution.value, fitting, zoom, x, y,
        } });
    }

    function transform() {
        if (fitting && extent) {
            const { left, right, top, bottom } = extent;
            zoom = Math.max(0.025, Math.min((viewport.clientWidth - 40) / Math.max(1, right - left),
                (viewport.clientHeight - 40) / Math.max(1, bottom - top), 1));
            x = (viewport.clientWidth - (left + right) * zoom) / 2;
            y = (viewport.clientHeight - (top + bottom) * zoom) / 2;
        }
        screen.style.transform = 'translate(' + x + 'px,' + y + 'px) scale(' + zoom + ')';
        screen.style.setProperty('--line', (1 / zoom) + 'px');
        get('zoom').textContent = Math.round(zoom * 100) + '%';
        save();
    }

    function zoomAt(next, cx = viewport.clientWidth / 2, cy = viewport.clientHeight / 2) {
        fitting = false;
        next = Math.min(5, Math.max(0.025, next));
        x = cx - (cx - x) * next / zoom;
        y = cy - (cy - y) * next / zoom;
        zoom = next;
        transform();
    }

    function updateTools() {
        document.querySelector('aside').hidden = !sidebar;
        get('toggle').setAttribute('aria-pressed', String(sidebar));
        get('bounds').setAttribute('aria-pressed', String(bounds));
        screen.classList.toggle('bounds', bounds);
        if (view) transform();
    }

    function label(i) {
        return nodes[i].name || nodes[i].kind;
    }

    function describe(i) {
        const box = boxes[i];
        const path = [];
        for (let p = i; nodes[p]; p = nodes[p].parent) path.unshift(label(p));
        const rect = '   (' + Math.round(box.x) + ', ' + Math.round(box.y) + ')' +
            (box.w || box.h ? '   ' + Math.round(box.w) + ' × ' + Math.round(box.h) : '');
        get('info').textContent = path.join(' › ') + rect;
        get('info').title = get('info').textContent;
    }

    function showSelection(scroll) {
        for (const el of document.querySelectorAll('.selected')) el.classList.remove('selected');
        const row = get('row-' + selected);
        row?.classList.add('selected');
        const widget = get('widget-' + selected);
        if (scroll || bounds) widget?.classList.add('selected');
        if (scroll) {
            row?.scrollIntoView({ block: 'nearest' });
            const box = boxes[selected];
            if (widget && (x + box.x * zoom >= viewport.clientWidth || y + box.y * zoom >= viewport.clientHeight
                || x + (box.x + box.w) * zoom <= 0 || y + (box.y + box.h) * zoom <= 0)) {
                fitting = false;
                x = (viewport.clientWidth - (2 * box.x + box.w) * zoom) / 2;
                y = (viewport.clientHeight - (2 * box.y + box.h) * zoom) / 2;
                transform();
            }
        }
        describe(selected);
        save();
    }

    function select(i, navigate) {
        if (!view || !boxes[i]) return;
        // A generic ancestor may already be showing the full window. In
        // follow mode, entering a tagged child should isolate that panel.
        if (mode === 'auto') {
            const match = views.specific.find(v => v.members.has(i)) || views.whole.find(v => v.members.has(i));
            if (!match) return;
            if (match !== view) switchView(match, 'auto');
        } else if (!view.members.has(i)) return;
        selected = i;
        showSelection(true);
        if (navigate) api.postMessage({ type: 'guiJump', revision: data.revision, version: data.version, index: i });
    }

    function filterRows() {
        const query = filter.value.trim().toLowerCase();
        for (const row of outline.children) row.hidden = !row.title.toLowerCase().includes(query);
    }

    function addRow(node, box, i, checked) {
        const row = document.createElement('div');
        row.className = 'row';
        row.id = 'row-' + i;
        row.title = [node.name, node.kind, node.sprite, node.text, node.textKey].filter(Boolean).join(' · ');
        row.style.paddingLeft = (5 + Math.max(0, Math.min(10, box.level - boxes[view.index].level)) * 12) + 'px';
        const check = document.createElement('input');
        check.type = 'checkbox';
        check.checked = checked;
        check.setAttribute('aria-label', outline.dataset.visible + ' ' + label(i));
        check.addEventListener('change', () => {
            overrides.set(box.id, check.checked);
            if (check.checked) {
                for (let p = node.parent; view.members.has(p); p = nodes[p].parent) overrides.set(boxes[p].id, true);
            }
            paint(true);
        });
        const name = document.createElement('button');
        name.textContent = label(i);
        name.addEventListener('click', () => select(i, true));
        row.append(check, name);
        outline.append(row);
    }

    function image(element, url) {
        const img = document.createElement('img');
        img.alt = '';
        img.draggable = false;
        img.src = url;
        element.append(img);
        return img;
    }

    function addWidget(node, box, i, frame) {
        const element = document.createElement('button');
        element.className = 'widget';
        if (node.kind.includes('text') && !box.button) element.classList.add('textbox');
        element.id = 'widget-' + i;
        element.dataset.frame = String(frame);
        element.tabIndex = -1;
        element.title = [node.name, node.kind, node.sprite, node.textKey || node.text].filter(Boolean).join(' · ');
        element.setAttribute('aria-label', element.title);
        const font = Number((node.buttonfont || node.font || '').match(/(?:^|_)(\d{1,2})(?:_|$)/)?.[1]);
        const size = Math.min(48, font || 16) * box.scale;
        Object.assign(element.style, {
            left: box.x + 'px', top: box.y + 'px', width: box.w + 'px', height: box.h + 'px',
            fontSize: size + 'px',
            textAlign: box.button || /center|centre/i.test(node.format) ? 'center' : /right/i.test(node.format) ? 'right' : 'left',
        });
        if (box.texture) {
            const { track, vertical, url } = box.texture;
            if (track) image(element, track.url);
            const img = image(element, url);
            img.style.width = box.frames * 100 + '%';
            img.style.left = -frame * 100 + '%';
            if (model.fills.has(i)) {
                const [rank, total] = model.fills.get(i);
                const empty = 100 - Math.max(0, Math.min(100, progress.value * total - 100 * rank));
                img.style.clipPath = vertical ? 'inset(' + empty + '% 0 0)' : 'inset(0 ' + empty + '% 0 0)';
            }
        } else if (box.button || node.sprite || (!box.container && !node.text && bounds)) {
            element.classList.add('placeholder');
        }
        if (node.text) {
            const label = document.createElement('span');
            const parsed = window.LocFormat.parseLocFormat(box.button ? node.text.trim() : node.text);
            for (const segment of parsed.segments) {
                const run = document.createElement('span');
                if (segment.color) run.style.color = segment.color;
                if (segment.color === '#000000') run.style.textShadow = 'none';
                run.textContent = segment.text;
                label.append(run);
            }
            if (box.button && !label.textContent.includes('\n')) {
                label.className = 'single';
                const units = Array.from(label.textContent).reduce((sum, c) => sum + (c.charCodeAt(0) < 128 ? 0.57 : 1), 0);
                element.style.fontSize = Math.max(9 * box.scale, Math.min(size, (box.w - 8) / Math.max(1, units), box.h * 0.8)) + 'px';
            }
            element.append(label);
        }
        if (/^(?:yes|1)$/i.test(node.alwaystransparent)) element.classList.add('pass-through');
        element.addEventListener('mouseenter', () => describe(i));
        element.addEventListener('mouseleave', () => { if (view) describe(selected); });
        element.addEventListener('click', () => select(i, true));
        screen.append(element);
    }

    function paint(reuse = false) {
        const state = gui.simulate(view.tag, model, choices, Number(progress.value));
        const { visible, frames } = gui.visibility(view, nodes, boxes, state, overrides);
        const scrollTop = outline.scrollTop;
        // Scrubbing a slider needn't recreate hundreds of controls or
        // reassign large image URLs. Reuse only within the same layout.
        const widgets = reuse ? new Map([...screen.children].map(el => [el.id, el])) : undefined;
        screen.replaceChildren();
        if (!reuse) outline.replaceChildren();
        const missing = new Set(), unresolved = new Set(), dynamic = new Set(), alternate = new Set();
        extent = undefined;
        for (const i of view.members) {
            const box = boxes[i], node = nodes[i];
            if (reuse) get('row-' + i).firstElementChild.checked = visible.has(i);
            else addRow(node, box, i, visible.has(i));
            if (!visible.has(i)) continue;
            const sprite = node.sprite || (/^GFX_/i.test(node.background) && node.background);
            if (data.showTextures && sprite && !box.texture) missing.add(sprite);
            if (box.texture?.alternate) alternate.add(sprite + ' → ' + box.texture.alternate);
            if (node.unresolved) unresolved.add(node.text);
            const text = node.text?.replace(/\[[\w.]*Get[\w.]*\]/g, expression => {
                dynamic.add(expression);
                return '…';
            });
            // A dynamic-only field (e.g. a value over an icon) should not
            // cover the art with a made-up value or the raw script.
            const displayText = text !== node.text && !text.replace(/§.|…/g, '').trim() && !bounds ? '' : text;
            const drawn = !!(sprite || box.texture || displayText || box.button);
            if (!drawn && !bounds) continue;
            const frame = frames.get(i) ?? box.frame;
            const cached = widgets?.get('widget-' + i);
            if (cached?.dataset.frame === String(frame) && !model.fills.has(i)) screen.append(cached);
            else addWidget({ ...node, text: displayText }, box, i, frame);
            // Fit painted content, ignoring placeholder controls parked well
            // outside the simulated screen. They are still in the outline.
            if ((!drawn && view.tag) || Math.abs(box.x) > width * 2 || Math.abs(box.y) > height * 2) continue;
            extent ??= { left: Infinity, top: Infinity, right: -Infinity, bottom: -Infinity };
            extent.left = Math.min(extent.left, box.x);
            extent.top = Math.min(extent.top, box.y);
            extent.right = Math.max(extent.right, box.x + box.w);
            extent.bottom = Math.max(extent.bottom, box.y + box.h);
        }
        filterRows();
        get('empty-state').hidden = !!visible.size;
        outline.scrollTop = scrollTop;
        get('percent').value = progress.value + '%';
        get('reset').hidden = !model.progress && !model.options.length && !model.toggles.length && !overrides.size;
        simulation.hidden = get('reset').hidden;
        for (const [id, label, keys] of [['missing', missingLabel, missing], ['unresolved', unresolvedLabel, unresolved],
            ['dynamic', dynamicLabel, dynamic], ['alternate', alternateLabel, alternate]]) {
            get(id).textContent = keys.size ? label + ' (' + keys.size + ')' : '';
            get(id).title = [...keys].join('\n');
        }
        showSelection(false);
        updateTools();
    }

    function buildChoices() {
        get('choices').replaceChildren();
        const conditions = get('conditions');
        conditions.replaceChildren();
        get('progress-label').hidden = !model.progress;
        for (const [index, option] of [...model.options, ...model.toggles].entries()) {
            const { id, key, values, checked, titles } = option;
            const label = document.createElement('label');
            label.title = key;
            const name = key.replace(/_(?:var|flag)$/i, '').split('_');
            const short = name.slice(-2).join(' ');
            if (values) {
                const select = document.createElement('select');
                const page = /_(card|index)_page(?:_|$)/i.exec(key)?.[1].toLowerCase();
                const title = titles ? [simulation.dataset.layer, option.slot].filter(Boolean).join(' ') : page ? simulation.dataset[page] :
                    /_page(?:_|$)/i.test(key) ? simulation.dataset.pageLabel : short;
                label.append(title, select);
                select.setAttribute('aria-label', key);
                values.forEach((value, i) => select.add(new Option(titles?.[i] || String(value), String(i))));
                select.selectedIndex = choices[id] < values.length ? choices[id] : 0;
                select.onchange = () => { choices[id] = select.selectedIndex; paint(true); };
            } else {
                const input = document.createElement('input');
                input.type = 'checkbox';
                input.checked = choices[id] ?? checked;
                label.append(input, id === 'war' ? simulation.dataset.war : key);
                input.onchange = () => { choices[id] = input.checked; paint(true); };
            }
            if (index < 3 && index < model.options.length) get('choices').append(label);
            else conditions.append(label);
        }
        get('more').hidden = get('parameters').hidden = !conditions.childElementCount;
    }

    function remote(tag) {
        return data.sources.map((source, index) => ({ ...source, index }))
            .filter(source => source.tags.includes(tag))
            .sort((a, b) => (b.weights?.[tag] ?? 0) - (a.weights?.[tag] ?? 0));
    }

    function requestSource(index, tag) {
        // Keep the old choice if the file no longer exists.
        tags.value = mode;
        roots.value = view?.id ?? '';
        api.postMessage({ type: 'guiSource', revision: data.revision, index, tag });
    }

    function switchView(next, nextMode, restore) {
        mode = nextMode;
        view = next;
        const auto = tags.querySelector('option[value="auto"]');
        if (auto) auto.textContent = tags.dataset.auto + (view?.tag ? ' · ' + view.tag : '');
        tags.value = mode;
        roots.replaceChildren();
        if (!view) return;
        const list = view.tag ? views.specific.filter(v => v.tag === view.tag) : views.whole;
        for (const local of list) roots.add(new Option(label(local.index), local.id));
        if (view.tag) {
            for (const source of remote(view.tag)) {
                roots.add(new Option('↗ ' + source.file.replace(/^interface\//i, ''), 'source/' + source.index));
            }
        }
        roots.value = view.id;
        roots.title = label(view.index);
        const oldIndex = restore ? boxes.findIndex(box => box.id === restore.selected) : -1;
        selected = view.members.has(oldIndex) ? oldIndex : view.index;
        if (!restore) {
            fitting = true;
            filter.value = '';
            outline.scrollTop = 0;
        }
        choices = restore?.choices ?? {};
        overrides = new Map(restore?.overrides);
        progress.value = restore?.progress ?? '50';
        model = gui.controls(view, nodes, boxes);
        screen.classList.toggle('isolated', !!view.tag);
        screen.hidden = false;
        buildChoices();
        paint();
    }

    function measure() {
        [width, height] = resolution.value.split(' × ').map(Number);
        nodes = data.nodes;
        boxes = layout(nodes, data.sprites, width, height);
        views = gui.views(nodes, boxes);
        screen.style.width = width + 'px';
        screen.style.height = height + 'px';
    }

    function clear(message) {
        data = view = extent = undefined;
        nodes = boxes = [];
        screen.hidden = simulation.hidden = get('parameters').hidden = get('empty-state').hidden = true;
        screen.replaceChildren();
        outline.replaceChildren();
        tags.replaceChildren();
        roots.replaceChildren();
        for (const id of ['file', 'info', 'missing', 'unresolved', 'dynamic', 'alternate']) get(id).textContent = '';
        get('notice').hidden = false;
        get('notice').textContent = message;
    }

    function display(message) {
        const previous = api.getState()?.gui;
        const same = previous?.uri === message.uri && !message.tag;
        if (message.empty) clear(message.empty);
        data = message;
        measure();
        tags.replaceChildren();
        tags.add(new Option(tags.dataset.auto, 'auto'));
        if (nodes.length) tags.add(new Option(tags.dataset.all, 'all'));
        const catalog = new Set([...views.specific.map(v => v.tag), ...data.sources.flatMap(s => s.tags)]);
        for (const tag of [...catalog].sort()) {
            const title = data.countries[tag];
            tags.add(new Option(title ? tag + ' · ' + title : tag, tag));
        }
        get('tag-picker').hidden = !catalog.size;
        get('file').textContent = message.file;
        get('file').title = message.uri;
        get('notice').hidden = !!nodes.length;
        screen.style.fontFamily = message.fontFamily;
        const saved = same && [...views.whole, ...views.specific].find(v => v.id === previous.view);
        if (saved) return switchView(saved, previous.mode, previous);
        const picked = message.tag && views.specific.find(v => v.tag === message.tag);
        const nearest = views.specific.find(v => v.members.has(message.selection));
        const root = views.whole.find(v => v.members.has(message.selection));
        const next = picked || nearest || views.specific.find(v => root?.members.has(v.index)) || root || views.specific[0] || views.whole[0];
        switchView(next, picked ? message.tag : 'auto');
    }

    get('toggle').onclick = () => { sidebar = !sidebar; updateTools(); };
    get('bounds').onclick = () => { bounds = !bounds; if (view) paint(); else updateTools(); };
    get('fit').onclick = () => { if (view) { fitting = true; transform(); } };
    get('out').onclick = () => zoomAt(zoom / 1.25);
    get('in').onclick = () => zoomAt(zoom * 1.25);
    get('zoom').onclick = () => zoomAt(1);
    get('reveal').onclick = () => {
        for (const i of view.members) overrides.set(boxes[i].id, true);
        paint();
    };
    get('reset').onclick = () => {
        choices = {};
        overrides.clear();
        progress.value = '50';
        buildChoices();
        paint();
    };
    get('more').onclick = () => {
        get('parameters').open = !sidebar || !get('parameters').open;
        sidebar = true;
        updateTools();
    };
    progress.oninput = () => { if (view) paint(true); };
    filter.oninput = filterRows;
    tags.onchange = () => {
        const tag = tags.value;
        if (tag === 'auto') {
            const nearest = views.specific.find(v => v.members.has(data.selection));
            switchView(nearest || views.specific[0] || views.whole[0], tag);
        } else if (tag === 'all') {
            switchView(views.whole.find(v => v.members.has(selected)) || views.whole[0], tag);
        } else {
            const local = views.specific.find(v => v.tag === tag);
            const source = remote(tag)[0];
            // A lone button in a shared panel is a weaker match than a
            // complete interface elsewhere. Keep it in the window menu.
            if (local && (local.members.size > 2 || !source || source.weights?.[tag] < 8)) switchView(local, tag);
            else requestSource(source.index, tag);
        }
    };
    roots.onchange = () => {
        if (roots.value.startsWith('source/')) return requestSource(Number(roots.value.slice(7)), view.tag);
        const local = [...views.whole, ...views.specific].find(v => v.id === roots.value);
        if (local) switchView(local, local.tag || 'all');
    };
    resolution.onchange = () => {
        if (!view) return;
        fitting = true;
        const saved = api.getState()?.gui;
        measure();
        const next = [...views.specific, ...views.whole].find(v => v.id === view.id);
        switchView(next, mode, saved);
    };
    viewport.addEventListener('wheel', e => {
        if (!view) return;
        e.preventDefault();
        const rect = viewport.getBoundingClientRect();
        const factor = Math.exp(-Math.sign(e.deltaY) * 0.14 * data.sensitivity);
        zoomAt(zoom * factor, e.clientX - rect.left, e.clientY - rect.top);
    }, { passive: false });
    let drag;
    viewport.addEventListener('pointerdown', e => {
        if (!view || e.button > 1) return;
        drag = { x, y, startX: e.clientX, startY: e.clientY };
    });
    viewport.addEventListener('pointermove', e => {
        if (!drag || !e.buttons) return;
        const dx = e.clientX - drag.startX;
        const dy = e.clientY - drag.startY;
        if (!viewport.hasPointerCapture(e.pointerId) && Math.hypot(dx, dy) < 4) return;
        viewport.setPointerCapture(e.pointerId);
        fitting = false;
        x = drag.x + dx;
        y = drag.y + dy;
        transform();
    });
    window.addEventListener('pointerup', () => { drag = undefined; });
    window.addEventListener('pointercancel', () => { drag = undefined; });
    new ResizeObserver(() => { if (view && fitting) transform(); }).observe(viewport);
    window.addEventListener('message', ({ data: message }) => {
        if (message.type === 'gui') display(message);
        if (message.type === 'guiHighlight' && data) {
            data.selection = message.index;
            select(message.index, false);
        }
        if (message.type === 'guiNotice') clear(message.message);
    });
    clear(get('notice').textContent);
    updateTools();
    api.postMessage({ type: 'guiReady' });
})();
