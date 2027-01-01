import * as vscode from 'vscode';
import { setPreference } from '../settings';
import { bundledServerPath } from './path';
import { installOptions, type ServerResolution } from './resolution';
import { installServerRelease } from './installer';

export function hasCustomServer(): boolean {
    return !!vscode.workspace.getConfiguration('paradoxcode').get<string>('server.path')?.trim();
}

export function defaultServerLabel(context: vscode.ExtensionContext): string {
    return bundledServerPath(context.extensionPath)
        ? vscode.l10n.t('Use Bundled Server') : vscode.l10n.t('Use Automatic Server Selection');
}

export async function restoreServer(): Promise<void> {
    const config = vscode.workspace.getConfiguration('paradoxcode');
    const source = config.inspect<string>('server.path');
    const workspace = source?.workspaceValue !== undefined;
    // A global override must not take over after resetting only this workspace.
    await config.update('server.path', workspace && source?.globalValue ? '' : undefined,
        workspace ? vscode.ConfigurationTarget.Workspace : vscode.ConfigurationTarget.Global);
}

export async function installServer(context: vscode.ExtensionContext, automatic: boolean): Promise<ServerResolution> {
    const options = installOptions(context);
    const command = await vscode.window.withProgress(
        {
            location: automatic ? vscode.ProgressLocation.Window : vscode.ProgressLocation.Notification,
            title: vscode.l10n.t('ParadoxCode: installing pdc'),
            cancellable: false,
        },
        (progress) => installServerRelease(context, options, progress),
    );
    return { command, source: 'cache', missingOnPath: false };
}

export async function chooseServerPath(context: vscode.ExtensionContext): Promise<void> {
    if (hasCustomServer()) {
        const action = await vscode.window.showQuickPick([
            { label: defaultServerLabel(context), reset: true },
            { label: vscode.l10n.t('Select binary'), reset: false },
        ], { title: vscode.l10n.t('Select Language Server') });
        if (!action) return;
        if (action.reset) return restoreServer();
    }
    const selected = await vscode.window.showOpenDialog({
        canSelectFiles: true,
        canSelectFolders: false,
        canSelectMany: false,
        openLabel: vscode.l10n.t('Use pdc'),
        filters: process.platform === 'win32'
            ? { [vscode.l10n.t('Executable')]: ['exe', 'com', 'cmd', 'bat'] }
            : undefined,
    });
    if (!selected?.[0]) {
        return;
    }
    await setPreference('server.path', selected[0].fsPath);
}
