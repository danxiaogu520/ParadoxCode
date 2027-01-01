import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const js = readFileSync(new URL('../out/diagnostics.js', import.meta.url), 'utf8');
const require = createRequire(import.meta.url);

function host({ files = [], contents = '' } = {}) {
    const exports = {};
    const edits = [];
    const from = value => ({
        scheme: value.split(':', 1)[0],
        fsPath: new URL(value).pathname,
        with: ({ scheme }) => from(value.replace(/^\w+:/, scheme + ':')),
        toString: () => value,
    });
    const opened = [];
    const target = { getText: () => contents, positionAt: offset => offset, eol: 2 };
    const view = {
        edit: async callback => {
            callback({ insert: (at, text) => {
                assert.equal(at, contents.length);
                contents += text;
            } });
            return true;
        },
        revealRange() {},
    };
    const doc = { uri: from('file:///tmp/events/one.txt'), version: 2, validatePosition: p => p };
    const editor = { document: doc, edit: cb => cb({ insert: (range, text) => edits.push(text) }) };
    const vscode = {
        Position: class { isEqual(p) { return p === this; } },
        Uri: { parse: from, joinPath: (dir, file) => from(dir.toString() + '/' + file) },
        Range: class {},
        RelativePattern: class {},
        EndOfLine: { CRLF: 2 },
        workspace: { findFiles: async () => files.map(from) },
        window: {
            activeTextEditor: editor,
            showInputBox: async () => 'always = yes',
            showQuickPick: async choices => choices[0],
            showTextDocument: async () => view,
            showWarningMessage() {},
        },
        l10n: { t: message => message },
    };
    runInNewContext(js, {
        exports,
        require(id) {
            if (id === 'vscode') return vscode;
            if (id === './localisation/transparent') return {
                realUriOf: () => undefined,
                openTextDocumentForNavigation: async uri => {
                    opened.push(uri.toString());
                    return target;
                },
            };
            return require(id);
        },
    });
    return { ...exports, edits, doc, target, opened, window: vscode.window };
}

test('localisation appends preserve CRLF, headers, other entries and escaped quotes', () => {
    const { localisationAppend: append } = host();
    assert.equal(append('', 'my_key', 'english', 'Text', '\n'), '\uFEFFl_english:\n my_key:0 "Text"\n');
    const source = '\uFEFFl_english:\r\n old:0 "Title"';
    assert.equal(append(source, 'new', 'english', 'A "quote"', '\r\n'), '\r\n new:0 "A \\"quote\\""\r\n');
    assert.equal(append(source + '\r\n', 'new', 'english', '中文', '\r\n'), ' new:0 "中文"\r\n');
    assert.equal(append(source, 'old', 'english', 'Replace', '\r\n'), undefined);
    assert.equal(append(source, 'new', 'french', 'Titre', '\n'), undefined);
    assert.equal(append(source + '\nl_french:', 'new', 'english', 'Title', '\n'), undefined);
});

test('condition input validates the source version on both sides of the prompt', async () => {
    const { doc, edits, window, promptDiagnosticFix } = host();
    const p = { line: 0, character: 20 };
    const command = { uri: doc.uri.toString(), version: 2, input: { kind: 'condition' },
        template: ' limit = { } ', range: { start: p, end: p } };
    await promptDiagnosticFix(command);
    assert.deepEqual(edits, [' limit = { always = yes } ']);
    await promptDiagnosticFix({ ...command, version: 1 });
    await promptDiagnosticFix({ ...command, uri: 'file:///tmp/events/two.txt' });
    await promptDiagnosticFix({ ...command, template: 'something_else = { }' });
    window.showInputBox = async () => undefined;
    await promptDiagnosticFix(command);
    window.showInputBox = async () => { doc.version++; return 'always = no'; };
    await promptDiagnosticFix(command);
    assert.equal(edits.length, 1);
});

const directory = 'file:///tmp/localisation';
const filename = '/paradoxcode_l_english.yml';
function localisationCommand(doc) {
    const p = { line: 0, character: 1 };
    return {
        uri: doc.uri.toString(), version: doc.version, template: '',
        range: { start: p, end: p }, input: { kind: 'localisation', key: 'caption', language: 'english', directory },
    };
}

test('translation input only changes the selected buffer and opens new files as untitled', async () => {
    for (const existing of [true, false]) {
        const contents = existing ? 'l_english:\r\n old:0 "Existing"' : '';
        const h = host({ files: existing ? [directory + filename] : [], contents });
        h.window.showInputBox = async () => 'New "title"';
        const command = localisationCommand(h.doc);
        await h.promptDiagnosticFix(command);
        assert.deepEqual(h.opened, [existing ? directory + filename : 'untitled:///tmp/localisation' + filename]);
        const expected = (existing ? contents : '\uFEFFl_english:') + '\r\n caption:0 "New \\"title\\""\r\n';
        assert.equal(h.target.getText(), expected);
        await h.promptDiagnosticFix(command);
        assert.equal(h.target.getText(), expected, 'a duplicate never replaces existing text');
        assert.deepEqual(h.edits, []);
    }
});

test('a cancelled or stale translation never opens a destination', async () => {
    const h = host();
    const command = localisationCommand(h.doc);
    h.window.showInputBox = async () => undefined;
    await h.promptDiagnosticFix(command);
    h.window.showInputBox = async () => { h.doc.version++; return 'Stale'; };
    await h.promptDiagnosticFix(command);
    assert.deepEqual(h.opened, []);
    assert.deepEqual(h.edits, []);
});
