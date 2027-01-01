import * as vscode from 'vscode';
import type { LanguageClient } from 'vscode-languageclient/node';
import type { WorkspaceReady, WorkspaceSummary } from './workspaceModel';
import type { ServerSession } from './server/session';
import { WorkspaceOverview } from './workspaceOverview';
import { manageDependencies } from './dependencies';
import { logLevels, setPreference } from './settings';

type Summary = {
    sourceFiles: number;
    validatedFiles: number;
    totalErrors: number;
    totalWarnings: number;
};

const reports = new Map<string, string>();
const changes = new vscode.EventEmitter<vscode.Uri>();

async function showReport(name: string, data: unknown): Promise<void> {
    const uri = vscode.Uri.from({ scheme: 'paradoxcode-report', path: '/' + name + '.json' });
    reports.set(uri.path, JSON.stringify(data, null, 2));
    changes.fire(uri);
    const document = await vscode.workspace.openTextDocument(uri);
    await vscode.window.showTextDocument(document, { preview: true });
}

function inspectSettings(context: vscode.ExtensionContext): Promise<void> {
    const resource = vscode.window.activeTextEditor?.document.uri;
    const config = vscode.workspace.getConfiguration('paradoxcode', resource);
    const properties = context.extension.packageJSON.contributes.configuration.properties;
    return showReport('settings', Object.fromEntries(Object.keys(properties).sort().map(name => {
        const key = name.slice('paradoxcode.'.length);
        const inspection = config.inspect(key);
        const source = inspection?.workspaceFolderValue !== undefined ? 'workspaceFolder'
            : inspection?.workspaceValue !== undefined ? 'workspace'
            : inspection?.globalValue !== undefined ? 'user' : 'default';
        return [name, { value: config.get(key), source }];
    })));
}

async function showStatus(session: ServerSession): Promise<void> {
    const client = session.ready;
    const state = session.status;
    const workspace = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
    const config = vscode.workspace.getConfiguration('paradoxcode');
    const report = {
        workspace, server: state.phase, version: state.version, executable: state.resolution?.command,
        source: state.resolution?.source, problems: state.problems,
        language: config.get('localisation.language'),
        diagnostics: config.get('diagnostics.scope'),
        indexing: config.get('indexing.profile'),
        maxWorkers: config.get('indexing.maxWorkers'),
    };
    if (!client) return showReport('workspace', report);
    const summary = await client.sendRequest<WorkspaceSummary>('pdc/workspaceSummary');
    await showReport('workspace', { ...report, revision: summary.revision, files: summary.fileCounts.total,
        language: summary.language, maxWorkers: summary.maxWorkers, scan: summary.scan,
        roots: summary.roots.map(root => ({ ...root, files: summary.filesByRoot[root.id] ?? 0 })) });
}

async function selectLanguage(): Promise<void> {
    const language = await vscode.window.showInputBox({
        title: vscode.l10n.t('Select Localisation Language'),
        value: vscode.workspace.getConfiguration('paradoxcode').get('localisation.language', 'english'),
        validateInput: value => /^[a-zA-Z0-9_]+$/.test(value.trim()) ? undefined
            : vscode.l10n.t('Enter a language identifier using letters, digits and underscores.'),
    });
    if (language) await setPreference('localisation.language', language.trim().toLowerCase());
}

export function rebuildTargets(workspace: WorkspaceReady, vanillaMode: string) {
    const choices = [{ label: vscode.l10n.t('Current Mod'), value: 'project' }];
    if (workspace.roots.some(root => root.kind === 'dependency')) {
        choices.push({ label: vscode.l10n.t('Dependency Mods'), value: 'dependencies' });
    }
    if (vanillaMode === 'auto' && workspace.vanillaReady) {
        choices.push({ label: vscode.l10n.t('Vanilla'), value: 'vanilla' });
    }
    if (choices.length > 1) choices.push({ label: vscode.l10n.t('All listed sources'), value: 'all' });
    return choices;
}

async function runWorkspaceTask(session: ServerSession, command: string, title: string, onSuccess: () => void): Promise<void> {
    const client = session.ready;
    const workspace = session.status.workspace;
    if (!client || !workspace) {
        void vscode.window.showWarningMessage(vscode.l10n.t('ParadoxCode: the language server is not running.'));
        return;
    }
    const args: string[] = command === 'pdc/validateWorkspace' ? ['publish'] : [];
    if (command === 'pdc/rebuildIndexes') {
        const mode = vscode.workspace.getConfiguration('paradoxcode').get('vanilla.mode', 'auto');
        const choice = await vscode.window.showQuickPick(rebuildTargets(workspace, mode), { title });
        if (!choice || client !== session.ready) return;
        args.push(choice.value);
    }
    await vscode.window.withProgress({ location: vscode.ProgressLocation.Notification, title, cancellable: true },
        async (_, token) => {
            try {
                const result = await client.sendRequest<Summary>('workspace/executeCommand', { command, arguments: args }, token);
                if (token.isCancellationRequested) return;
                onSuccess();
                vscode.window.setStatusBarMessage(command === 'pdc/validateWorkspace'
                    ? vscode.l10n.t('Checked {0} files. {1} errors and {2} warnings.',
                        result.validatedFiles, result.totalErrors, result.totalWarnings)
                    : vscode.l10n.t('{0} complete. {1} indexed files.', title, result.sourceFiles), 6000);
            } catch (error) {
                if (!token.isCancellationRequested) void vscode.window.showErrorMessage(title + ' — ' + String(error));
            }
        });
}

async function chooseGameDirectory(): Promise<void> {
    const selected = await vscode.window.showOpenDialog({
        canSelectFiles: false,
        canSelectFolders: true,
        canSelectMany: false,
        openLabel: vscode.l10n.t('Use EU4 installation for Vanilla data'),
    });
    if (!selected?.[0]) {
        return;
    }
    await setPreference('game.directory', selected[0].fsPath);
}

async function exportDiagnostics(client?: LanguageClient): Promise<void> {
    if (!client) {
        void vscode.window.showWarningMessage(vscode.l10n.t('ParadoxCode: the language server is not running.'));
        return;
    }
    try {
        const active = client;
        const target = await vscode.window.showSaveDialog({
            saveLabel: vscode.l10n.t('Export Diagnostics'),
            filters: { JSON: ['json'] },
            defaultUri: vscode.Uri.file('paradoxcode-diagnostics.json'),
        });
        if (target) {
            await vscode.window.withProgress({
                location: vscode.ProgressLocation.Notification, title: vscode.l10n.t('Export Diagnostics'), cancellable: true,
            }, async (_, token) => {
                const items: unknown[] = [];
                let revision: number | undefined;
                let offset = 0;
                for (;;) {
                    const page = await active.sendRequest<{
                        revision: number; total: number; nextOffset: number | null; items: unknown[];
                    }>('pdc/workspaceDiagnostics', { offset, limit: 128 }, token);
                    if (token.isCancellationRequested) return;
                    revision ??= page.revision;
                    if (page.revision !== revision || (page.nextOffset !== null && page.nextOffset <= offset)) {
                        throw new Error(vscode.l10n.t('Workspace changed during export. Please retry.'));
                    }
                    items.push(...page.items);
                    if (page.nextOffset === null) break;
                    offset = page.nextOffset;
                }
                const report = { revision, total: items.length, items };
                await vscode.workspace.fs.writeFile(target, Buffer.from(JSON.stringify(report, null, 2), 'utf8'));
            });
        }
    } catch (error) {
        if (error instanceof vscode.CancellationError) return;
        const message = error instanceof Error ? error.message : String(error);
        void vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode: could not export diagnostics: {0}', message));
    }
}

interface WorkspaceFormatSummary {
    totalFiles: number;
    formattedFiles: number;
    unchangedFiles: number;
    skippedUnsafeFiles: number;
    skippedLegacyEncodingFiles: number;
    failedFiles: number;
}

async function formatWorkspace(client?: LanguageClient): Promise<void> {
    if (!client) {
        void vscode.window.showWarningMessage(vscode.l10n.t('ParadoxCode: the language server is not running.'));
        return;
    }
    // Saving first closes the gap between dirty editor buffers and disk: the
    // server rewrites the files on disk, and VSCode reloads clean open
    // documents from disk once those files change.
    await vscode.commands.executeCommand('workbench.action.files.saveAll', false);
    try {
        const summary = await client.sendRequest<WorkspaceFormatSummary>('workspace/executeCommand', {
            command: 'pdc/formatWorkspace',
            arguments: [],
        });
        const skipped = summary.skippedUnsafeFiles + summary.skippedLegacyEncodingFiles;
        const parts = [
            vscode.l10n.t('{0} formatted', summary.formattedFiles),
            vscode.l10n.t('{0} already canonical', summary.unchangedFiles),
        ];
        if (skipped > 0) {
            parts.push(vscode.l10n.t('{0} skipped', skipped));
        }
        if (summary.failedFiles > 0) {
            parts.push(vscode.l10n.t('{0} failed', summary.failedFiles));
        }
        void vscode.window.showInformationMessage(
            vscode.l10n.t(
                'ParadoxCode: workspace formatting finished ({0} script files): {1}.',
                summary.totalFiles,
                parts.join(', '),
            ),
        );
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        void vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode: workspace formatting failed: {0}', message));
    }
}

export function registerWorkspaceCommands(context: vscode.ExtensionContext, session: ServerSession, refresh: () => void): void {
    const overview = new WorkspaceOverview(context, session, () => showStatus(session));
    const onSuccess = () => { refresh(); overview.refresh(); };
    context.subscriptions.push(changes, vscode.workspace.registerTextDocumentContentProvider('paradoxcode-report', {
        onDidChange: changes.event,
        provideTextDocumentContent: uri => reports.get(uri.path) ?? '',
    }));
    const register = (id: string, run: () => unknown) =>
        context.subscriptions.push(vscode.commands.registerCommand('paradoxcode.' + id, run));
    register('configuration.open', () => vscode.commands.executeCommand('workbench.action.openSettings', '@ext:' + context.extension.id));
    register('configuration.inspect', () => inspectSettings(context));
    context.subscriptions.push(vscode.commands.registerCommand('paradoxcode.workspace.showStatus',
        (options?: { format?: string }) => options?.format === 'json' ? showStatus(session) : overview.show()));
    register('game.selectDirectory', chooseGameDirectory);
    register('workspace.manageDependencies', manageDependencies);
    register('diagnostics.export', () => exportDiagnostics(session.ready));
    register('workspace.format', () => formatWorkspace(session.ready));
    register('localisation.selectLanguage', selectLanguage);
    register('logging.setLevel', async () => {
        const value = await vscode.window.showQuickPick([...logLevels], { title: vscode.l10n.t('Set Log Level') });
        if (value) await setPreference('logging.level', value);
    });
    register('indexing.refresh', () => runWorkspaceTask(session, 'pdc/reindexWorkspace', vscode.l10n.t('Refresh Indexes'), onSuccess));
    register('indexing.rebuild', () => runWorkspaceTask(session, 'pdc/rebuildIndexes', vscode.l10n.t('Rebuild Indexes'), onSuccess));
    register('diagnostics.validateWorkspace', () => runWorkspaceTask(session, 'pdc/validateWorkspace', vscode.l10n.t('Validate Workspace'), () => overview.refresh()));
}
