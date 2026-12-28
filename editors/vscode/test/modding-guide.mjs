import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const source = new URL('../../../rules/eu4-guide/', import.meta.url);
const compiled = readFileSync(new URL('../out/moddingGuide.js', import.meta.url), 'utf8');
const bundle = readFileSync(new URL('../out/eu4-guide.json', import.meta.url));

test('the offline guide includes every chapter and keeps all chapter links local', () => {
    const files = JSON.parse(bundle);
    assert.deepEqual(Object.keys(files).sort(), readdirSync(source).filter(f => f.endsWith('.md')).sort());
    for (const [name, text] of Object.entries(files)) {
        const original = readFileSync(new URL(name, source), 'utf8').replaceAll('\r\n', '\n');
        const labels = s => s.replace(/\]\([^)]+\)/g, ']');
        assert.equal(labels(text), labels(original), name);
        for (const [, target] of text.matchAll(/\]\(([^)]+)\)/g)) {
            if (target.startsWith('https://')) continue;
            assert.ok(Object.hasOwn(files, target), name + ' -> ' + target);
        }
    }
});

test('guide search opens the right heading in a read-only document, without a server', async () => {
    let show, provider, pick, list, selected, reads = 0;
    const vscode = {
        Uri: { joinPath: (...parts) => parts.join('/'), from: uri => uri },
        Range: class { constructor(line) { this.line = line; } },
        l10n: { t: text => text },
        commands: { registerCommand(name, fn) {
            assert.equal(name, 'paradoxcode.openModdingGuide');
            show = fn;
        } },
        workspace: {
            fs: { readFile(uri) {
                assert.equal(uri, 'extension/out/eu4-guide.json');
                reads++;
                return bundle;
            } },
            registerTextDocumentContentProvider(scheme, value) {
                assert.equal(scheme, 'paradoxcode-guide');
                provider = value;
            },
        },
        window: {
            showQuickPick(items, options) {
                assert.ok(options.matchOnDescription && options.matchOnDetail);
                list = items;
                return items.find(item => item.description?.startsWith(pick));
            },
            async showTextDocument(uri, { selection }) {
                assert.equal(uri.scheme, 'paradoxcode-guide');
                const text = await provider.provideTextDocumentContent(uri);
                selected = text.split('\n')[selection.line];
            },
        },
    };
    const exports = {};
    runInNewContext(compiled, {
        exports, Buffer,
        require(id) {
            assert.equal(id, 'vscode');
            return vscode;
        },
    });
    exports.registerModdingGuide({ extensionUri: 'extension', subscriptions: [] });
    assert.equal(reads, 0);
    await show(); // dismiss the picker
    assert.equal(selected, undefined);
    assert.equal(list[0].file, 'README.md');
    const headings = list.filter(item => item.line > 0);
    assert.ok(headings.length >= 524);
    assert.equal(new Set(headings.map(h => h.description.split(' ')[0])).size, headings.length);
    for (const item of headings) {
        const text = await provider.provideTextDocumentContent({ path: '/' + item.file });
        assert.equal(text.split('\n')[item.line].replaceAll('`', ''), '### ' + item.label);
    }
    pick = '04-12';
    assert.ok(headings.find(item => item.description.startsWith(pick)).detail.includes('estate_led_regency_influence'));
    await show();
    assert.match(selected, /can_select/);
    assert.equal(await provider.provideTextDocumentContent({ path: '/../package.json' }), undefined);
    assert.equal(reads, 1);
});
