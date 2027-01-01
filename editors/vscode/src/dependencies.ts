import * as vscode from 'vscode';
import * as path from 'path';

interface DependencySetting {
    id: string;
    path: string;
    index?: string;
    descriptor?: string;
}

const DEPENDENCY_ID_PATTERN = /^[A-Za-z0-9][A-Za-z0-9_.-]*$/;

function dependencySettings(): DependencySetting[] {
    const raw = vscode.workspace
        .getConfiguration('paradoxcode')
        .get<unknown>('workspace.dependencies', []);
    if (!Array.isArray(raw)) {
        throw new Error(vscode.l10n.t('paradoxcode.workspace.dependencies must be an array'));
    }
    const dependencies: DependencySetting[] = [];
    for (const [index, value] of raw.entries()) {
        if (
            typeof value !== 'object'
            || value === null
            || typeof (value as { id?: unknown }).id !== 'string'
            || typeof (value as { path?: unknown }).path !== 'string'
        ) {
            throw new Error(vscode.l10n.t('paradoxcode.workspace.dependencies[{0}] must contain string id and path', index));
        }
        const id = (value as { id: string }).id.trim();
        const dependencyPath = (value as { path: string }).path.trim();
        const configuredIndex = (value as { index?: unknown }).index;
        if (!id || !dependencyPath) {
            throw new Error(vscode.l10n.t('paradoxcode.workspace.dependencies[{0}] must contain non-empty id and path', index));
        }
        if (!DEPENDENCY_ID_PATTERN.test(id)) {
            throw new Error(vscode.l10n.t('paradoxcode.workspace.dependencies[{0}] has invalid id "{1}"', index, id));
        }
        if (configuredIndex !== undefined && typeof configuredIndex !== 'string') {
            throw new Error(vscode.l10n.t('paradoxcode.workspace.dependencies[{0}].index must be a string', index));
        }
        const entry: DependencySetting = { id, path: dependencyPath };
        const descriptor = (value as { descriptor?: unknown }).descriptor;
        if (typeof descriptor === 'string' && descriptor.trim()) {
            entry.descriptor = descriptor.trim();
        }
        if (typeof configuredIndex === 'string' && configuredIndex.trim()) {
            entry.index = configuredIndex.trim();
        }
        dependencies.push(entry);
    }
    return dependencies;
}

function portableWorkspacePath(workspaceRoot: string, filePath: string): string {
    const relative = path.relative(workspaceRoot, filePath);
    if (!relative) {
        return '.';
    }
    // A different Windows drive cannot be represented as a relative path. Keep the absolute
    // path in that case; same-drive paths remain portable across machines with the workspace.
    return path.isAbsolute(relative) ? filePath : relative.split(path.sep).join('/');
}

function suggestedDependencyId(filePath: string): string {
    const suggested = path.basename(filePath)
        .replace(/[^A-Za-z0-9_.-]+/g, '-')
        .replace(/^[.-]+|[.-]+$/g, '');
    return suggested || 'dependency';
}

function workspaceConfigurationTarget(): vscode.WorkspaceFolder | undefined {
    return vscode.workspace.workspaceFolders?.[0];
}

export async function openDependencySettings(): Promise<void> {
    await vscode.commands.executeCommand(
        'workbench.action.openSettings',
        '@id:paradoxcode.workspace.dependencies',
    );
}

export async function addDependency(): Promise<void> {
    const workspaceFolder = workspaceConfigurationTarget();
    if (!workspaceFolder) {
        void vscode.window.showWarningMessage(
            vscode.l10n.t('ParadoxCode: open a workspace before adding a dependency.'),
        );
        return;
    }
    const selected = await vscode.window.showOpenDialog({
        canSelectFiles: false,
        canSelectFolders: true,
        canSelectMany: false,
        openLabel: vscode.l10n.t('Use Dependency Mod'),
        title: vscode.l10n.t('Choose a dependency Mod directory'),
    });
    if (!selected?.[0]) {
        return;
    }
    try {
        const stat = await vscode.workspace.fs.stat(selected[0]);
        if ((stat.type & vscode.FileType.Directory) === 0) {
            void vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode: the dependency path must be a directory.'));
            return;
        }
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        void vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode: could not read dependency directory: {0}', message));
        return;
    }

    let dependencies: DependencySetting[];
    try {
        dependencies = dependencySettings();
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        void vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode: {0}', message));
        return;
    }
    const id = await vscode.window.showInputBox({
        title: vscode.l10n.t('Name the dependency'),
        prompt: vscode.l10n.t('Use a stable id; dependencies are ordered from lowest to highest priority.'),
        value: suggestedDependencyId(selected[0].fsPath),
        validateInput: (value) => {
            const normalized = value.trim();
            if (!normalized) {
                return vscode.l10n.t('Dependency id must not be empty.');
            }
            if (!DEPENDENCY_ID_PATTERN.test(normalized)) {
                return vscode.l10n.t('Use letters, numbers, dots, hyphens, or underscores.');
            }
            if (dependencies.some((dependency) => dependency.id.toLowerCase() === normalized.toLowerCase())) {
                return vscode.l10n.t('A dependency named {0} already exists.', normalized);
            }
            return undefined;
        },
    });
    if (!id) {
        return;
    }

    const cacheChoice = await vscode.window.showQuickPick([
        {
            label: vscode.l10n.t('Persistent index cache (recommended)'),
            description: vscode.l10n.t('Loads a .pdcindex and re-checks only the files that changed.'),
            detail: vscode.l10n.t('Pros: fast startup even for large mods. Cons: changes made while the server runs are picked up only after Refresh Indexes.'),
            value: 'index',
        },
        {
            label: vscode.l10n.t('Live scan'),
            description: vscode.l10n.t('Scans the directory on every start and keeps watching it.'),
            detail: vscode.l10n.t('Pros: dependency changes are picked up automatically. Cons: large mods slow down startup and can cause lag.'),
            value: 'live',
        },
    ], {
        title: vscode.l10n.t('How should ParadoxCode load this dependency?'),
        placeHolder: vscode.l10n.t('Choose a loading strategy'),
    });
    if (!cacheChoice) {
        return;
    }

    const workspaceRoot = workspaceFolder.uri.fsPath;
    const entry: DependencySetting = {
        id: id.trim(),
        path: portableWorkspacePath(workspaceRoot, selected[0].fsPath),
    };
    if (cacheChoice.value === 'index') {
        const defaultIndex = vscode.Uri.file(
            path.join(workspaceRoot, '.pdc', 'indexes', `${entry.id}.pdcindex`),
        );
        const index = await vscode.window.showSaveDialog({
            defaultUri: defaultIndex,
            filters: { [vscode.l10n.t('ParadoxCode index')]: ['pdcindex'] },
            saveLabel: vscode.l10n.t('Use Index Path'),
            title: vscode.l10n.t('Choose the dependency index cache path'),
        });
        if (!index) {
            return;
        }
        entry.index = portableWorkspacePath(workspaceRoot, index.fsPath);
    }

    dependencies.push(entry);
    try {
        await vscode.workspace.getConfiguration('paradoxcode').update(
            'workspace.dependencies',
            dependencies,
            vscode.ConfigurationTarget.Workspace,
        );
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        void vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode: could not save dependency: {0}', message));
        return;
    }
    const action = await vscode.window.showInformationMessage(
        vscode.l10n.t('ParadoxCode: added dependency {0} at the end of the priority list.', entry.id),
        vscode.l10n.t('Open Dependencies Settings'),
    );
    if (action) {
        await openDependencySettings();
    }
}

export async function manageDependencies(): Promise<void> {
    const root = workspaceConfigurationTarget()?.uri.fsPath;
    if (!root) return;
    const dependencies = dependencySettings();
    const choice = await vscode.window.showQuickPick([
        { label: vscode.l10n.t('$(add) Add Dependency'), index: -1 },
        { label: vscode.l10n.t('$(gear) Open Dependency Settings'), index: -2 },
        ...dependencies.map((entry, index) => ({
            label: entry.id, description: entry.path, detail: entry.index ?? vscode.l10n.t('Live scan'), index,
        })),
    ], { title: vscode.l10n.t('Manage Dependencies (lowest to highest priority)') });
    if (!choice) return;
    const i = choice.index;
    if (i === -1) return addDependency();
    if (i === -2) return openDependencySettings();
    const entry = dependencies[i];
    const original = JSON.stringify(dependencies);
    const action = await vscode.window.showQuickPick([
        ...(i + 1 < dependencies.length ? [{ label: vscode.l10n.t('Increase Priority'), id: 'up' }] : []),
        ...(i > 0 ? [{ label: vscode.l10n.t('Decrease Priority'), id: 'down' }] : []),
        { label: vscode.l10n.t('Change Mod Directory'), id: 'path' },
        { label: vscode.l10n.t('Choose Descriptor'), id: 'descriptor' },
        ...(entry.descriptor ? [{ label: vscode.l10n.t('Use Default Descriptor'), id: 'reset' }] : []),
        { label: entry.index ? vscode.l10n.t('Switch to Live Scan') : vscode.l10n.t('Use Persistent Index'), id: 'index' },
        { label: vscode.l10n.t('Remove'), id: 'remove' },
    ], { title: entry.id });
    if (!action) return;
    switch (action.id) {
        case 'up':
        case 'down':
            dependencies.splice(i, 1);
            dependencies.splice(i + (action.id === 'up' ? 1 : -1), 0, entry);
            break;
        case 'reset': delete entry.descriptor; break;
        case 'path':
        case 'descriptor': {
            const directory = action.id === 'path';
            const selected = await vscode.window.showOpenDialog({
                canSelectFiles: !directory, canSelectFolders: directory, canSelectMany: false,
                filters: directory ? undefined : { Mod: ['mod'] },
            });
            if (!selected?.[0]) return;
            entry[action.id] = portableWorkspacePath(root, selected[0].fsPath);
            break;
        }
        case 'index': {
            if (entry.index) {
                delete entry.index;
                break;
            }
            const uri = await vscode.window.showSaveDialog({
                defaultUri: vscode.Uri.file(path.join(root, '.pdc', 'indexes', entry.id + '.pdcindex')),
                filters: { ParadoxCode: ['pdcindex'] },
            });
            if (!uri) return;
            entry.index = portableWorkspacePath(root, uri.fsPath);
            break;
        }
        case 'remove': {
            const remove = vscode.l10n.t('Remove');
            if (await vscode.window.showWarningMessage(vscode.l10n.t('Remove dependency {0}?', entry.id),
                { modal: true }, remove) !== remove) return;
            dependencies.splice(i, 1);
            break;
        }
    }
    if (JSON.stringify(dependencySettings()) !== original) {
        void vscode.window.showWarningMessage(vscode.l10n.t('Dependencies changed. Reopen the dependency list.'));
        return;
    }
    await vscode.workspace.getConfiguration('paradoxcode').update(
        'workspace.dependencies', dependencies, vscode.ConfigurationTarget.Workspace);
}
