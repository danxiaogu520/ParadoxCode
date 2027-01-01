import * as vscode from 'vscode';

export const EU4_LANGUAGE_ID = 'eu4';
export const LOCALISATION_LANGUAGE_ID = 'localisation';

// VS Code owns the defaults. Only translate names at the editor/LSP boundary.
// A live change sends just its changed fields, including defaults on reset.
const live = {
    'diagnostics.scope': 'diagnosticsScope',
    'diagnostics.rules': 'diagnosticRules',
    'diagnostics.excludeFiles': 'diagnosticExcludeFiles',
    'indexing.reindexIntervalMinutes': 'backgroundReindexIntervalMinutes',
    'indexing.reindexIdleSeconds': 'backgroundReindexIdleSeconds',
    'workspace.excludeFiles': 'ignoreFilePatterns',
    'workspace.excludeDirectories': 'ignoreDirectories',
    'completion.sourceLayers': 'completionSourceLayers',
    'indexing.profile': 'performanceProfile',
    'indexing.maxWorkers': 'maxWorkers',
} as const;
const roots = {
    'workspace.modDirectory': 'modDirectory',
    'workspace.modDescriptor': 'modDescriptor',
    'workspace.dependencies': 'dependencies',
    'vanilla.indexPath': 'vanillaIndexCache',
    'game.directory': 'gameDirectory',
    'vanilla.mode': 'vanillaMode',
} as const;

export function requiresRestart(event: vscode.ConfigurationChangeEvent): boolean {
    return ['server.path', ...Object.keys(roots)].some(key => event.affectsConfiguration('paradoxcode.' + key));
}

export function readLiveSettings(event?: vscode.ConfigurationChangeEvent): Record<string, unknown> {
    const config = vscode.workspace.getConfiguration('paradoxcode');
    const options: Record<string, unknown> = {};
    for (const [key, name] of Object.entries(live)) {
        if (!event || event.affectsConfiguration('paradoxcode.' + key)) options[name] = config.get(key);
    }
    return options;
}

export function readInitializationOptions(): Record<string, unknown> {
    const config = vscode.workspace.getConfiguration('paradoxcode');
    // The VS Code client manages YML only.
    const options: Record<string, unknown> = {
        transparentScriptGlobs: [], localisationLanguage: config.get('localisation.language'), ...readLiveSettings(),
    };
    for (const [key, name] of Object.entries(roots)) {
        const value = config.get(key);
        if (value !== undefined && value !== '') options[name] = value;
    }
    return options;
}

export const logLevels = ['off', 'error', 'warn', 'info', 'debug', 'trace'] as const;
export function logLevel(): typeof logLevels[number] {
    return vscode.workspace.getConfiguration('paradoxcode').get<typeof logLevels[number]>('logging.level', 'info');
}

export async function setPreference(key: string, value: string): Promise<void> {
    const config = vscode.workspace.getConfiguration('paradoxcode');
    const target = config.inspect(key)?.workspaceValue !== undefined
        ? vscode.ConfigurationTarget.Workspace : vscode.ConfigurationTarget.Global;
    await config.update(key, value, target);
}
