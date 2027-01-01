import * as path from 'node:path';
import * as vscode from 'vscode';
import type { LanguageClient } from 'vscode-languageclient/node';
import { navigationUri, realUriOf } from './localisation/transparent';
import { toLogicalPath } from './paths';
import type { WorkspaceFileRoot } from './workspaceModel';

export interface WorkspaceFileItem {
    id: string;
    rootId: number;
    logicalPath: string;
    uri: string;
    active: boolean;
    overlay: boolean;
    maskedBy?: { rootId: number; path: string };
}

interface Layers {
    revision: number;
    files: WorkspaceFileItem[];
    rejected: { rootId: number; reason: string; detail: string }[];
    allowed: boolean;
    excludedBy?: 'directory' | 'file' | null;
    nextOffset: number | null;
}

export function layerName(root: WorkspaceFileRoot): string {
    if (root.kind === 'project') return vscode.l10n.t('Current Mod');
    if (root.kind === 'vanilla') return vscode.l10n.t('Vanilla');
    return root.name ?? path.basename(root.path);
}

export async function inspectFile(client: LanguageClient, roots: WorkspaceFileRoot[],
    target: WorkspaceFileItem | vscode.Uri | undefined, token: vscode.CancellationToken): Promise<void> {
    let logicalPath: string | undefined;
    let selectedRoot: number | undefined;
    if (target && !(target instanceof vscode.Uri)) {
        logicalPath = target.logicalPath;
        selectedRoot = target.rootId;
    } else {
        const editor = target ?? vscode.window.activeTextEditor?.document.uri;
        if (!editor) return;
        const real = realUriOf(editor) ?? editor;
        for (const root of [...roots].sort((a, b) => b.path.length - a.path.length)) {
            const relative = path.relative(root.path, real.fsPath);
            if (relative && relative !== '..' && !relative.startsWith('..' + path.sep) && !path.isAbsolute(relative)) {
                logicalPath = toLogicalPath(relative);
                selectedRoot = root.id;
                break;
            }
        }
    }
    if (!logicalPath) {
        void vscode.window.showWarningMessage(vscode.l10n.t('This file is outside the loaded source directories.'));
        return;
    }
    const name = (id: number) => {
        const root = roots.find(r => r.id === id);
        return root ? layerName(root) : String(id);
    };
    const files: WorkspaceFileItem[] = [];
    let page: Layers | undefined;
    do {
        const offset: number = page?.nextOffset ?? 0;
        const revision: number | undefined = page?.revision;
        page = await client.sendRequest<Layers>('pdc/workspaceFiles', {
            view: 'layers', path: logicalPath, offset, revision,
        }, token);
        if (token.isCancellationRequested) return;
        if ((revision !== undefined && page.revision !== revision) || (page.nextOffset !== null && page.nextOffset <= offset)) {
            throw new Error(vscode.l10n.t('The workspace changed. Refresh the file list.'));
        }
        files.push(...page.files);
    } while (page.nextOffset !== null);
    const selected = files.find(file => file.rootId === selectedRoot);
    const reason = page.rejected.find(issue => issue.rootId === selectedRoot);
    const filter = roots.find(r => r.id === selectedRoot)?.source === 'live' && page.excludedBy;
    const setting = filter === 'directory' ? 'paradoxcode.workspace.excludeDirectories'
        : filter === 'file' ? 'paradoxcode.workspace.excludeFiles' : undefined;
    const openSetting = () => vscode.commands.executeCommand('workbench.action.openSettings', '@id:' + setting);
    const explanation = setting ? vscode.l10n.t('Excluded by {0}.', setting)
        : reason ? reason.reason + ' · ' + reason.detail
        : !page.allowed ? vscode.l10n.t('The game profile does not scan this path.')
        : vscode.l10n.t('No indexed file at this location. Check exclusions, new files and offline caches.');
    if (!files.length) {
        if (setting) {
            const open = vscode.l10n.t('Open Settings');
            if (await vscode.window.showInformationMessage(explanation, open) === open) await openSetting();
        } else void vscode.window.showInformationMessage(explanation);
        return;
    }
    const items: (vscode.QuickPickItem & { file?: WorkspaceFileItem; compare?: boolean; settings?: boolean })[] = [];
    if (!selected) items.push({ label: vscode.l10n.t('Selected file was not indexed'), detail: explanation, settings: !!setting });
    for (const file of files) {
        const mask = file.maskedBy;
        const state = file.active ? (file.overlay ? vscode.l10n.t('Open buffer') : vscode.l10n.t('Active'))
            : mask ? vscode.l10n.t('Hidden by {0} · replace_path = {1}', name(mask.rootId), mask.path)
            : vscode.l10n.t('Overridden by a higher-priority file');
        items.push({ label: (file.active ? '$(check) ' : '$(layers) ') + name(file.rootId),
            description: state, detail: vscode.Uri.parse(file.uri).fsPath, file });
    }
    if (selected && files.length > 1) {
        items.push({ label: vscode.l10n.t('Compare with {0}', name(selected.rootId)), kind: vscode.QuickPickItemKind.Separator });
        for (const file of files) {
            if (file !== selected) items.push({ label: name(file.rootId), iconPath: new vscode.ThemeIcon('diff'), file, compare: true });
        }
    }
    const chosen = await vscode.window.showQuickPick(items, {
        title: logicalPath, placeHolder: vscode.l10n.t('Open a layer or compare two versions of this file'),
        matchOnDescription: true, matchOnDetail: true,
    }, token);
    if (token.isCancellationRequested) return;
    if (chosen?.settings) { await openSetting(); return; }
    if (!chosen?.file) return;
    const uri = (file: WorkspaceFileItem) => navigationUri(vscode.Uri.parse(file.uri));
    if (chosen.compare && selected) {
        const [left, right] = files.indexOf(selected) < files.indexOf(chosen.file) ? [chosen.file, selected] : [selected, chosen.file];
        const title = path.basename(logicalPath) + ' · ' + name(left.rootId) + ' ↔ ' + name(right.rootId);
        await vscode.commands.executeCommand('vscode.diff', uri(left), uri(right), title);
    } else {
        await vscode.commands.executeCommand('vscode.open', uri(chosen.file));
    }
}
