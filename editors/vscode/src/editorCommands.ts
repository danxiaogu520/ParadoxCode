import * as vscode from 'vscode';
import { previewKind, type PreviewManager } from './preview/manager';
import { MissionIconPickerPanel } from './picker/panel';
import { openTextDocumentForNavigation } from './localisation/transparent';
import { OPEN_HOVER_LOCALISATION, openHoverLocalisation } from './middleware';
import { promptDiagnosticFix } from './diagnostics';
import { parsePreviewTarget } from './preview/event';
import { FOLLOWUP_COMPLETION_TRIGGER_COMMAND } from './completion';

function updatePreviewContext(document: vscode.TextDocument | undefined): void {
    const kind = previewKind(document);
    void vscode.commands.executeCommand('setContext', 'paradoxcodeMissionFile', kind === 'mission');
    void vscode.commands.executeCommand('setContext', 'paradoxcodePreviewFile', !!kind);
}

function completionDocumentUri(argument: unknown): string | undefined {
    if (!argument || typeof argument !== 'object' || !('uri' in argument)) {
        return undefined;
    }
    const uri = (argument as { uri?: unknown }).uri;
    return typeof uri === 'string' ? uri : undefined;
}

/**
 * Requests a follow-up list after an assignment or block inserted by a completion has reached the
 * editor document. The timer yields once so the language client's didChange notification is sent
 * before the follow-up completion request observes the new text.
 */
function triggerFollowupCompletion(argument?: unknown): void {
    const expectedUri = completionDocumentUri(argument);
    setTimeout(() => {
        const editor = vscode.window.activeTextEditor;
        if (!editor || (expectedUri && editor.document.uri.toString() !== expectedUri)) {
            return;
        }
        void vscode.commands.executeCommand('editor.action.triggerSuggest');
    }, 0);
}

export function registerEditorCommands(context: vscode.ExtensionContext, previews: PreviewManager): void {
    updatePreviewContext(vscode.window.activeTextEditor?.document);
    context.subscriptions.push(
        vscode.window.onDidChangeActiveTextEditor(editor => updatePreviewContext(editor?.document)),
        vscode.commands.registerCommand(FOLLOWUP_COMPLETION_TRIGGER_COMMAND, triggerFollowupCompletion),
        vscode.commands.registerCommand('paradoxcode.preview.open', (input?: { kind?: string }) => {
            const kind = input?.kind;
            return previews.show(kind === 'gui' || kind === 'mission' || kind === 'event' ? kind : undefined);
        }),
        vscode.commands.registerCommand('paradoxcode.preview.refresh', () => previews.refresh()),
        vscode.commands.registerCommand(OPEN_HOVER_LOCALISATION, openHoverLocalisation),
        vscode.commands.registerCommand('paradoxcode.previewEvent', async (value: unknown) => {
            const target = parsePreviewTarget(value);
            if (target?.kind === 'event') await previews.show('event', target);
        }),
        vscode.commands.registerCommand('paradoxcode.locateMission', async (value: unknown) => {
            const target = parsePreviewTarget(value);
            if (target?.kind !== 'mission') return;
            const document = await openTextDocumentForNavigation(vscode.Uri.parse(target.location.uri), { preview: true, preserveFocus: false });
            await vscode.window.showTextDocument(document, { preview: true, preserveFocus: false });
            await previews.show('mission', target);
        }),
        vscode.commands.registerCommand('paradoxcode.promptDiagnosticFix', promptDiagnosticFix),
        vscode.commands.registerCommand('paradoxcode.diagnostics.fixAll', () =>
            vscode.commands.executeCommand('editor.action.codeAction', {
                kind: 'source.fixAll.paradoxcode', apply: 'ifSingle',
            })),
        vscode.commands.registerCommand('paradoxcode.preview.pickMissionIcon', () => {
            void MissionIconPickerPanel.show(context.extensionUri);
        }),
        { dispose: () => MissionIconPickerPanel.dispose() },
    );
}
