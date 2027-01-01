import * as path from 'node:path';
import * as vscode from 'vscode';
import { openTextDocumentForNavigation, realUriOf } from './localisation/transparent';

type Input = { kind: 'condition' }
    | { kind: 'localisation'; directory: string; key: string; language: string };

interface Prompt {
    uri: string;
    version: number;
    input: Input;
    range: { start: vscode.Position; end: vscode.Position };
    template: string;
}

function isPosition(value: vscode.Position): boolean {
    return Number.isSafeInteger(value?.line) && value.line >= 0
        && Number.isSafeInteger(value.character) && value.character >= 0;
}

/** Commands can also be invoked from the palette or another extension. */
function valid(value: unknown): value is Prompt {
    const data = value as Prompt | undefined;
    if (!data || typeof data.uri !== 'string' || !Number.isSafeInteger(data.version)
        || !isPosition(data.range?.start) || !isPosition(data.range?.end)) return false;
    const input = data.input;
    if (input?.kind === 'condition') {
        return typeof data.template === 'string' && /^\s*limit = \{ \}\s*$/.test(data.template)
            && data.range.start.line === data.range.end.line
            && data.range.start.character === data.range.end.character;
    }
    return input?.kind === 'localisation' && typeof input.directory === 'string'
        && typeof input.key === 'string' && /^[\w.-]{1,256}$/.test(input.key)
        && typeof input.language === 'string' && /^[a-z_]+$/.test(input.language);
}

function current(document: vscode.TextDocument, data: Prompt): boolean {
    const source = realUriOf(document.uri) ?? document.uri;
    const uri = vscode.Uri.parse(data.uri);
    return !document.isClosed && document.version === data.version
        && (source.toString() === uri.toString() || document.uri.toString() === uri.toString());
}

/** An append never replaces a translation, a second language section or a comment. */
export function localisationAppend(source: string, key: string, language: string, value: string, eol: string): string | undefined {
    const lines = source.replace(/^\uFEFF/, '').split(/\r\n?|\n/);
    const headers = lines.filter(line => /^\s*l_\w+\s*:\s*(?:#.*)?$/.test(line));
    if (source.trim() && (headers.length !== 1 || headers[0].split(':', 1)[0].trim() !== 'l_' + language)) return undefined;
    if (lines.some(line => line.split(':', 1)[0].trim() === key)) return undefined;
    const header = !source.trim() ? (source.startsWith('\uFEFF') ? '' : '\uFEFF') + 'l_' + language + ':' + eol
        : source.endsWith('\n') ? '' : eol;
    return header + ' ' + key + ':0 "' + value.replace(/"/g, '\\"') + '"' + eol;
}

async function apply(data: Prompt, editor: vscode.TextEditor): Promise<void> {
    const source = editor.document;
    const input = data.input;
    if (!current(source, data)) return;
    if (input.kind === 'condition') {
        const position = new vscode.Position(data.range.start.line, data.range.start.character);
        if (!source.validatePosition(position).isEqual(position)) return;
        const condition = await vscode.window.showInputBox({ prompt: vscode.l10n.t('Condition for the limit block') });
        if (!condition?.trim() || !current(source, data)) return;
        const text = data.template.replace('{ }', () => '{ ' + condition.trim() + ' }');
        await editor.edit(builder => builder.insert(position, text));
        return;
    }

    const directory = vscode.Uri.parse(input.directory);
    if (directory.scheme !== 'file' || path.basename(directory.fsPath).toLowerCase() !== 'localisation') return;
    const pattern = new vscode.RelativePattern(directory, '**/*_l_' + input.language + '.yml');
    const files = await vscode.workspace.findFiles(pattern, null);
    const choices = files.map(uri => ({ label: path.relative(directory.fsPath, uri.fsPath), uri }));
    choices.sort((a, b) => a.label.localeCompare(b.label));
    const filename = 'paradoxcode_l_' + input.language + '.yml';
    const fresh = vscode.Uri.joinPath(directory, filename);
    if (!files.some(file => file.toString() === fresh.toString())) {
        choices.unshift({ label: vscode.l10n.t('New file: {0}', filename), uri: fresh.with({ scheme: 'untitled' }) });
    }
    const choice = await vscode.window.showQuickPick(choices, {
        placeHolder: vscode.l10n.t('Choose a localisation file for {0}', input.key),
    });
    if (!choice || !current(source, data)) return;
    const translation = await vscode.window.showInputBox({ prompt: vscode.l10n.t('Translation for {0}', input.key) });
    if (!translation?.trim() || !current(source, data)) return;
    // Keep the result in an editable, undoable document. The user decides when to save it.
    const target = await openTextDocumentForNavigation(choice.uri);
    const view = await vscode.window.showTextDocument(target, { preview: false });
    if (!current(source, data) || target.isClosed) return;
    const contents = target.getText();
    const text = localisationAppend(contents, input.key, input.language, translation,
        target.eol === vscode.EndOfLine.CRLF ? '\r\n' : '\n');
    if (text === undefined) {
        void vscode.window.showWarningMessage(vscode.l10n.t('Check the language header and existing key before adding {0}.', input.key));
        return;
    }
    const end = target.positionAt(contents.length);
    if (await view.edit(builder => builder.insert(end, text))) {
        view.revealRange(new vscode.Range(end, end));
    }
}

export async function promptDiagnosticFix(value: unknown): Promise<void> {
    const editor = vscode.window.activeTextEditor;
    if (editor && valid(value)) await apply(value, editor);
}
