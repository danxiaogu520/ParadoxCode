const assert = require('node:assert/strict');
const { realpathSync, writeFileSync } = require('node:fs');
const { dirname, join } = require('node:path');
const vscode = require('vscode');

exports.run = async function () {
    const { PDC_OFFLINE_ROOT: root, PDC_OFFLINE_VERSION: version, PDC_OFFLINE_PLATFORM: platform } = process.env;
    assert.equal(platform, `${process.platform}-${process.arch}`);
    const extension = vscode.extensions.getExtension('paradoxcode.paradoxcode-vscode');
    assert.ok(extension, 'Installed extension was not discovered');
    assert.equal(realpathSync(dirname(extension.extensionPath)), realpathSync(join(root, 'extensions')));
    assert.equal(extension.packageJSON.version, version);
    const config = vscode.workspace.getConfiguration('paradoxcode');
    assert.equal(config.get('server.installPolicy'), 'never');
    assert.equal(config.get('server.path'), '');
    await extension.activate();

    // Windows can spell the drive letter differently in extensionPath and the module cache.
    // Reuse the active module so the probe never creates a second client.
    const clientModule = realpathSync.native(join(extension.extensionPath, 'out', 'server', 'client.js'));
    const key = Object.keys(require.cache).find(file =>
        file.endsWith(join('server', 'client.js')) && realpathSync.native(file) === clientModule);
    assert.ok(key, 'Installed extension did not load its server client');
    const { acquireServerClient, serverExecutable, withTimeout } = require.cache[key].exports;
    const client = await acquireServerClient(60_000);
    const binary = process.platform === 'win32' ? 'paradoxcode.exe' : 'paradoxcode';
    assert.equal(realpathSync.native(serverExecutable()), realpathSync.native(join(extension.extensionPath, 'bin', platform, binary)));
    const info = await withTimeout(client.sendRequest('pdc/analyzerInfo'), 30_000, 'Analyzer startup');
    assert.equal(info.version, version);
    assert.ok(info.schemaCount > 0, 'Bundled rules did not load');
    const guide = await vscode.workspace.openTextDocument(
        vscode.Uri.from({ scheme: 'paradoxcode-guide', path: '/01-defines.md' }));
    assert.match(guide.getText(), /MAX_CLIENT_STATES/);
    const uri = vscode.Uri.file(join(root, 'workspace', 'common', 'defines', 'guide.lua')).toString();
    const text = 'NDefines.NGame.MAX_CLIENT_STATES = 100';
    await client.sendNotification('textDocument/didOpen', {
        textDocument: { uri, languageId: 'lua', version: 1, text },
    });
    const hover = await withTimeout(client.sendRequest('textDocument/hover', {
        textDocument: { uri }, position: { line: 0, character: text.indexOf('CLIENT') },
    }), 30_000, 'Bundled rule documentation');
    assert.match(hover.contents.value, /Global pool of client state tags/);
    await client.sendNotification('textDocument/didClose', { textDocument: { uri } });
    const [report] = await withTimeout(client.sendRequest('pdc/textDiagnostics', {
        files: [{
            path: 'events/owned.txt',
            text: 'country_event = { id = owned.1 is_triggered_only = maybe mystery = yes option = { name = owned.option } }',
        }],
    }), 30_000, 'Diagnostics');
    for (const code of ['value.invalid-boolean', 'schema.unknown-field']) {
        assert.ok(report.diagnostics.some(item => item.code === code), `Missing diagnostic ${code}`);
    }
    writeFileSync(join(root, 'verified'), `paradoxcode-vscode-${version}-${platform}.vsix`);
};
