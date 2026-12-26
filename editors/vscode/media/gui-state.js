// The viewer simulates a small, explicit subset of custom_gui predicates.
// No game scripts are executed, and unknown conditions stay unknown under NOT.
(function () {
    'use strict';

    // Nested windows inherit the owning window's tag. A named main window
    // and its expansion belong together. Independent sibling windows do not.
    function views(nodes, boxes) {
        const whole = new Map(), tagged = new Map(), owners = [];
        for (const [i, node] of nodes.entries()) {
            const { root, container, id } = boxes[i];
            if (root === i) whole.set(i, { id, index: i, members: new Set() });
            whole.get(root).members.add(i);
            const parent = owners[node.parent];
            const inherited = parent && (!node.tags || parent.some(view => node.tags.includes(view.tag)));
            if (inherited) {
                owners[i] = parent.filter(view => !node.tags || node.tags.includes(view.tag));
            } else if (node.tags) {
                const base = (node.name || '').replace(/_(?:main|expand|mission)_window$/i, '_window');
                const key = node.parent == null ? id : node.parent + '/' + (container ? base || id : 'controls');
                owners[i] = node.tags.map(tag => {
                    const k = tag + ':' + key;
                    if (!tagged.has(k)) tagged.set(k, { tag, id: k, index: i, members: new Set() });
                    const view = tagged.get(k);
                    if (/_main_window$/i.test(node.name)) view.index = i;
                    return view;
                });
            }
            for (const view of owners[i] || []) view.members.add(i);
        }
        // Some panels are a sibling backdrop followed by unsized, named
        // subwindows. Group only children of the same parent and prefix.
        const combined = new Set();
        for (const panel of tagged.values()) {
            if (boxes[panel.index].container) continue;
            const background = [...panel.members].find(i => /_(?:bg|background)$/i.test(nodes[i].name));
            if (background === undefined) continue;
            const prefix = nodes[background].name.replace(/(?:bg|background)$/i, '');
            for (const child of tagged.values()) {
                const window = nodes[child.index];
                if (child.tag !== panel.tag || window.parent !== nodes[background].parent ||
                    !boxes[child.index].container || window.size || !window.name?.startsWith(prefix)) continue;
                for (const i of child.members) panel.members.add(i);
                combined.add(child);
            }
            panel.members = new Set([...panel.members].sort((a, b) => a - b));
        }
        const groups = [...tagged.values()].filter(v => !combined.has(v));
        // A backdrop sometimes lives just before its window in the parent,
        // sharing the exact opening condition. Keep the original paint order.
        const specific = groups.filter(view => {
            if (boxes[view.index].container || view.members.size > 2) return true;
            const first = nodes[view.index];
            const windows = groups.filter(other => view.tag === other.tag && boxes[other.index].container
                && nodes[other.index].parent === first.parent);
            for (const i of view.members) {
                const n = nodes[i];
                if (!n.when || !/(?:_bg|background)$/i.test(n.name)) continue;
                const owner = windows.find(v => JSON.stringify(nodes[v.index].when) === JSON.stringify(n.when));
                if (owner) owner.members = new Set([...owner.members, i].sort((a, b) => a - b));
            }
            // A launcher for a window is still visible in the full file.
            return !windows.length;
        });
        specific.sort((a, b) => b.members.size - a.members.size);
        return { whole: [...whole.values()], specific };
    }

    function evaluate(test, state) {
        if (!Array.isArray(test)) return typeof test === 'boolean' ? test : undefined;
        const [op, key, value] = test;
        switch (op) {
            case 'tag': return state.tag ? state.tag === key : undefined;
            case 'war': return state.war === key;
            case 'flag': return state.flags.get(key);
            case 'modifier': return state.modifiers.get(key);
            case 'building': return state.buildings.get(key);
            case 'check_variable':
            case 'is_variable_equal': {
                const n = state.variables.get(key);
                if (n === undefined) return undefined;
                return op === 'check_variable' ? n >= value : n === value;
            }
            case 'and':
            case 'or':
            case 'not': {
                const decisive = op !== 'and';
                let unknown = false;
                for (let i = 1; i < test.length; i++) {
                    const v = evaluate(test[i], state);
                    if (v === decisive) return op === 'or';
                    if (v === undefined) unknown = true;
                }
                return unknown ? undefined : op !== 'or';
            }
            default: return undefined;
        }
    }

    function predicates(test, collect, negative = false) {
        if (!Array.isArray(test)) return;
        if (['and', 'or', 'not'].includes(test[0])) {
            for (const term of test.slice(1)) predicates(term, collect, negative !== (test[0] === 'not'));
        } else collect(test, negative);
    }

    function group(map, key, value) {
        if (!map.has(key)) map.set(key, new Set());
        map.get(key).add(value);
    }

    // Infer selectors from positive thresholds (the negated upper bound of
    // the last page is not another page) and related numbered/visual flags.
    function controls(view, nodes, boxes) {
        const variables = new Map(), flags = new Set(), families = new Map();
        const levels = new Map(), completions = new Map(), segments = new Map();
        const milestones = new Map(), buildings = new Map();
        const options = [], toggles = [], labels = new Map(), fills = new Map();
        let war = false;
        for (const i of view.members) {
            const n = nodes[i];
            if (n.text && !n.unresolved) labels.set(n.name, n.text.trim().replace(/§./g, ''));
            const segment = n.name?.match(/^(.*progress_bar)_(\d+)$/i);
            if (segment) group(segments, segment[1], i);
            if (boxes[i].texture?.track || boxes[i].texture?.progress) fills.set(i, [0, 1]);
            function collect([op, key, value], negative) {
                if (op === 'war') war = true;
                if (op === 'building') {
                    // Upgrades share a slot. The base button's NOT block
                    // lists the buildings that replace it in tier order.
                    const box = boxes[i];
                    group(buildings, [n.parent, box.x, box.y].join('/'), key);
                }
                if (op === 'flag') {
                    if (/_\d+_(?:complete|done|reform_global)_flag$/i.test(key)) {
                        group(milestones, key.replace(/_\d+_/g, '_'), key);
                    } else flags.add(key);
                }
                if (!negative && (op === 'check_variable' || op === 'is_variable_equal')) group(variables, key, value);
                if (op !== 'modifier') return;
                const step = key.match(/^(.*(?:_modifier|_value))_(\d+)(?:_modifier)?$/i);
                if (step) group(levels, step[1], key);
                else if (/(?:_check|_done|_complete)(?:_|$)/i.test(n.name)) {
                    group(completions, n.parent + '/' + n.name.replace(/_\d+/g, ''), key);
                }
            }
            predicates(n.when, collect);
            for (const [, test] of n.frames || []) predicates(test, collect);
        }
        for (const members of segments.values()) {
            const sorted = [...members].sort((a, b) => Number(nodes[a].name.split('_').pop()) - Number(nodes[b].name.split('_').pop()));
            sorted.forEach((i, rank) => fills.set(i, [rank, sorted.length]));
        }
        for (const [key, set] of variables) {
            const values = [...set].sort((a, b) => a - b);
            if (values.length === 1) values.unshift(values[0] - 1);
            options.push({ id: 'var/' + key, key, values });
        }
        for (const key of flags) {
            const slot = key.match(/^(.*)_(\d+)_(\d+)_flag$/i);
            if (slot) {
                group(families, slot[1] + '/*/' + slot[3], key);
                continue;
            }
            const family = key.match(/^(.*)_(?:\d+_flag|[^_]+_visual_flag)$/i);
            if (family) group(families, family[1], key);
        }
        for (const [key, set] of families) {
            if (set.size < 2) continue;
            const values = [...set];
            const slot = key.split('/*/')[1];
            const titles = values.map(value => {
                flags.delete(value);
                if (slot) return value.split('_').at(-3);
                const id = value.slice(key.length + 1).replace(/_(?:visual_)?flag$/i, '');
                return labels.get(value.replace(/_flag$/i, '')) ||
                    labels.get(key.replace(/_building$/, '_open_building') + '_' + id + '_button') || id;
            });
            options.push({ id: 'flags/' + key, key, values, titles, slot });
        }
        if (war) options.push({ id: 'war', key: 'is_at_war', checked: false });
        for (const key of flags) {
            toggles.push({ id: 'flag/' + key, key, checked: !/(^|_)(off|close|closed|disable|disabled|hide|hidden|locked)(_|$)/i.test(key) });
        }
        return { options, toggles, levels, completions, milestones, buildings, fills,
            progress: !!(levels.size || completions.size || milestones.size || buildings.size || fills.size) };
    }

    function simulate(tag, model, choices, progress) {
        const state = { tag, flags: new Map(), variables: new Map(), modifiers: new Map(), buildings: new Map(), war: false };
        for (const option of [...model.options, ...model.toggles]) {
            const { id, key, values, checked } = option;
            const value = values ? values[choices[id]] ?? values[0] : choices[id] ?? checked;
            if (id === 'war') state.war = value;
            else if (!values) state.flags.set(key, value);
            else if (option.titles) {
                for (const flag of values) state.flags.set(flag, flag === value);
            } else state.variables.set(key, value);
        }
        // A numbered modifier family has exactly one active level. In
        // contrast, completion marks are cumulative, in declaration order.
        for (const family of model.levels.values()) {
            const levels = [...family].map(k => Number(k.match(/(\d+)(?:_modifier)?$/i)[1]));
            const active = Math.round(progress * Math.max(...levels) / 100);
            let i = 0;
            for (const key of family) state.modifiers.set(key, levels[i++] === active);
        }
        for (const family of model.buildings.values()) {
            const stage = progress === 0 ? -1 : Math.floor((family.size - 1) * progress / 100);
            let i = 0;
            for (const key of family) state.buildings.set(key, i++ === stage);
        }
        for (const [groups, target] of [[model.completions, state.modifiers], [model.milestones, state.flags]]) {
            for (const family of groups.values()) {
                let i = 0;
                const count = Math.round(progress * family.size / 100);
                for (const key of family) target.set(key, i++ < count);
            }
        }
        return state;
    }

    function visibility(view, nodes, boxes, state, overrides) {
        const visible = new Set(), frames = new Map(), occupied = new Map();
        for (const i of view.members) {
            const n = nodes[i], box = boxes[i];
            if (view.members.has(n.parent) && !visible.has(n.parent)) continue;
            const auto = !/^(?:no|0|false)$/i.test(n.visible) && evaluate(n.when, state) !== false;
            if (!(overrides.get(box.id) ?? auto)) continue;
            // Fallback only for numbered siblings sharing a slot and a name
            // pattern. Preserve unrelated layers such as frames and checkmarks.
            if (n.when && !box.container && /_\d+(?:_|$)/.test(n.name)) {
                const stem = n.name.replace(/_\d+(?=_|$)/g, '_#');
                const slot = [n.parent, n.kind, stem, box.x, box.y, box.w, box.h].join('/');
                const previous = occupied.get(slot);
                if (previous !== undefined) {
                    if (!overrides.get(box.id)) continue;
                    visible.delete(previous);
                }
                occupied.set(slot, i);
            }
            visible.add(i);
            const selected = n.frames?.find(([, test]) => evaluate(test, state) === true);
            if (selected) frames.set(i, Math.max(0, Math.min(box.frames - 1, selected[0] - 1)));
        }
        return { visible, frames };
    }

    const api = { views, evaluate, controls, simulate, visibility };
    if (typeof module !== 'undefined') module.exports = api;
    else window.GuiState = api;
})();
