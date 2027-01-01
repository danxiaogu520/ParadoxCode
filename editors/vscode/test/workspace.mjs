import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const require = createRequire(import.meta.url);
function load(name, modules) {
    const exports = {};
    runInNewContext(readFileSync(new URL(`../out/${name}.js`, import.meta.url), 'utf8'), {
        exports, process, setTimeout, clearTimeout, require: id => modules[id] ?? require(id),
    });
    return exports;
}
const disposable = () => ({ dispose() {} });
const root = { id: 2, kind: 'project', order: 1, source: 'live', path: '/private/hero', replacePaths: [] };
const ready = { revision: 2, sourceFiles: 8, roots: [root], projectScanned: true, vanillaReady: false, scanIssues: 0, skippedEntries: 0 };
const capabilities = {
    experimental: { pdcWorkspaceView: 1 }, executeCommandProvider: { commands: ['pdc/reloadLocalisation'] },
};
const protocol = {
    State: { Starting: 1, Running: 2 },
    LogMessageNotification: { type: 'log' }, ShowMessageNotification: { type: 'show' },
    MessageType: { Error: 1, Warning: 2, Info: 3 },
};

function fixture() {
    const settings = { 'vanilla.mode': 'disabled', 'server.installPolicy': 'never' };
    const events = [], actions = [], messages = [], logs = [], clients = [];
    const config = { get: (key, fallback) => settings[key] ?? fallback };
    const bar = { show() {} };
    const resolution = { command: '/private/pdc', source: 'custom', missingOnPath: false };
    const context = { subscriptions: [], extension: { packageJSON: { version: '1.2.3' } }, extensionMode: 1 };
    const vscode = {
        version: '1.99.0', StatusBarAlignment: { Left: 1 }, ExtensionMode: { Production: 1 },
        ThemeColor: class {}, ConfigurationTarget: { Global: 1, Workspace: 2 },
        EventEmitter: class { event = disposable; fire(value) { events.push(value); } },
        l10n: { t: (text, ...args) => text.replace(/\{(\d+)\}/g, (_, i) => args[i]) },
        commands: { executeCommand(...args) { actions.push(args); } },
        workspace: {
            workspaceFolders: [{ name: 'private' }], getConfiguration: () => config,
            onDidChangeWorkspaceFolders: disposable, onDidChangeConfiguration: disposable,
        },
        window: {
            createStatusBarItem: () => bar,
            async showWarningMessage(...args) { messages.push(args); },
            showInformationMessage(value) { messages.push([value]); },
            showErrorMessage(value) { messages.push([value]); },
        },
    };
    const createClient = () => {
        const handlers = {};
        const client = {
            initializeResult: { capabilities, serverInfo: { version: '1.2.3' } },
            onDidChangeState(callback) { this.state = callback; return disposable(); },
            onNotification(method, callback) { handlers[method] = callback; return disposable(); },
            handlers, async start() {
                this.state({ newState: 1 });
                this.state({ newState: 2 });
                await start(this);
            },
            async dispose() { this.disposed = true; },
        };
        clients.push(client);
        return client;
    };
    let start = () => {};
    const record = value => logs.push(value);
    const modules = {
        vscode, 'vscode-languageclient/node': protocol,
        '../debug': { log: { warn: record, error: record, info: record, markSession() {} } },
        '../settings': {}, './client': { setServerClient() {} },
        './launch': { createClient }, './resolution': { resolveServerCommand: () => resolution },
        './selection': {
            hasCustomServer: () => resolution.source === 'custom', defaultServerLabel: () => 'Restore',
            installServer: async () => { assert.fail('unexpected network installation'); },
        },
    };
    const lifecycle = load('server/session', modules);
    const session = new lifecycle.ServerSession(context);
    return { session, events, config, context, vscode, settings, resolution, modules, lifecycle,
        actions, logs, messages, clients, bar, onStart: callback => { start = callback; } };
}

test('readiness waits for capabilities, collects startup notices and ignores replaced clients', async () => {
    const { session, settings, clients, bar, messages, logs, onStart } = fixture();
    onStart(({ handlers }) => {
        handlers.show({ type: 3, message: 'cache installed' });
        handlers.show({ type: 2, message: 'check dependency' });
        handlers['pdc/ready'](ready);
        assert.equal(session.ready, undefined);
    });
    await session.restart();
    assert.equal(session.ready, clients[0]);
    assert.equal(bar.command, 'paradoxcode.workspace.showStatus');
    assert.equal(session.status.phase, 'partial');
    assert.ok(session.status.problems.includes('check dependency'));
    assert.ok(logs.includes('[pdc] cache installed'));
    assert.equal(messages.length, 0);
    clients[0].handlers.show({ type: 2, message: 'runtime problem' });
    assert.equal(messages[0][0], 'runtime problem');
    clients[0].handlers['pdc/workspaceChanged'](ready);
    assert.equal(session.status.phase, 'ready');

    settings['vanilla.mode'] = 'cacheOnly';
    settings['workspace.dependencies'] = [{ id: 'fixture' }];
    onStart(client => { client.initializeResult.serverInfo.version = '1.2.4'; });
    await session.restart();
    assert.equal(clients[0].disposed, true);
    clients[0].handlers['pdc/ready'](ready);
    assert.equal(session.status.phase, 'indexing');
    clients[1].handlers['pdc/ready'](ready);
    assert.equal(session.status.phase, 'partial');
    assert.match(session.status.problems.join(' '), /read-only.*fixture.*1\.2\.4/);
    await session.stop();
    assert.equal(clients[1].disposed, true);
    assert.equal(session.ready, undefined);
});

test('retained files with encoding notices stay ready while skipped entries need attention', async () => {
    const { session, clients, onStart } = fixture();
    onStart(client => client.handlers['pdc/ready']({ ...ready, scanIssues: 47 }));
    await session.restart();
    assert.equal(session.status.phase, 'ready');
    clients[0].handlers['pdc/workspaceChanged']({ ...ready, scanIssues: 48, skippedEntries: 1 });
    assert.equal(session.status.phase, 'partial');
    assert.match(session.status.problems[0], /skipped 1 /);
    await session.stop();
});

test('a replacement can start while a superseded binary is stuck initializing', { timeout: 3000 }, async () => {
    const { session, clients, onStart } = fixture();
    const beginning = Promise.withResolvers();
    const stuck = Promise.withResolvers();
    onStart(() => { beginning.resolve(); return stuck.promise; });
    const first = session.restart();
    await beginning.promise;
    onStart(client => client.handlers['pdc/ready'](ready));
    const second = session.restart();
    await Promise.all([first, second]);
    assert.equal(clients[0].disposed, true);
    assert.equal(session.ready, clients[1]);
    stuck.reject(new Error('late failure'));
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(session.status.phase, 'ready');
    await session.stop();
});

test('an incompatible or missing binary stays recoverable without an automatic install', async () => {
    const { session, clients, resolution, vscode, onStart, settings, messages } = fixture();
    onStart(client => {
        client.initializeResult.capabilities = {};
        client.handlers['pdc/ready'](ready);
    });
    await session.restart();
    assert.equal(session.status.phase, 'failed');
    assert.ok(clients[0].disposed);
    assert.equal(session.ready, undefined);
    assert.match(messages[0][0], /capabilities/);
    assert.ok(messages[0].includes('Restore'));
    Object.assign(resolution, { source: 'path', missingOnPath: true });
    await session.restart();
    assert.equal(session.status.phase, 'failed');
    assert.match(session.status.problems[0], /No server found/);
    assert.ok(!messages.at(-1).includes('Install server'));
    settings['server.installPolicy'] = 'prompt';
    await session.restart();
    assert.ok(messages.at(-1).includes('Install server'));
    assert.equal(clients.length, 1);
    vscode.workspace.workspaceFolders = [];
    await session.restart();
    assert.equal(session.status.phase, 'idle');
    await session.stop();
});

test('restoring server selection only clears the effective setting and prevents fallback to a global override', async () => {
    const { config, vscode } = fixture();
    const selection = load('server/selection', {
        vscode, '../settings': {}, './path': {}, './resolution': {}, './installer': {},
    });
    const writes = [];
    config.update = (...args) => writes.push(args);
    for (const values of [{ globalValue: 'custom' }, { workspaceValue: 'custom' },
        { workspaceValue: 'custom', globalValue: 'other' }]) {
        config.inspect = () => values;
        await selection.restoreServer();
    }
    assert.deepEqual(writes, [['server.path', undefined, 1], ['server.path', undefined, 2], ['server.path', '', 2]]);
});

test('overview escapes paths, invokes only fixed actions and copies a bounded report', async () => {
    const { lifecycle, modules, context, session, actions, resolution } = fixture();
    const { overviewMarkup, supportReport, WorkspaceOverview } = load('workspaceOverview', {
        ...modules, './settings': {}, './server/selection': modules['./selection'],
        './server/session': lifecycle, './workspaceModel': require('../out/workspaceModel.js'),
    });
    const privateValue = 'private"><script>bad()</script>';
    const view = {
        project: privateValue, version: '1.2.3', scope: 'workspace', profile: 'fast', vanillaMode: 'cacheOnly',
        language: privateValue, status: {
            phase: 'partial', version: privateValue, resolution, problems: [privateValue],
            workspace: { ...ready, scanIssues: 1 },
        },
        summary: {
            roots: [root, { ...root, kind: 'dependency', order: 0, id: 1, name: privateValue }],
            fileCounts: { total: 8 }, filesByRoot: { 2: 7, 1: 1 }, maxWorkers: privateValue,
            scan: { excludedFiles: 3, skippedEntries: 0, omittedIssues: 0, details: [{ path: privateValue, detail: privateValue, reason: 'EncodingRecovered' }],
                omittedExclusions: 0, excludedEntries: [] },
        },
    };
    const html = overviewMarkup(view);
    assert.doesNotMatch(html, /<script>/);
    assert.match(html, /&lt;script&gt;/);
    assert.match(html, /data-action="indexPath"/);
    assert.doesNotMatch(html, /data-action="game"/);
    assert.ok(html.indexOf('Current Mod') < html.indexOf('<b>private'));
    const report = supportReport(view);
    assert.equal(report.files, 8);
    assert.equal(report.dependencies, 1);
    assert.equal(report.scanIssues, 1);
    assert.equal(report.skippedEntries, 0);
    assert.match(html, /unreadable text replaced by spaces/);
    assert.doesNotMatch(JSON.stringify(report), /private|hero|problem|bad\(\)/);
    const overview = new WorkspaceOverview(context, session, () => {});
    for (const id of ['constructor', '__proto__', 'run', 'evil.command']) await overview.act(id);
    await overview.act('dependencies');
    assert.deepEqual(actions.filter(([id]) => id !== 'setContext'), [['paradoxcode.workspace.manageDependencies']]);
    overview.dispose();
    await session.stop();
});

test('rebuild offers loaded dependencies and only writable Vanilla indexes', () => {
    const { modules } = fixture();
    const { rebuildTargets } = load('workspaceCommands', {
        ...modules, './workspaceOverview': {}, './dependencies': {}, './settings': {},
    });
    const workspace = { ...ready, vanillaReady: true, roots: [root, { kind: 'dependency' }, { kind: 'vanilla' }] };
    const targets = (state, mode) => Array.from(rebuildTargets(state, mode), row => row.value);
    assert.deepEqual(targets(workspace, 'auto'), ['project', 'dependencies', 'vanilla', 'all']);
    assert.deepEqual(targets(workspace, 'cacheOnly'), ['project', 'dependencies', 'all']);
    assert.deepEqual(targets(ready, 'disabled'), ['project']);
    assert.deepEqual(targets(ready, 'auto'), ['project']);
});
