import * as vscode from 'vscode';

export const EU4_LANGUAGE_ID = 'eu4';
export const LOCALISATION_LANGUAGE_ID = 'localisation';
export const SERVER_SETTING_KEYS = [
    'serverPath',
    'modDirectory',
    'modDescriptor',
    'vanillaIndexCache',
    'dependencies',
    'gameDirectory',
    'workspaceWideDiagnostics',
    'backgroundReindexIntervalMinutes',
    'backgroundReindexIdleSeconds',
    'ignoreFilePatterns',
    'ignoreDirectories',
    'diagnosticIgnoreCodes',
    'vanilla.mode',
    'diagnostics.severityOverrides',
    'localisation.preferredLanguages',
    'completion.sourceLayers',
    'performance.profile',
    'server.installPolicy',
    'serverInstallDirectory',
] as const;

/** Maps VS Code's `paradoxcode.*` settings onto server initialization options. */
export function readInitializationOptions(): Record<string, unknown> {
    const config = vscode.workspace.getConfiguration('paradoxcode');
    // Other LSP clients can request script conversion. This client only manages YML.
    const options: Record<string, unknown> = { transparentScriptGlobs: [] };
    for (const key of [
        'modDirectory',
        'modDescriptor',
        'vanillaIndexCache',
        'dependencies',
        'gameDirectory',
    ] as const) {
        const value = config.get<unknown>(key);
        if (
            value !== undefined
            && value !== ''
            && (key !== 'dependencies' || isConfigurationExplicitlySet(config, key))
        ) {
            options[key] = value;
        }
    }
    const ignoredCodes = config.get<unknown>('diagnosticIgnoreCodes');
    if (
        Array.isArray(ignoredCodes)
        && (ignoredCodes.length > 0 || isConfigurationExplicitlySet(config, 'diagnosticIgnoreCodes'))
    ) {
        options.ignoredErrorCodes = ignoredCodes;
    }
    // Forwarded unconditionally: the setting's declared default (false) must reach the
    // server even when the user never touched it, otherwise the server-side default
    // (workspace-wide diagnostics on) would silently win.
    options.workspaceWideDiagnostics = config.get<boolean>('workspaceWideDiagnostics', false);
    const mappedSettings: ReadonlyArray<readonly [string, string]> = [
        ['backgroundReindexIntervalMinutes', 'backgroundReindexIntervalMinutes'],
        ['backgroundReindexIdleSeconds', 'backgroundReindexIdleSeconds'],
        ['ignoreFilePatterns', 'ignoreFilePatterns'],
        ['ignoreDirectories', 'ignoreDirectories'],
        ['vanilla.mode', 'vanillaMode'],
        ['diagnostics.severityOverrides', 'diagnosticSeverityOverrides'],
        ['localisation.preferredLanguages', 'preferredLocalisationLanguages'],
        ['completion.sourceLayers', 'completionSourceLayers'],
        ['performance.profile', 'performanceProfile'],
    ];
    for (const [setting, wireKey] of mappedSettings) {
        const value = config.get<unknown>(setting);
        const inspection = config.inspect<unknown>(setting);
        const explicitlyConfigured = inspection !== undefined && [
            inspection.globalValue,
            inspection.workspaceValue,
            inspection.workspaceFolderValue,
            inspection.globalLanguageValue,
            inspection.workspaceLanguageValue,
            inspection.workspaceFolderLanguageValue,
        ].some((candidate) => candidate !== undefined);
        if (explicitlyConfigured && value !== undefined) {
            options[wireKey] = value;
        }
    }
    return options;
}

function isConfigurationExplicitlySet(
    config: vscode.WorkspaceConfiguration,
    key: string,
): boolean {
    const inspection = config.inspect<unknown>(key);
    return inspection !== undefined && [
        inspection.globalValue,
        inspection.workspaceValue,
        inspection.workspaceFolderValue,
        inspection.globalLanguageValue,
        inspection.workspaceLanguageValue,
        inspection.workspaceFolderLanguageValue,
    ].some((candidate) => candidate !== undefined);
}
