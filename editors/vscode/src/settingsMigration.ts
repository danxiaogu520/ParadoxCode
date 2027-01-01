// Temporary upgrade step. Remove this module and its activation hook after the transition release.
import * as vscode from 'vscode';

const renames = {
    serverPath: 'server.path',
    serverInstallDirectory: 'server.installDirectory',
    modDirectory: 'workspace.modDirectory',
    modDescriptor: 'workspace.modDescriptor',
    dependencies: 'workspace.dependencies',
    gameDirectory: 'game.directory',
    vanillaIndexCache: 'vanilla.indexPath',
    ignoreDirectories: 'workspace.excludeDirectories',
    ignoreFilePatterns: 'workspace.excludeFiles',
    diagnosticIgnoreFiles: 'diagnostics.excludeFiles',
    'performance.profile': 'indexing.profile',
    backgroundReindexIntervalMinutes: 'indexing.reindexIntervalMinutes',
    backgroundReindexIdleSeconds: 'indexing.reindexIdleSeconds',
    'debug.logFile': 'logging.file',
};

type Read = (key: string) => unknown;
type Rule = readonly [destination: string, convert: (read: Read) => unknown];
const rules: Rule[] = [
    ...Object.entries(renames).map(([from, to]): Rule => [to, read => read(from)]),
    ['diagnostics.scope', read => {
        const wide = read('workspaceWideDiagnostics');
        return typeof wide === 'boolean' ? (wide ? 'workspace' : 'openFiles') : undefined;
    }],
    ['localisation.language', read => {
        const languages = read('localisation.preferredLanguages');
        if (!Array.isArray(languages)) return undefined;
        if (!languages.length) return 'english';
        return typeof languages[0] === 'string' ? languages[0].trim().toLowerCase() : undefined;
    }],
    ['logging.level', read => {
        const debug = read('debug.enable');
        const counts = read('diagnosticLogging');
        if (debug === true) return 'trace';
        if (counts === true) return 'debug';
        return debug === false || counts === false ? 'info' : undefined;
    }],
    ['localisation.encodingMode', read => {
        const transparent = read('localisation.transparentEncoding');
        if (transparent === false || read('localisation.autoOpen') === 'off') return 'manual';
        return transparent === true ? 'automatic' : undefined;
    }],
];

// Copy only explicit values at their original scope. Keeping the legacy keys intact also
// leaves a rollback path for shared settings.json files opened by an older extension.
export async function migrateSettings(context: vscode.ExtensionContext, log: vscode.LogOutputChannel): Promise<void> {
    const configuration = context.extension.packageJSON.contributes.configuration;
    const sections = Array.isArray(configuration) ? configuration : [configuration];
    const properties: Record<string, { scope?: string }> = Object.assign({},
        ...sections.map(section => section.properties));
    const setting = (key: string) => properties['paradoxcode.' + key];
    // Require the complete destination schema before writing any settings.
    if (setting('localisation.transparentEncoding') || !rules.every(([key]) => setting(key))) return;

    function supportsTarget(key: string, target: vscode.ConfigurationTarget): boolean {
        const scope = setting(key).scope ?? 'window';
        if (target === vscode.ConfigurationTarget.Global) return true;
        if (scope === 'machine' || scope === 'application') return false;
        // VS Code still exposes unregistered legacy keys through inspect(), even
        // when the destination cannot be written at this scope. Never promote
        // one folder's settings to the whole window.
        return target === vscode.ConfigurationTarget.Workspace ||
            scope === 'resource' || scope === 'language-overridable' || scope === 'machine-overridable';
    }

    const failures = new Set<string>();
    async function migrateScope(
        state: vscode.Memento, target: vscode.ConfigurationTarget,
        field: 'globalValue' | 'workspaceValue' | 'workspaceFolderValue', folder?: vscode.Uri,
    ): Promise<void> {
        const marker = 'settingsMigration.v1.' + (folder?.toString() ?? field);
        const done = new Set(state.get<string[]>(marker, []));
        const before = done.size;
        const read: Read = key => vscode.workspace.getConfiguration('paradoxcode', folder).inspect(key)?.[field];
        for (const [key, convert] of rules) {
            if (done.has(key) || !supportsTarget(key, target)) continue;
            try {
                const value = convert(read);
                if (value !== undefined && read(key) === undefined) {
                    await vscode.workspace.getConfiguration('paradoxcode', folder).update(key, value, target);
                }
                // Absence and an explicit new value are both final for this scope.
                done.add(key);
            } catch (error) {
                failures.add(key);
                log.warn(`Migration failed for ${field} paradoxcode.${key}: ${error}`);
            }
        }
        if (done.size !== before) await state.update(marker, [...done]);
    }

    try {
        await migrateScope(context.globalState, vscode.ConfigurationTarget.Global, 'globalValue');
        if (vscode.workspace.workspaceFile || vscode.workspace.workspaceFolders?.length) {
            await migrateScope(context.workspaceState, vscode.ConfigurationTarget.Workspace, 'workspaceValue');
        }
        // In single-folder windows VS Code exposes .vscode/settings.json as workspaceValue.
        if (vscode.workspace.workspaceFile) {
            for (const folder of vscode.workspace.workspaceFolders ?? []) {
                await migrateScope(context.workspaceState, vscode.ConfigurationTarget.WorkspaceFolder,
                    'workspaceFolderValue', folder.uri);
            }
        }
    } catch (error) {
        log.warn(`Could not persist settings migration progress: ${error}`);
        failures.add('ParadoxCode');
    }
    if (failures.size) {
        void vscode.window.showWarningMessage(vscode.l10n.t(
            'ParadoxCode could not migrate these settings and will retry on next activation: {0}',
            [...failures].join(', '),
        ));
    }
}
