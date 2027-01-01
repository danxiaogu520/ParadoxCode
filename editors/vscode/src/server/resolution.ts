import * as vscode from 'vscode';
import * as path from 'node:path';
import { DEFAULT_SERVER_REPOSITORY, defaultInstallDirectory, cachedServerPath } from './installer';
import { bundledServerPath, findExecutableOnPath } from './path';

export interface ServerResolution {
    command: string;
    source: 'custom' | 'bundled' | 'cache' | 'path';
    missingOnPath: boolean;
}

export function installOptions(context: vscode.ExtensionContext) {
    const config = vscode.workspace.getConfiguration('paradoxcode');
    const packageVersion = context.extension.packageJSON.version;
    if (typeof packageVersion !== 'string' || !/^[0-9A-Za-z][0-9A-Za-z.+-]*$/.test(packageVersion)) {
        throw new Error(vscode.l10n.t('The ParadoxCode extension manifest has an invalid version.'));
    }
    return {
        version: packageVersion,
        repository: DEFAULT_SERVER_REPOSITORY,
        installDirectory: config.get<string>('server.installDirectory', '') || defaultInstallDirectory(context),
    };
}

/** Resolves the ParadoxCode server binary. Explicit user/workspace configuration always wins over the
 * optional downloaded cache and PATH fallback. */
export function resolveServerCommand(context: vscode.ExtensionContext): ServerResolution {
    const configuration = vscode.workspace.getConfiguration('paradoxcode');
    const configuredPath = configuration.get<string>('server.path', '').trim();
    if (configuredPath) {
        const base = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
        const command = path.isAbsolute(configuredPath) ? configuredPath
            : base && /[\\/]/.test(configuredPath) ? path.resolve(base, configuredPath)
            : findExecutableOnPath(configuredPath) ?? configuredPath;
        return {
            command,
            source: 'custom',
            missingOnPath: false,
        };
    }
    const bundled = bundledServerPath(context.extensionPath);
    if (bundled) {
        return { command: bundled, source: 'bundled', missingOnPath: false };
    }
    const options = installOptions(context);
    const cached = cachedServerPath(context, options);
    if (cached) {
        return {
            command: cached,
            source: 'cache',
            missingOnPath: false,
        };
    }
    const executable = findExecutableOnPath('paradoxcode');
    return { command: executable ?? 'paradoxcode', source: 'path', missingOnPath: !executable };
}
