import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { downloadAndUnzipVSCode, resolveCliPathFromVSCodeExecutablePath, runTests } from '@vscode/test-electron';

const [directory, platform] = process.argv.slice(2);
assert.equal(platform, `${process.platform}-${process.arch}`, 'Wrong native runner');
const { version, assets } = JSON.parse(readFileSync(join(directory, 'candidate.json'), 'utf8'));
assert.match(version, /^\d+\.\d+\.\d+$/);
const name = `paradoxcode-vscode-${version}-${platform}.vsix`;
const vsix = resolve(directory, name);
const asset = assets.find(item => item.name === name);
assert.ok(asset, `Missing sealed asset ${name}`);
assert.equal(createHash('sha256').update(readFileSync(vsix)).digest('hex'), asset.sha256);

// Finish provisioning before switching the isolated VS Code profile to offline mode.
const executable = process.env.PDC_VSCODE_EXECUTABLE || await downloadAndUnzipVSCode();
const cli = resolveCliPathFromVSCodeExecutablePath(executable);
const root = mkdtempSync(join(tmpdir(), 'pdc-offline-'));
const profile = join(root, 'profile');
const extensions = join(root, 'extensions');
const workspace = join(root, 'workspace');
const harness = join(root, 'harness');
const proof = join(root, 'verified');
const proxy = 'http://127.0.0.1:1';
const env = {
    HTTP_PROXY: proxy, HTTPS_PROXY: proxy, http_proxy: proxy, https_proxy: proxy,
    NO_PROXY: '', no_proxy: '', PDC_OFFLINE_ROOT: root, PDC_OFFLINE_VERSION: version,
    PDC_OFFLINE_PLATFORM: platform,
};
const args = ['--user-data-dir', profile, '--extensions-dir', extensions];
try {
    mkdirSync(join(profile, 'User'), { recursive: true });
    mkdirSync(workspace);
    mkdirSync(harness);
    writeFileSync(join(profile, 'User', 'settings.json'), JSON.stringify({
        'extensions.autoUpdate': false,
        'extensions.autoCheckUpdates': false,
        'telemetry.telemetryLevel': 'off',
        'http.proxy': proxy,
        'http.proxySupport': 'override',
        'paradoxcode.server.installPolicy': 'never',
        'paradoxcode.vanilla.mode': 'disabled',
    }));
    // Only the test harness is in development mode. ParadoxCode must come from the CLI installation.
    writeFileSync(join(harness, 'package.json'), JSON.stringify({
        name: 'offline-probe', publisher: 'local', version: '1.0.0', engines: { vscode: '^1.99.0' },
    }));
    const windows = process.platform === 'win32';
    const install = [...args, '--install-extension', vsix];
    const result = spawnSync(windows ? `"${cli}"` : cli, windows ? install.map(arg => `"${arg}"`) : install, {
        shell: windows, env: { ...process.env, ...env }, stdio: 'inherit', timeout: 120_000,
    });
    if (result.error) throw result.error;
    assert.equal(result.status, 0, 'VSIX installation failed');
    await runTests({
        vscodeExecutablePath: executable,
        extensionDevelopmentPath: harness,
        extensionTestsPath: fileURLToPath(new URL('./offline-probe.cjs', import.meta.url)),
        extensionTestsEnv: env,
        launchArgs: [...args, '--disable-gpu', `--proxy-server=${proxy}`, workspace],
    });
    assert.equal(readFileSync(proof, 'utf8'), name);
    console.log(`Verified offline installation and bundled LSP diagnostics for ${name}`);
} finally {
    rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 250 });
}
