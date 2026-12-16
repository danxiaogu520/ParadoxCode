import { execFile, spawnSync } from 'node:child_process';
import { appendFile } from 'node:fs/promises';
import { performance } from 'node:perf_hooks';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const publisher = 'paradoxcode';
const extension = 'paradoxcode-vscode';
const extensionId = `${publisher}.${extension}`;
const vsce = fileURLToPath(new URL('../../editors/vscode/node_modules/@vscode/vsce/vsce', import.meta.url));
const run = promisify(execFile);
const { RELEASE_TAG, VSIX_PATH, VSIX_SHA256, GITHUB_STEP_SUMMARY } = process.env;
const version = RELEASE_TAG.slice(1);
const verifyOnly = process.env.MARKETPLACE_VERIFY_ONLY === 'true' ||
    Number(process.env.GITHUB_RUN_ATTEMPT ?? '1') > 1;
const verificationWindowMs = 15 * 60_000;
const pollIntervalMs = 20_000;

async function isPublic(timeout = 20_000) {
    const { stdout } = await run(process.execPath, [vsce, 'show', extensionId, '--json'], {
        timeout,
        maxBuffer: 8 * 1024 * 1024,
    });
    const record = JSON.parse(stdout);
    if (record?.publisher?.publisherName?.toLowerCase() !== publisher || record.extensionName !== extension ||
        !Array.isArray(record.versions)) {
        throw new Error(`Unexpected Marketplace metadata for ${extensionId}`);
    }
    return record.versions.some(entry => entry.version === version &&
        !entry.properties?.some(property => property.key === 'Microsoft.VisualStudio.Code.PreRelease'));
}

async function verifyPublication() {
    const started = performance.now();
    const deadline = started + verificationWindowMs;
    while (performance.now() < deadline) {
        const remaining = Math.max(1, Math.ceil(deadline - performance.now()));
        try {
            if (await isPublic(Math.min(20_000, remaining))) return;
            console.log(`Marketplace version ${version} is not public yet (${Math.floor((performance.now() - started) / 1000)}s elapsed).`);
        } catch (error) {
            console.log(`Marketplace visibility check failed: ${error.message}`);
        }
        const sleep = Math.min(pollIntervalMs, deadline - performance.now());
        if (sleep > 0) await delay(sleep);
    }
    throw new Error(`Marketplace visibility is still unconfirmed for ${extensionId} ${version} after 15 minutes. Inspect the publisher dashboard; retry in verification-only mode rather than uploading again.`);
}

let status;
if (verifyOnly) {
    console.log('Verification-only mode: no package will be uploaded.');
    await verifyPublication();
    status = 'Verified without uploading';
} else if (await isPublic()) {
    status = 'Already public and verified';
} else {
    const publish = spawnSync(process.execPath, [vsce, 'publish', '--oidc', '--packagePath', VSIX_PATH], {
        stdio: 'inherit',
        timeout: 300_000,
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
    `- GitHub Release VSIX SHA-256: \`${VSIX_SHA256}\``,
    `- Result: ${status}`,
    '',
].join('\n'));
