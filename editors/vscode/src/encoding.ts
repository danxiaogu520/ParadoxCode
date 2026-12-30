import { basename } from 'node:path';
import * as vscode from 'vscode';

// Capture the location before the user switches editors or closes the file.
async function showEncodingWarning(name: string, line: number): Promise<void> {
    const details = vscode.l10n.t('View Details');
    const choice = await vscode.window.showWarningMessage(
        vscode.l10n.t('Unsupported encoding detected in {0}. Do not edit or save this file.', name),
        details,
    );
    if (choice !== details) return;

    const detail = [
        [
            vscode.l10n.t('What happened?'),
            vscode.l10n.t('ParadoxCode cannot safely process this text. Do not edit or save this file in VS Code. Even '
                + 'if you only edit other parts of the file, saving or Auto Save could overwrite the original '
                + 'text with garbled characters and permanently erase it.'),
        ],
        [
            vscode.l10n.t('Why does this happen?'),
            vscode.l10n.t('For example, some TXT files exported by ParaTranz or similar tools use a special EU4DLL '
                + 'encoding for Chinese text. When VS Code reads them as UTF-8, different characters may '
                + 'appear as the same symbol. Undo cannot recover text that the editor could not read.'),
        ],
        [
            vscode.l10n.t('What should I do?'),
            vscode.l10n.t('1. Pause Auto Save and copy any unsaved edits to a new file. If you have the original '
                + 'Chinese source, edit that instead.\n'
                + '2. If you know which tool encoded the file, use it to decode a copy first. Check the '
                + 'result, then edit the decoded copy in ParadoxCode. Always decode before editing. Saving as '
                + 'UTF-8 cannot replace decoding.\n'
                + '3. If you already overwrote the original, try restoring it from a backup or version '
                + 'history.'),
        ],
        [
            vscode.l10n.t('Can ParadoxCode fix this?'),
            vscode.l10n.t('Not yet. ParadoxCode cannot reliably reconstruct the original text from what the editor '
                + 'displays. It does not intercept saves. We are exploring safer ways to handle these files.'),
        ],
    ].map(section => section.join('\n')).join('\n\n');

    await vscode.window.showWarningMessage(
        vscode.l10n.t('Unsupported encoding detected on line {1} of {0}.', name, line),
        { modal: true, detail },
        { title: vscode.l10n.t('Got It'), isCloseAffordance: true },
    );
}

function unsupportedMarkerLine(document: vscode.TextDocument): number | undefined {
    const marker = vscode.languages.getDiagnostics(document.uri).find(diagnostic => {
        const code = typeof diagnostic.code === 'object' ? diagnostic.code.value : diagnostic.code;
        // Also recognize older servers. Ignore stale ranges after a reload.
        return diagnostic.source === 'ide'
            && (code === 'UnsupportedScriptEncoding' || code === 'LocalisationBrokenEscapeSequence')
            && /^[\u0010-\u0013]$/.test(document.getText(diagnostic.range));
    });
    return marker?.range.start.line;
}

/** Inspect the visible text only. TXT always stays in VS Code's native editor. */
export function activateScriptEncodingWarning(context: vscode.ExtensionContext): void {
    const warned = new WeakSet<vscode.TextDocument>();
    const scanned = new WeakMap<vscode.TextDocument, { version: number; markers: boolean }>();

    function inspect(): void {
        const document = vscode.window.activeTextEditor?.document;
        if (!document || document.isClosed || document.uri.scheme !== 'file'
            || !/\.txt$/i.test(document.uri.fsPath) || warned.has(document)) return;

        // Check the visible text immediately, even before the server starts.
        // During edits only an inserted signal invalidates the cached scan.
        let scan = scanned.get(document);
        let line: number | undefined;
        if (!scan || (!document.isDirty && scan.version !== document.version)) {
            const text = document.getText();
            const replacement = text.indexOf('\uFFFD');
            if (replacement >= 0) line = document.positionAt(replacement).line;
            scan = { version: document.version, markers: /[\u0010-\u0013]/.test(text) };
            scanned.set(document, scan);
        }
        if (line === undefined && scan.markers) line = unsupportedMarkerLine(document);
        if (line === undefined) return;
        warned.add(document);
        void showEncodingWarning(basename(document.uri.fsPath), line + 1);
    }

    context.subscriptions.push(
        vscode.window.onDidChangeActiveTextEditor(inspect),
        vscode.workspace.onDidOpenTextDocument(document => {
            if (document === vscode.window.activeTextEditor?.document) inspect();
        }),
        vscode.workspace.onDidChangeTextDocument(({ document, contentChanges }) => {
            if (document.isDirty) {
                // A paste can introduce the first marker or replacement character.
                // Invalidate a hidden document too, but wait until it is shown.
                if (!scanned.has(document) || warned.has(document)
                    || !contentChanges.some(change => /[\u0010-\u0013\uFFFD]/.test(change.text))) return;
                scanned.delete(document);
            }
            if (document === vscode.window.activeTextEditor?.document) inspect();
        }),
        vscode.languages.onDidChangeDiagnostics(({ uris }) => {
            const active = vscode.window.activeTextEditor?.document.uri.toString();
            if (active && uris.some(uri => uri.toString() === active)) inspect();
        }),
    );
    inspect();
}
