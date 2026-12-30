import { execFile, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { join } from 'node:path';
import { appendFile, readFile } from 'node:fs/promises';
import { performance } from 'node:perf_hooks';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const publisher = 'paradoxcode';
const extension = 'paradoxcode-vscode';
const extensionId = `${publisher}.${extension}`;
const vsce = fileURLToPath(new URL('../../editors/vscode/node_modules/@vscode/vsce/vsce', import.meta.url));
const run = promisify(execFile);
const { RELEASE_TAG, VSIX_DIR, VSIX_SHA256, GITHUB_STEP_SUMMARY } = process.env;
const version = RELEASE_TAG.slice(1);
const verifyOnly = process.env.MARKETPLACE_VERIFY_ONLY === 'true' ||
    Number(process.env.GITHUB_RUN_ATTEMPT ?? '1') > 1;
const verificationWindowMs = 15 * 60_000;
const pollIntervalMs = 20_000;

const hashes = JSON.parse(VSIX_SHA256);
const platforms = ['win32-x64', 'linux-x64', 'linux-arm64', 'darwin-x64', 'darwin-arm64'];
const packages = new Map();
for (const platform of platforms) {
    const path = join(VSIX_DIR, `${extension}-${version}-${platform}.vsix`);
    const digest = createHash('sha256').update(await readFile(path)).digest('hex');
    if (digest !== hashes[platform]) throw new Error(`Invalid release digest for ${platform}`);
    packages.set(platform, path);
}

async function missingPlatforms(timeout = 20_000) {
    const { stdout } = await run(process.execPath, [vsce, 'show', extensionId, '--json'], {
        timeout,
        maxBuffer: 8 * 1024 * 1024,
    });
    const record = JSON.parse(stdout);
    if (record?.publisher?.publisherName?.toLowerCase() !== publisher || record.extensionName !== extension ||
        !Array.isArray(record.versions)) {
        throw new Error(`Unexpected Marketplace metadata for ${extensionId}`);
    }
    return platforms.filter(platform => !record.versions.some(entry =>
        entry.version === version && entry.targetPlatform === platform &&
        !entry.properties?.some(property => property.key === 'Microsoft.VisualStudio.Code.PreRelease')));
}

async function verifyPublication() {
    const started = performance.now();
    const deadline = started + verificationWindowMs;
    while (performance.now() < deadline) {
        const remaining = Math.max(1, Math.ceil(deadline - performance.now()));
        try {
            if (!(await missingPlatforms(Math.min(20_000, remaining))).length) return;
            console.log(`Marketplace version ${version} is not public yet (${Math.floor((performance.now() - started) / 1000)}s elapsed).`);
        } catch (error) {
            console.log(`Marketplace visibility check failed: ${error.message}`);
        }
        const sleep = Math.min(pollIntervalMs, deadline - performance.now());
        if (sleep > 0) await delay(sleep);
    }
    throw new Error(`Marketplace visibility is still unconfirmed for ${extensionId} ${version} after 15 minutes. Inspect the publisher dashboard; retry in verification-only mode rather than uploading again.`);
}

const missing = verifyOnly ? [] : await missingPlatforms();
let status;
if (verifyOnly) {
    console.log('Verification-only mode: no package will be uploaded.');
    await verifyPublication();
    status = 'Verified without uploading';
} else if (!missing.length) {
    status = 'Already public and verified';
} else {
    const publish = spawnSync(process.execPath, [vsce, 'publish', '--oidc', '--packagePath', ...missing.map(platform => packages.get(platform))], {
        stdio: 'inherit',
        timeout: 480_000,
    });
    if (publish.error) throw new Error('Marketplace upload did not complete; check the publisher dashboard before starting a new upload.', { cause: publish.error });
    if (publish.status !== 0) throw new Error(`Marketplace upload failed (${publish.status ?? publish.signal}).`);
    console.log('Marketplace accepted the upload; waiting for public visibility.');
    await verifyPublication();
    status = 'Uploaded and verified';
}

const url = `https://marketplace.visualstudio.com/items?itemName=${extensionId}`;
await appendFile(GITHUB_STEP_SUMMARY, [
    '## Visual Studio Marketplace',
    '',
    `- Release tag: \`${RELEASE_TAG}\``,
    `- Extension: [${extensionId}](${url})`,
    `- Public version: \`${version}\``,
    ...platforms.map(platform => `- ${platform} SHA-256: ${hashes[platform]}`),
    `- Result: ${status}`,
    '',
].join('\n'));
