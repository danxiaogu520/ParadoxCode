import * as vscode from 'vscode';
import { applyLogging, log } from './debug';
import { migrateSettings } from './settingsMigration';
import { activateTransparentLocalisation } from './localisation/transparent';
import { localisationColours } from './localisation/colours';
import { activateScriptEncodingWarning } from './encoding';
import { registerModdingGuide } from './guide';
import { registerWorkspaceCommands } from './workspaceCommands';
import { registerEditorCommands } from './editorCommands';
import { ServerSession } from './server/session';
import { chooseServerPath } from './server/selection';
import { PreviewManager } from './preview/manager';
import { AssetWatchers, invalidateAssets } from './assets/workspace';
import { MissionIconPickerPanel } from './picker/panel';
import { SearchPanel } from './search';
import { LoadedFilesProvider } from './explorer';

export { relativeDiagnosticPath } from './middleware';

let session: ServerSession | undefined;

export async function activate(context: vscode.ExtensionContext): Promise<void> {
    await migrateSettings(context, log);
    applyLogging();
    context.subscriptions.push(log, localisationColours(vscode));

    // Decoded tabs and documentation remain available during server startup and recovery.
    void activateTransparentLocalisation(context, log);
    activateScriptEncodingWarning(context);
    registerModdingGuide(context);

    const server = session = new ServerSession(context);
    const previews = new PreviewManager(context.extensionUri, () => server.client);
    const search = new SearchPanel(context.extensionUri, () => server.client, () => !!server.ready);
    const files = new LoadedFilesProvider();
    const refreshPreviews = (catalogChanged = true) => {
        if (catalogChanged) void MissionIconPickerPanel.postCatalog();
        if (vscode.workspace.getConfiguration('paradoxcode.preview').get('refreshMode') !== 'manual') void previews.refresh();
    };
    const assets = new AssetWatchers(refreshPreviews);
    const refresh = () => {
        invalidateAssets();
        void files.refresh();
        search.refresh();
        refreshPreviews();
    };
    context.subscriptions.push(previews, search, files, assets,
        server.onDidChange(status => {
            const rootsChanged = assets.update(status.workspace?.roots);
            files.setClient(server.ready, status.workspace?.roots);
            if (status.workspace) {
                search.refresh();
                refreshPreviews(rootsChanged);
            } else if (rootsChanged) {
                void MissionIconPickerPanel.postCatalog();
            }
        }),
        vscode.workspace.onDidChangeConfiguration(event => {
            if (event.affectsConfiguration('paradoxcode.preview')) void previews.refresh();
        }),
        vscode.commands.registerCommand('paradoxcode.workspace.search', () => search.show()),
        vscode.commands.registerCommand('paradoxcode.logging.open', () => log.show(true)),
        vscode.commands.registerCommand('paradoxcode.server.select', () => chooseServerPath(context)),
        vscode.commands.registerCommand('paradoxcode.server.install', () => server.install()),
        vscode.commands.registerCommand('paradoxcode.server.restart', () => server.restart()),
    );
    registerEditorCommands(context, previews);
    registerWorkspaceCommands(context, server, refresh);
    void server.restart();
}

export async function deactivate(): Promise<void> {
    await session?.stop();
    session = undefined;
}
