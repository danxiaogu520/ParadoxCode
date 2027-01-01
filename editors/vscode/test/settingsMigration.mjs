import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const dependency = { id: 'base', path: '../base', index: 'base.pdcindex', descriptor: 'base.mod' };
const legacy = {
    serverPath: 'pdc', serverInstallDirectory: 'bin', modDirectory: '.', modDescriptor: 'local.mod',
    dependencies: [dependency, { id: 'translation', path: '../translation' }], gameDirectory: 'game',
    vanillaIndexCache: 'eu4.pdcindex', ignoreDirectories: ['vendor'], ignoreFilePatterns: ['*.bak'],
    diagnosticIgnoreFiles: ['**/README.txt'], 'performance.profile': 'fast',
    backgroundReindexIntervalMinutes: 0, backgroundReindexIdleSeconds: 30,
    'debug.logFile': 'debug.log', 'debug.enable': true, diagnosticLogging: true,
    workspaceWideDiagnostics: true, 'localisation.preferredLanguages': [' French ', 'english'],
    'localisation.transparentEncoding': false,
};
const expected = {
    'server.path': 'pdc', 'server.installDirectory': 'bin', 'workspace.modDirectory': '.',
    'workspace.modDescriptor': 'local.mod', 'workspace.dependencies': legacy.dependencies,
    'game.directory': 'game', 'vanilla.indexPath': 'eu4.pdcindex', 'workspace.excludeDirectories': ['vendor'],
    'workspace.excludeFiles': ['*.bak'], 'diagnostics.excludeFiles': ['**/README.txt'],
    'indexing.profile': 'fast', 'indexing.reindexIntervalMinutes': 0, 'indexing.reindexIdleSeconds': 30,
    'logging.file': 'debug.log', 'logging.level': 'trace', 'diagnostics.scope': 'workspace',
    'localisation.language': 'french', 'localisation.encodingMode': 'manual',
};
const properties = Object.fromEntries(Object.keys(expected).map(key => ['paradoxcode.' + key, {}]));
const manifest = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
const current = manifest.contributes.configuration.properties;
for (const key of Object.keys(properties)) assert.ok(current[key], 'missing migration target ' + key);
for (const key of Object.keys(legacy)) assert.ok(!current['paradoxcode.' + key], 'retired setting ' + key);
const global = { ...legacy };
let project = {
    serverInstallDirectory: 'project-server', gameDirectory: 'old', 'game.directory': 'custom', workspaceWideDiagnostics: false,
    'localisation.preferredLanguages': [], 'localisation.transparentEncoding': true,
    'localisation.encodingMode': 'manual', diagnosticLogging: true,
};
const folders = {
    first: { dependencies: [], 'localisation.transparentEncoding': true, 'debug.enable': false },
    second: { modDirectory: 'second', 'localisation.transparentEncoding': true, 'localisation.autoOpen': 'off' },
};
const originalFolders = structuredClone(folders);
const warnings = [];
let writes = 0;
let fail = true;
const vscode = {
    ConfigurationTarget: { Global: 0, Workspace: 1, WorkspaceFolder: 2 },
    workspace: {
        workspaceFile: 'project.code-workspace',
        workspaceFolders: Object.keys(folders).map(uri => ({ uri })),
        getConfiguration(section, uri) {
            assert.equal(section, 'paradoxcode');
            const folder = folders[uri];
            return {
                inspect(key) {
                    return { globalValue: global[key], workspaceValue: project[key],
                        workspaceFolderValue: folder?.[key], defaultValue: 'never migrate defaults' };
                },
                async update(key, value, target) {
                    if (fail && key === 'workspace.dependencies' && target === 0) throw Error('read only');
                    writes++;
                    [global, project, folder][target][key] = value;
                },
            };
        },
    },
    window: { showWarningMessage: message => warnings.push(message) },
    l10n: { t: (_, keys) => keys },
};
function state() {
    const values = new Map();
    return { get: (key, fallback) => values.get(key) ?? fallback, update: (key, value) => values.set(key, value) };
}
const context = { globalState: state(), workspaceState: state(), extension: {
    packageJSON: { contributes: { configuration: { properties: {
        ...properties, 'paradoxcode.localisation.transparentEncoding': {},
    } } } },
} };
const exports = {};
runInNewContext(readFileSync(new URL('../out/settingsMigration.js', import.meta.url), 'utf8'),
    { exports, require: () => vscode });
const migrate = () => exports.migrateSettings(context, { warn() {} });
await migrate();
assert.equal(writes, 0, 'do not migrate while the legacy setting is still registered');
context.extension.packageJSON = manifest;
await migrate();
assert.deepEqual(warnings, ['workspace.dependencies']);
assert.equal(global['workspace.dependencies'], undefined);
assert.equal(project['game.directory'], 'custom');
assert.equal(project['localisation.encodingMode'], 'manual');
assert.equal(project['localisation.language'], 'english');
assert.equal(project['diagnostics.scope'], 'openFiles');
assert.equal(project['logging.level'], 'debug');
assert.equal(project['server.path'], undefined);
assert.equal(project['server.installDirectory'], undefined, 'a machine path is only valid in user settings');
assert.deepEqual(folders, originalFolders, 'window settings cannot be written to multi-root folder scope');
assert.equal(project['workspace.dependencies'], undefined, 'folder settings must never become window settings');
const firstWrites = writes;
fail = false;
delete project['game.directory'];
delete project['diagnostics.scope'];
project.serverPath = 'added after migration';
await migrate();
assert.equal(writes, firstWrites + 1, 'retry only the failed key');
assert.deepEqual(global, { ...legacy, ...expected });
assert.equal(project['game.directory'], undefined);
assert.equal(project['diagnostics.scope'], undefined);
assert.equal(project['server.path'], undefined);
await migrate();
assert.equal(writes, firstWrites + 1, 'a completed migration never replays');
context.workspaceState = state();
await migrate();
assert.equal(project['server.path'], 'added after migration', 'another workspace migrates independently');
// Open the very same folders as single-folder workspaces. Their old settings
// become valid workspace values and must migrate independently.
vscode.workspace.workspaceFile = undefined;
for (const [uri, folder] of Object.entries(folders)) {
    vscode.workspace.workspaceFolders = [{ uri }];
    context.workspaceState = state();
    project = folder;
    await migrate();
}
assert.deepEqual(folders.first['workspace.dependencies'], []);
assert.equal(folders.second['workspace.modDirectory'], 'second');
assert.equal(folders.first['localisation.encodingMode'], 'automatic');
assert.equal(folders.first['logging.level'], 'info');
assert.equal(folders.second['localisation.encodingMode'], 'manual');
assert.deepEqual(warnings, ['workspace.dependencies']);
console.log('Settings migration passed');
