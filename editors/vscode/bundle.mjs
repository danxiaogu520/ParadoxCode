// Keep one source of truth for the repository and the offline VSIX.
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = new URL('../../', import.meta.url);
const source = new URL('rules/eu4-guide/', root);
const out = new URL('./out/', import.meta.url);
const { repository } = JSON.parse(readFileSync(new URL('package.json', import.meta.url), 'utf8'));
const chapters = {};
for (const name of readdirSync(source).sort()) {
    if (!/^(?:README|\d\d-[\w-]+)\.md$/.test(name)) continue;
    // Keep chapter links local. References to files outside the guide lead to
    // the repository so they never resolve against a user's mod directory.
    const text = readFileSync(new URL(name, source), 'utf8').replaceAll('\r\n', '\n');
    chapters[name] = text.replace(/\]\((\.\.\/[^)]+)\)/g, (_, target) => {
        const url = new URL(target, source);
        const path = relative(fileURLToPath(root), fileURLToPath(url)).split(sep).join('/');
        return '](' + repository.url + '/blob/main/' + path + url.hash + ')';
    });
}
if (!chapters['README.md'] || Object.keys(chapters).length < 2) {
    throw new Error('Expected the EU4 modding guide and its chapters in rules/eu4-guide');
}
mkdirSync(out, { recursive: true });
writeFileSync(new URL('eu4-guide.json', out), JSON.stringify(chapters));
