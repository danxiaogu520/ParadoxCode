import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const require = createRequire(import.meta.url);
const { layout } = require('../media/gui.js');
const { controls, evaluate, simulate, views, visibility } = require('../media/state.js');
const range = (first, last = first) => ({
    start: { line: first, character: 0 }, end: { line: last, character: 99 },
});
const widgets = [
    { kind: 'windowtype', parent: null, name: 'main', orientation: 'CENTER', origo: 'center',
        size: { x: '800', y: '600' }, range: range(0, 5) },
    { kind: 'icontype', parent: 0, name: 'icon', sprite: 'GFX_test', frame: '2', scale: '2',
        position: { x: '-10', y: '4' }, orientation: 'UPPER_RIGHT', origo: 'upper_right', range: range(1) },
    { kind: 'guibuttontype', parent: 0, name: 'repeat', text: 'OK', range: range(2) },
    { kind: 'guibuttontype', parent: 0, name: 'repeat', text: 'Cancel', range: range(3) },
    { kind: 'instanttextboxtype', parent: 0, name: 'title', maxwidth: '300', text: '§YTest§!', range: range(4) },
    { kind: 'windowtype', parent: null, name: 'second', size: { x: 'max_resolution', y: 'max_resolution' }, range: range(6) },
];
const sprites = { GFX_test: { width: 160, height: 40, frames: 4 } };
const boxes = layout(widgets, sprites, 1920, 1080);
assert.deepEqual([boxes[0].x, boxes[0].y], [560, 240]);
assert.deepEqual([boxes[1].x, boxes[1].y, boxes[1].w, boxes[1].h, boxes[1].frame], [1270, 244, 80, 80, 1]);
assert.notEqual(boxes[2].id, boxes[3].id);
assert.equal(boxes[4].w, 300);
assert.equal(boxes[4].root, 0);
assert.deepEqual([boxes[5].root, boxes[5].w, boxes[5].h], [5, 1920, 1080]);
assert.equal(layout(widgets, {}, 1280, 720)[0].x, 240);
assert.equal(layout(widgets, {}, 1280, 720)[1].texture, undefined);

// An unsized nested window is an origin. Its CENTER children line up with
// their upper-left overlays, and the surrounding layout supports percentages.
const flexible = [
    { kind: 'windowtype', parent: null, size: { x: '50%', y: '600' } },
    { kind: 'windowtype', parent: 0, name: 'panel', position: { x: 12, y: 6 } },
    { kind: 'guibuttontype', parent: 1, orientation: 'CENTER', position: { x: 3, y: 4 }, sprite: 'GFX_test' },
];
const resolved = layout(flexible, sprites, 1920, 900);
assert.deepEqual([resolved[0].w, resolved[2].x, resolved[2].y, resolved[2].w], [960, 15, 10, 40]);
assert.equal(layout(flexible, sprites, 1280, 720)[0].w, 640);

const level = n => ['modifier', 'unit_modifier_' + n];
const pageCondition = (name, value) => ['and', ['check_variable', name, value], ['not', ['check_variable', name, value + 1]]];
const sample = [
    { kind: 'windowtype', parent: null, name: 'shared' },
    { kind: 'windowtype', parent: 0, name: 'A_main_window', tags: ['AAA'], when: ['flag', 'enable_flag'] },
    { kind: 'icontype', parent: 1, name: 'card1', when: pageCondition('card_page', 1) },
    { kind: 'icontype', parent: 1, name: 'card2', when: pageCondition('card_page', 2) },
    { kind: 'windowtype', parent: 0, name: 'A_expand_window', tags: ['AAA'] },
    { kind: 'icontype', parent: 4, name: 'index1', when: pageCondition('index_page', 1) },
    { kind: 'icontype', parent: 4, name: 'index2', when: pageCondition('index_page', 2) },
    { kind: 'icontype', parent: 4, name: 'link', sprite: 'GFX_test',
        when: ['or', level(1), level(2)], frames: [[2, level(1)], [3, level(2)]] },
    { kind: 'icontype', parent: 4, name: 'locked', when: ['not', level(1), level(2)] },
    { kind: 'windowtype', parent: 0, name: 'A_other_window', tags: ['AAA'] },
    { kind: 'windowtype', parent: 0, name: 'B_window', tags: ['BBB'] },
    { kind: 'guibuttontype', parent: 10, name: 'base', when: ['not', ['building', 'temple']] },
    { kind: 'guibuttontype', parent: 10, name: 'upgrade', when: ['building', 'temple'] },
    { kind: 'icontype', parent: 10, name: 'peace', when: ['war', false] },
    { kind: 'icontype', parent: 10, name: 'war', when: ['war', true] },
];
const positions = layout(sample, sprites, 1920, 1080);
const catalog = views(sample, positions);
assert.equal(catalog.whole[0].members.size, sample.length);
assert.deepEqual(catalog.specific.map(v => v.index), [1, 10, 9]);
const activeView = catalog.specific[0], other = catalog.specific[1];
const options = controls(activeView, sample, positions);
assert.deepEqual(options.options.map(o => o.values), [[1, 2], [1, 2]]);
const preview = (v, choices, progress, overrides = new Map()) => visibility(v, sample, positions,
    simulate(v.tag, controls(v, sample, positions), choices, progress), overrides);
assert.deepEqual([...preview(activeView, {}, 0).visible], [1, 2, 4, 5, 8]);
const mid = preview(activeView, { 'var/card_page': 1 }, 50);
assert.deepEqual([...mid.visible], [1, 3, 4, 5, 7]);
assert.equal(mid.frames.get(7), 1);
assert.equal(preview(activeView, {}, 100).frames.get(7), 2);
assert.deepEqual([...preview(activeView, {}, 0, new Map([[positions[1].id, false]])).visible], [4, 5, 8]);
assert.deepEqual([...preview(other, {}, 0).visible], [10, 11, 13]);
assert.deepEqual([...preview(other, { war: true }, 100).visible], [10, 12, 14]);
assert.equal(evaluate(['not', null], {}), undefined);
assert.equal(evaluate(['and', false, null], {}), false);
assert.equal(evaluate(['or', true, null], {}), true);

// Drive the actual panel and renderers with a deterministic VS Code event loop.
function emitter() {
    const listeners = new Set();
    return {
        listen(fn) { listeners.add(fn); return { dispose: () => listeners.delete(fn) }; },
        fire(value) { for (const fn of [...listeners]) fn(value); },
        count: () => listeners.size,
    };
}
const active = emitter(), selection = emitter(), changed = emitter(), saved = emitter(), closed = emitter();
const inbox = emitter(), disposed = emitter();
const messages = [];
const panel = {
    webview: { html: '', cspSource: 'https://media.test', asWebviewUri: uri => uri,
        onDidReceiveMessage: inbox.listen, postMessage: m => messages.push(m) },
    reveal() {}, onDidDispose: disposed.listen, dispose() { disposed.fire(); },
};
const doc = (name, text) => ({
    uri: { fsPath: '/mod/' + name, toString: () => 'file:///mod/' + name },
    getText: () => text, version: 1,
});
const gui = doc('interface/demo.gui', 'guiTypes = {}');
const alternate = doc('interface/other.gui', 'guiTypes = { windowType = { name = BBB_GUI } }');
const mission = doc('missions/demo.txt', 'series = {}');
const events = doc('events/demo.txt', 'country_event = { id = example.1 }');
const documents = [gui, events, mission];
let mode = 'always', created = 0;
const editor = document => ({ document, selection: { active: { line: 1, character: 2 } } });
const contexts = new Map();
const api = {
    commands: { executeCommand(command, key, value) {
        assert.equal(command, 'setContext');
        contexts.set(key, value);
    } },
    CancellationTokenSource: class {
        token = { isCancellationRequested: false };
        cancel() { this.token.isCancellationRequested = true; }
        dispose() {}
    },
    ViewColumn: { One: 1, Beside: -2 }, env: { language: 'en' }, l10n: { t: text => text },
    Uri: { parse: name => name, joinPath: (base, ...parts) => join(base.fsPath ?? base, ...parts) },
    workspace: {
        textDocuments: documents, getWorkspaceFolder: () => ({ uri: { fsPath: '/mod' } }),
        getConfiguration: () => ({ get: (key, fallback) => key === 'refreshMode' ? mode : key === 'refreshDelayMs' ? 80 : fallback }),
        openTextDocument: uri => documents.find(d => d.uri.toString() === uri),
        onDidChangeTextDocument: changed.listen, onDidSaveTextDocument: saved.listen, onDidCloseTextDocument: closed.listen,
    },
    window: {
        createWebviewPanel() { created++; return panel; },
        activeTextEditor: editor(gui), visibleTextEditors: [editor(gui)],
        onDidChangeActiveTextEditor: active.listen, onDidChangeTextEditorSelection: selection.listen,
    },
};
const modules = new Map();
function load(id, base = join(root, 'out')) {
    if (id === 'vscode') return api;
    if (!id.startsWith('.')) return require(id);
    id = join(base, id);
    if (id === join(root, 'out', 'localisation', 'transparent')) return { realUriOf: uri => uri };
    if (id === join(root, 'media', 'format')) return require(id);
    if (modules.has(id)) return modules.get(id);
    const exports = {};
    modules.set(id, exports);
    runInNewContext(readFileSync(id + '.js', 'utf8'), { exports, require: child => load(child, dirname(id)), setTimeout, clearTimeout });
    return exports;
}
const { PreviewManager, previewKind } = load('./preview/manager');
load('./assets/workspace').workspaceAssets = () => ({
    spriteTexture: () => undefined, flagUrls: () => new Map(), spriteUrls: () => ({}),
});
const calls = [];
let slow, withCatalog = false;
const client = { async sendRequest(method, args, token) {
    calls.push({ method, args, token });
    if (method === 'pdc/guiPreview') {
        if (slow) return slow.promise;
        if (!withCatalog) return widgets;
        assert.equal(args.catalog, true);
        return {
            nodes: args.uri ? widgets : [], countries: { BBB: 'Other' },
            sources: [
                { uri: 'https://not-a-file.test/a.gui', file: 'a.gui', tags: ['BAD'] },
                { uri: alternate.uri.toString(), file: 'interface/other.gui', tags: ['BBB'], weights: { BBB: 8 } },
            ],
        };
    }
    if (method === 'pdc/missionPreview') return { nodes: [], groups: [], arrows: [], documentUri: args.uri };
    if (method === 'pdc/eventTargets') return [
        { id: 'example.1', range: range(0, 2) }, { id: 'example.2', range: range(3, 5) },
    ];
    if (method === 'pdc/eventPreview') return { version: 1, card: { kind: 'event',
        event: { id: args.id, title: { value: '<b>Title</b>' }, options: [] } } };
    throw new Error(method);
} };
const manager = new PreviewManager({ fsPath: root }, () => client);
const page = () => Number(panel.webview.html.match(/data-page="(\d+)"/)[1]);
const send = (action, value) => inbox.fire({ page: page(), type: 'previewControl', action, value });
const tick = () => new Promise(resolve => setImmediate(resolve));
const settle = () => new Promise(resolve => setTimeout(resolve, 210));
assert.equal(previewKind(doc('common/ideas/a.txt')), undefined);
assert.equal(previewKind(doc('sub\\events\\test.TXT')), 'event');
await manager.show();
assert.equal(contexts.get('paradoxcodePreviewOpen'), true);
assert.match(panel.webview.html, /data-preview="gui"/);
assert.equal(messages.length, 0, 'layout waits for webview ready');
const first = page();
inbox.fire({ type: 'guiReady', page: first });
assert.equal(messages.at(-1).selection, 1);
send('pin', true);
api.window.activeTextEditor = editor(events);
active.fire(api.window.activeTextEditor);
assert.equal(page(), first);
send('pin', false);
await tick();
assert.match(panel.webview.html, /data-preview="event"/);
assert.match(panel.webview.html, /&lt;b&gt;Title&lt;\/b&gt;/);
assert.match(panel.webview.html, /data-page="\d+" nonce="[^"]+" src="[^"]*[/\\]media[/\\]shell\.js"/);
send('event', 1);
await tick();
assert.equal(calls.at(-1).args.id, 'example.2');
send('tab', 'mission');
inbox.fire({ type: 'ready', page: page() });
await tick();
assert.equal(messages.some(m => m.type === 'preview'), true);
assert.equal(created, 1);
send('tab', 'event');
await tick();
assert.equal(calls.at(-1).args.id, 'example.2', 'the event selection survives tab changes');

slow = Promise.withResolvers();
send('tab', 'gui');
const old = page();
const request = calls.at(-1);
send('tab', 'mission');
assert.equal(request.token.isCancellationRequested, true);
slow.resolve(widgets);
await tick();
slow = undefined;
assert.match(panel.webview.html, /data-preview="mission"/);
send('tab', 'gui');
await tick();
const count = messages.length;
inbox.fire({ type: 'guiReady', page: old });
assert.equal(messages.length, count, 'stale renderer cannot consume queued data');
inbox.fire({ type: 'guiReady', page: page() });
assert.equal(messages.length, count + 1);
const edit = { document: gui, contentChanges: [{}] };
mode = 'manual';
const before = calls.length;
changed.fire(edit);
saved.fire(gui);
await settle();
assert.equal(calls.length, before);
send('refresh');
await tick();
assert.equal(calls.length, before + 1);
mode = 'onSave';
changed.fire(edit);
await settle();
assert.equal(calls.length, before + 1);
saved.fire(gui);
await settle();
assert.equal(calls.length, before + 2);
mode = 'always';
changed.fire(edit);
changed.fire(edit);
await settle();
assert.equal(calls.length, before + 3, 'consecutive edits debounce');
withCatalog = true;
documents.push(alternate);
await manager.refresh();
const current = messages.at(-1);
assert.equal(current.sources.length, 1);
assert.equal(current.sources[0].uri, undefined, 'the webview cannot supply a new file URI');
const sourceMessage = { type: 'guiSource', index: 0, tag: 'BBB', revision: current.revision, page: page() };
inbox.fire({ ...sourceMessage, tag: 'AAA' });
inbox.fire({ ...sourceMessage, revision: current.revision - 1 });
inbox.fire({ ...sourceMessage, index: 5 });
await tick();
assert.equal(page(), sourceMessage.page);
inbox.fire(sourceMessage);
await tick();
assert.notEqual(page(), sourceMessage.page);
inbox.fire({ type: 'guiReady', page: page() });
assert.equal(messages.at(-1).uri, alternate.uri.toString());
assert.equal(messages.at(-1).tag, 'BBB');
assert.equal(calls.at(-1).args.text, alternate.getText());
const prior = calls.length;
changed.fire({ document: doc('common/custom_gui/rules.txt', ''), contentChanges: [{}] });
await settle();
assert.equal(calls.length, prior + 1);
assert.equal(messages.at(-1).tag, undefined, 'refresh preserves the webview choice');
slow = Promise.withResolvers();
const pending = manager.refresh();
manager.dispose();
assert.equal(contexts.get('paradoxcodePreviewOpen'), false);
assert.equal(calls.at(-1).token.isCancellationRequested, true);
slow.reject(new Error('late'));
await pending;
for (const emitter of [active, selection, changed, saved, closed, inbox]) assert.equal(emitter.count(), 0);
console.log('unified preview, GUI layout and lifecycle checks passed');
