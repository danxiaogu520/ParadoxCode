import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const manifest = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
const require = createRequire(import.meta.url);
const model = require('../out/workspaceModel.js');
const project = { id: 12, kind: 'project', order: 3, source: 'live', path: '/mod', writable: true };
const base = { id: 15, kind: 'dependency', order: 1, name: 'base', path: '/base', writable: false };
const game = { id: 1, kind: 'vanilla', order: 0, source: 'cache', path: '/game', writable: false };
const roots = [base, game, project];
const file = { id: '9007199254740993', rootId: project.id, logicalPath: 'events/a.txt', uri: 'file:///mod/events/a.txt', active: true };
const flush = () => new Promise(resolve => setImmediate(resolve));

function explorer() {
    const view = {
        visible: false,
        onDidChangeVisibility(listener) { this.notify = listener; return { dispose() {} }; },
        setVisible(visible) { this.visible = visible; this.notify({ visible }); },
        dispose() {},
    };
    const commands = new Map(), actions = [], warnings = [], selections = [];
    const vscode = {
        Uri: class { static parse(uri) { return { fsPath: uri.slice(7) }; } },
        TreeItem: class { constructor(label) { this.label = label; } },
        TreeItemCollapsibleState: { Collapsed: 1 }, ThemeIcon: class {}, QuickPickItemKind: { Separator: -1 },
        commands: {
            registerCommand(id, run) { commands.set(id, run); return { dispose() { commands.delete(id); } }; },
            executeCommand(...args) { actions.push(args); },
        },
        window: { createTreeView: () => view, showQuickPick: items => selections.shift()(items),
            showInputBox: () => 'a.txt', showInformationMessage: (value, choice) => { warnings.push(value); return choice; }, showErrorMessage: value => warnings.push(value) },
        EventEmitter: class { fire() {} dispose() {} },
        CancellationTokenSource: class { token = { isCancellationRequested: false }; cancel() { this.token.isCancellationRequested = true; } dispose() {} },
        l10n: { t: (text, ...args) => text.replace(/\{(\d+)\}/g, (_, i) => args[i]) },
    };
    const load = name => {
        const exports = {};
        runInNewContext(readFileSync(new URL(`../out/${name}.js`, import.meta.url), 'utf8'), { exports,
            require: id => id === 'vscode' ? vscode : id === './workspaceModel' ? model
                : id === './fileInspector' ? inspector : id === './localisation/transparent' ? { navigationUri: uri => uri }
                : id === './paths' ? require('../out/paths.js') : require(id) });
        return exports;
    };
    const inspector = load('fileInspector');
    const provider = new (load('explorer').LoadedFilesProvider)();
    const invoke = (name, ...args) => commands.get('paradoxcode.workspace.' + name)(...args);
    return { view, provider, invoke, actions, warnings, selections };
}

function server() {
    const requests = [];
    return {
        requests,
        sendRequest(method, params, token) {
            assert.equal(method, 'pdc/workspaceFiles');
            const request = Promise.withResolvers();
            requests.push({ ...request, params, token });
            return request.promise;
        },
    };
}

test('resources defer loading until visible, then expand just one directory per request', async () => {
    assert.equal(manifest.contributes.views.explorer.find(view => view.id === 'paradoxcode.loadedFiles').visibility, 'collapsed');
    const { view, provider, invoke } = explorer();
    const client = server();
    provider.setClient(client);
    await provider.refresh();
    assert.equal(client.requests.length, 0);
    view.setVisible(true);
    assert.equal(client.requests[0].params.view, 'roots');
    const first = provider.refresh();
    client.requests[0].resolve({ roots });
    await first;
    const [mod, deps, vanilla] = provider.getChildren();
    assert.equal(mod.root.kind, 'project');
    assert.equal(provider.getChildren(deps)[0].root.name, 'base');
    assert.equal(vanilla.root.kind, 'vanilla');
    const directories = provider.getChildren(mod);
    assert.equal(client.requests[1].params.path, '');
    assert.equal(client.requests[1].params.rootId, project.id);
    client.requests[1].resolve({ revision: 7, directories: [{ path: 'events', count: 2 }], files: [], nextOffset: null });
    const [events] = await directories;
    assert.equal(provider.getTreeItem(events).label, 'events');
    const pending = provider.getChildren(events);
    assert.equal(provider.getChildren(events), pending);
    assert.equal(client.requests[2].params.path, 'events');
    client.requests[2].resolve({ revision: 7, directories: [], files: [file], total: 2, nextOffset: 1 });
    const [one, more] = await pending;
    assert.equal(provider.getTreeItem(one).id, 'file/12/9007199254740993');
    const added = invoke('refreshLoadedFiles', more);
    assert.equal(client.requests[3].params.offset, 1);
    assert.equal(client.requests[3].params.revision, 7);
    client.requests[3].resolve({ revision: 7, directories: [], files: [{ ...file, id: '3' }], total: 2, nextOffset: null });
    await added;
    assert.equal(provider.getChildren(events).length, 2);
    assert.equal(client.requests.length, 4);
    view.setVisible(false);
    await provider.refresh();
    assert.equal(client.requests.length, 4);
    provider.dispose();
});

test('stale replies cannot replace new roots or append a page from another revision', async () => {
    const { view, provider } = explorer();
    const old = server(), client = server();
    view.setVisible(true);
    provider.setClient(old);
    const first = provider.refresh();
    provider.setClient(client);
    const fresh = provider.refresh();
    client.requests[0].resolve({ roots });
    await fresh;
    old.requests[0].resolve({ roots: [] });
    await first;
    assert.equal(old.requests[0].token.isCancellationRequested, true);
    assert.equal(provider.getChildren().length, 3);
    const failed = provider.refresh();
    client.requests[1].reject(new Error('unavailable'));
    await failed;
    const [error] = provider.getChildren();
    assert.equal(error.kind, 'error');
    assert.match(provider.getTreeItem(error).tooltip, /unavailable/);
    const retry = provider.refresh();
    client.requests[2].resolve({ roots });
    await retry;
    const branch = provider.getChildren()[0];
    const listing = provider.getChildren(branch);
    client.requests[3].resolve({ revision: 1, directories: [], files: [file], total: 2, nextOffset: 1 });
    const [, more] = await listing;
    const load = provider.more(more);
    client.requests[4].resolve({ revision: 2, directories: [], files: [file], total: 2, nextOffset: null });
    await load;
    assert.equal(provider.getChildren(branch)[0].kind, 'error');
    provider.dispose();
});

test('filters reach the server and comparison puts the higher-priority layer on the right', async () => {
    const { provider, invoke, selections, actions, warnings } = explorer();
    const client = server();
    provider.setClient(client, roots);
    selections.push(items => items.find(row => row.value === 'overridden'));
    await invoke('filterFiles');
    const pending = provider.getChildren(provider.getChildren()[0]);
    const [request] = client.requests;
    assert.equal(request.params.filter, 'overridden');
    assert.equal(request.params.query, 'a.txt');
    request.resolve({ revision: 9, directories: [], files: [], total: 0, nextOffset: null });
    await pending;
    selections.push(items => {
        assert.match(items[1].description, /replace_path = events/);
        return items.find(item => item.compare);
    });
    const next = invoke('inspectFile', { kind: 'file', file });
    await flush();
    const lower = { ...file, uri: 'file:///base/events/a.txt', active: false, rootId: base.id, maskedBy: { rootId: 12, path: 'events' } };
    client.requests[1].resolve({ files: [file, lower], nextOffset: null, rejected: [], allowed: true });
    await next;
    assert.equal(actions[0][0], 'vscode.diff');
    assert.equal(actions[0][1].fsPath, '/base/events/a.txt');
    assert.equal(actions[0][2].fsPath, '/mod/events/a.txt');
    const reason = invoke('inspectFile', { kind: 'file', file });
    client.requests[2].resolve({ files: [], nextOffset: null, rejected: [{ rootId: 12, reason: 'Excluded', detail: 'ignored' }] });
    await reason;
    assert.match(warnings[0], /ignored/);
    for (const [excludedBy, key] of [['file', 'excludeFiles'], ['directory', 'excludeDirectories']]) {
        const check = invoke('inspectFile', { kind: 'file', file });
        client.requests.at(-1).resolve({ files: [], nextOffset: null, allowed: true, rejected: [], excludedBy });
        await check;
        assert.ok(warnings.at(-1).includes('paradoxcode.workspace.' + key));
        assert.deepEqual(actions.at(-1), ['workbench.action.openSettings', '@id:paradoxcode.workspace.' + key]);
    }
    provider.dispose();
});

test('changing the filter discards a pending result for the previous selection', async () => {
    const { provider, selections, invoke } = explorer();
    const client = server();
    provider.setClient(client, roots);
    const mod = provider.getChildren()[0];
    const listing = provider.getChildren(mod);
    selections.push(items => items.find(row => row.value === 'active'));
    await invoke('filterFiles');
    const previous = client.requests[0];
    assert.equal(previous.token.isCancellationRequested, true);
    previous.resolve({ revision: 7, directories: [], files: [file], total: 1, nextOffset: null });
    assert.equal((await listing).length, 0);
    const current = provider.getChildren(mod);
    assert.equal(client.requests[1].params.filter, 'active');
    client.requests[1].resolve({ revision: 8, directories: [], files: [file], total: 1, nextOffset: null });
    assert.equal((await current).length, 1);
    provider.dispose();
});
