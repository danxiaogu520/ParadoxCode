import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import * as path from 'node:path';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const code = readFileSync(new URL('../out/scriptEncodingWarning.js', import.meta.url), 'utf8');
const manifest = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
const chinese = JSON.parse(readFileSync(new URL('../l10n/bundle.l10n.zh-cn.json', import.meta.url), 'utf8'));

function doc(text, name = 'country.txt', scheme = 'file') {
    return {
        uri: { fsPath: name, scheme, toString: () => scheme + ':' + name },
        isDirty: false, isClosed: false, version: 1, text, reads: 0, diagnostics: [],
        positionAt(offset) {
            return { line: this.text.slice(0, offset).split(/\r\n|\r|\n/).length - 1 };
        },
        getText(range) {
            if (range) return this.text.slice(range.start.character, range.end.character);
            this.reads++;
            return this.text;
        },
    };
}

function host(initial, bundle) {
    const events = {};
    const messages = [];
    const prompts = [];
    const dialogs = [];
    const on = key => callback => {
        events[key] = callback;
        return { dispose: () => delete events[key] };
    };
    // No save, open, encoding, command, provider, codec or file APIs.
    const vscode = {
        window: {
            activeTextEditor: initial && { document: initial },
            onDidChangeActiveTextEditor: on('focus'),
            showWarningMessage(message, ...actions) {
                if (actions[0]?.modal) {
                    const [options, close] = actions;
                    assert.equal(actions.length, 2, 'the dialog has only a close button');
                    assert.equal(close.isCloseAffordance, true);
                    dialogs.push({ title: message, detail: options.detail, close: close.title });
                    return Promise.resolve(close);
                }
                assert.equal(actions.length, 1, 'the notification has only a details button');
                assert.equal(typeof actions[0], 'string');
                messages.push(message);
                return new Promise(resolve => prompts.push({ label: actions[0], resolve }));
            },
        },
        workspace: { onDidChangeTextDocument: on('change'), onDidOpenTextDocument: on('open') },
        languages: {
            onDidChangeDiagnostics: on('diagnostics'),
            getDiagnostics(uri) {
                const active = vscode.window.activeTextEditor.document;
                assert.equal(uri, active.uri);
                return active.diagnostics;
            },
        },
        l10n: { t: (s, ...args) => (bundle ? bundle[s] : s).replace(/\{(\d+)\}/g, (_, i) => args[i]) },
    };
    const exports = {};
    runInNewContext(code, { exports, require(id) {
        if (id === 'vscode') return vscode;
        if (id === 'node:path') return path;
        assert.fail('unexpected dependency ' + id);
    } });
    const subscriptions = [];
    exports.activateScriptEncodingWarning({ subscriptions });
    async function respond(index, showDetails) {
        const { label, resolve } = prompts[index];
        resolve(showDetails ? label : undefined);
        await new Promise(setImmediate);
    }
    return { messages, prompts, dialogs, respond, events, subscriptions, focus(document) {
        vscode.window.activeTextEditor = document && { document };
        events.focus(vscode.window.activeTextEditor);
    } };
}

const unsupported = {
    source: 'ide', code: 'UnsupportedScriptEncoding',
    range: { start: { line: 0, character: 2 }, end: { line: 0, character: 3 } },
};

test('no TXT conversion commands, context menus or file system activation', () => {
    const ui = JSON.stringify([manifest.contributes.commands, manifest.contributes.menus, manifest.activationEvents]);
    assert.doesNotMatch(ui, /encodeSelection|decodeSelection|paradoxcode\.script\.|pdctxt/);
    assert.match(ui, /paradoxcode\.localisation\.encodeFile/);
    assert.match(ui, /paradoxcode\.localisation\.decodeFile/);
});

test('warn once and never open a dialog on dismissal, even if a second signal arrives', async () => {
    const file = doc('# \x10\uFFFDV', 'country.TXT');
    const h = host(file);
    file.diagnostics = [unsupported];
    h.events.diagnostics({ uris: [file.uri] });
    h.focus(undefined);
    h.focus(file);
    h.events.open(file);
    h.events.change({ document: file });
    assert.equal(h.messages.length, 1);
    assert.equal(h.messages[0], 'Unsupported encoding detected in country.TXT. Do not edit or save this file.');
    assert.equal(h.prompts[0].label, 'View Details');
    await h.respond(0, false);
    h.focus(file);
    assert.equal(h.dialogs.length, 0);
    assert.equal(h.messages.length, 1);
    assert.equal(file.text, '# \x10\uFFFDV');
    assert.equal(file.isDirty, false);
    h.focus(doc('�', 'country.TXT'));
    assert.equal(h.messages.length, 2, 'a reopened document can warn again');
});

test('both signals share one warning and all four answers, even after switching tabs', async () => {
    for (const { bundle, message, title, headings, instruction, action, close } of [
        {
            bundle: undefined,
            message: 'Unsupported encoding detected in {0}. Do not edit or save this file.',
            title: 'Unsupported encoding detected on line {1} of {0}.',
            headings: ['What happened?', 'Why does this happen?', 'What should I do?', 'Can ParadoxCode fix this?'],
            instruction: 'Always decode before editing.', action: 'View Details', close: 'Got It',
        },
        {
            bundle: chinese,
            message: '在“{0}”中检测到不支持的编码，请勿编辑或保存。',
            title: '在“{0}”第 {1} 行检测到不支持的编码。',
            headings: ['发生了什么？', '这是为什么？', '我该怎么办？', 'ParadoxCode 能解决这个问题吗？'],
            instruction: '这两个步骤不能颠倒。', action: '查看详情', close: '知道了',
        },
    ]) {
        const replacement = doc('# 中文\r\n'.repeat(11) + 'name = "�"', 'first.txt');
        const marker = doc('# \x10\n', 'second.txt');
        marker.diagnostics = [unsupported];
        const h = host(replacement, bundle);
        h.focus(marker);
        h.events.diagnostics({ uris: [marker.uri] });
        assert.equal(h.dialogs.length, 0);
        assert.equal(h.messages.length, 2);
        replacement.isClosed = true;
        for (const [i, file] of [replacement, marker].entries()) {
            assert.equal(h.messages[i], message.replace('{0}', file.uri.fsPath));
            assert.equal(h.prompts[i].label, action);
            await h.respond(i, true);
            const dialog = h.dialogs[i];
            assert.equal(dialog.title, title.replace('{0}', file.uri.fsPath).replace('{1}', i === 0 ? '12' : '1'));
            assert.equal(dialog.close, close);
            const sections = dialog.detail.split('\n\n');
            assert.deepEqual(sections.map(section => section.split('\n')[0]), headings);
            assert.match(sections[0], /Do not edit or save this file in VS Code|请勿在 VS Code 中编辑或保存此文件/);
            assert.match(sections[0], /Auto Save|自动保存/);
            assert.match(sections[1], /ParaTranz.*EU4DLL.*UTF-8/);
            assert.ok(sections[2].includes(instruction));
            assert.match(sections[2], /backup|备份/);
            assert.match(sections[3], /does not intercept saves|不会拦截 VS Code 的保存/);
            assert.doesNotMatch(dialog.detail, /damaged|intact|已损坏|仍然完好|缺少字节|替换字符/i);
        }
        assert.equal(h.dialogs.length, 2);
        assert.equal(h.dialogs[0].detail, h.dialogs[1].detail);
    }
});

test('ignore ordinary and intact text, unrelated diagnostics, hidden documents and non-file views', async () => {
    const h = host();
    for (const file of [
        doc(''), doc('name = "中国" # café 😀'), doc('name = "\x10-N\x10ýV" # 中文'),
        doc('# \x10©'), doc('\x11=f'), doc('# \x10\x10U'), doc('�', 'x.yml'),
        doc('�', 'x.txt.bak'), doc('�', 'x.txt', 'git'), doc('�', 'x.txt', 'pdcloc'),
        doc('�', 'x.txt', 'untitled'), doc('�', 'x.txt', 'output'),
    ]) {
        file.diagnostics = [{ ...unsupported, source: 'other' }, { ...unsupported, code: 'ScriptLegacyEscapeVariant' }];
        h.focus(file);
    }
    const hidden = doc('# \x10', 'inactive.txt');
    hidden.diagnostics = [unsupported];
    h.events.open(hidden);
    h.events.diagnostics({ uris: [hidden.uri] });
    assert.deepEqual(h.messages, []);
    assert.equal(hidden.reads, 0);
    h.focus(hidden);
    assert.equal(h.messages.length, 1);
    assert.match(h.messages[0], /inactive\.txt/);
    await h.respond(0, true);
    assert.match(h.dialogs[0].title, /inactive\.txt/);
});

test('a delayed legacy diagnostic must still point at a marker in the active file', () => {
    const active = doc('# x\n# \x10-N');
    const h = host(active);
    const legacy = { ...unsupported, code: 'LocalisationBrokenEscapeSequence' };
    active.diagnostics = [legacy];
    h.events.diagnostics({ uris: [active.uri] });
    assert.deepEqual(h.messages, []);
    active.diagnostics = [];
    active.text = '# \x10\n';
    active.version++;
    h.events.change({ document: active });
    active.diagnostics = [{ ...legacy, code: { value: legacy.code, target: {} } }];
    h.events.diagnostics({ uris: [active.uri] });
    h.events.diagnostics({ uris: [active.uri] });
    assert.equal(h.messages.length, 1);
    assert.equal(active.reads, 2);
});

test('new encoding signals can warn before a save, while an inactive edit waits for focus', async () => {
    const active = doc('name = "中文"');
    const hidden = doc('# comment', 'other.txt');
    const h = host(hidden);
    h.focus(active);
    for (const [document, text] of [[hidden, '# \x10\n'], [active, 'name = "�"']]) {
        document.text = text;
        document.version++;
        document.isDirty = true;
        h.events.change({ document, contentChanges: [{ text }] });
    }
    assert.equal(h.messages.length, 1);
    assert.match(h.messages[0], /country\.txt/);
    await h.respond(0, true);
    assert.match(h.dialogs[0].title, /country\.txt/);
    assert.ok(active.isDirty);
    assert.equal(active.text, 'name = "�"');
    hidden.diagnostics = [unsupported];
    h.focus(hidden);
    assert.equal(h.messages.length, 2);
    assert.match(h.messages[1], /other\.txt/);
});

test('a clean external reload is checked without scanning each dirty edit or touching the buffer', () => {
    const active = doc('# intact');
    const h = host(active);
    active.isDirty = true;
    active.text = '# unsaved';
    for (let i = 0; i < 100; i++) {
        active.version++;
        h.events.change({ document: active, contentChanges: [{ text: 'x' }] });
        h.events.diagnostics({ uris: [active.uri] });
    }
    h.focus(active);
    assert.equal(active.reads, 1);
    assert.equal(active.text, '# unsaved');
    active.isDirty = false;
    active.text = '# \uFFFD';
    active.version++;
    h.events.change({ document: active });
    assert.equal(h.messages.length, 1);
    for (const subscription of h.subscriptions) subscription.dispose();
    assert.deepEqual(Object.keys(h.events), []);
});
