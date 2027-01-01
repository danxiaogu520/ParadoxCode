import * as vscode from 'vscode';
import type { LanguageClient } from 'vscode-languageclient/node';
import { navigationUri } from './localisation/transparent';
import { inPriorityOrder, type WorkspaceFileRoot } from './workspaceModel';
import { inspectFile, layerName, type WorkspaceFileItem } from './fileInspector';

type Filter = 'all' | 'active' | 'overridden' | 'readOnly';
type Branch = { kind: 'root' | 'directory'; root: WorkspaceFileRoot; path: string; count?: number };
type More = { kind: 'more'; parent: Branch; remaining: number };
type Node = Branch | More | { kind: 'dependencies' } | { kind: 'error'; message: string }
    | { kind: 'file'; root: WorkspaceFileRoot; file: WorkspaceFileItem };
type Page = {
    revision: number;
    directories: { path: string; count: number }[];
    files: WorkspaceFileItem[];
    nextOffset: number | null;
    total: number;
};
interface Listing {
    nodes: Node[];
    offset: number | null;
    revision?: number;
    pending?: Promise<Node[]>;
}

const refreshId = 'paradoxcode.workspace.refreshLoadedFiles';
const leaf = (value: string) => value.slice(value.lastIndexOf('/') + 1);

/** A collapsed view does no I/O. Expanding one folder reads one bounded page. */
export class LoadedFilesProvider implements vscode.TreeDataProvider<Node>, vscode.Disposable {
    private readonly changed = new vscode.EventEmitter<Node | undefined | null | void>();
    readonly onDidChangeTreeData = this.changed.event;
    private readonly view = vscode.window.createTreeView('paradoxcode.loadedFiles', { treeDataProvider: this });
    private readonly listeners: vscode.Disposable[] = [];
    private client?: LanguageClient;
    private roots?: WorkspaceFileRoot[];
    private rootError?: string;
    private loading?: Promise<void>;
    private readonly listings = new Map<string, Listing>();
    private cancellation = new vscode.CancellationTokenSource();
    private filter: Filter = 'all';
    private query = '';

    constructor() {
        this.listeners.push(this.view.onDidChangeVisibility(({ visible }) => {
            if (visible) void this.loadRoots();
        }),
        vscode.commands.registerCommand(refreshId, (target?: More) =>
            target?.kind === 'more' ? this.more(target) : this.refresh()),
        vscode.commands.registerCommand('paradoxcode.workspace.filterFiles', () => this.selectFilter()),
        vscode.commands.registerCommand('paradoxcode.workspace.inspectFile', async (target?: Node | vscode.Uri) => {
            if (!this.client) return;
            const client = this.client;
            try {
                const roots = this.roots ?? (await client.sendRequest<{ roots: WorkspaceFileRoot[] }>(
                    'pdc/workspaceFiles', { view: 'roots' })).roots;
                if (client !== this.client) return;
                const input = target instanceof vscode.Uri ? target : target?.kind === 'file' ? target.file : undefined;
                await inspectFile(client, roots, input, this.cancellation.token);
            } catch (error) {
                if (client === this.client && !(error instanceof vscode.CancellationError)) {
                    void vscode.window.showErrorMessage(vscode.l10n.t('Could not inspect file: {0}', String(error)));
                }
            }
        }));
    }

    private reset(): void {
        this.cancellation.cancel();
        this.cancellation.dispose();
        this.cancellation = new vscode.CancellationTokenSource();
        this.listings.clear();
        this.loading = undefined;
        this.rootError = undefined;
        this.roots = undefined;
    }

    dispose(): void {
        this.client = undefined;
        this.reset();
        this.cancellation.dispose();
        for (const item of this.listeners) item.dispose();
        this.view.dispose();
        this.changed.dispose();
    }

    setClient(client?: LanguageClient, roots?: WorkspaceFileRoot[]): void {
        if (this.client === client && !roots) return;
        this.reset();
        this.client = client;
        this.roots = roots && inPriorityOrder(roots);
        this.changed.fire();
        void this.loadRoots();
    }

    private async loadRoots(): Promise<void> {
        const client = this.client;
        if (!this.view.visible || !client || this.roots) return;
        if (this.loading) return this.loading;
        const token = this.cancellation.token;
        this.loading = client.sendRequest<{ roots: WorkspaceFileRoot[] }>('pdc/workspaceFiles', { view: 'roots' }, token)
            .then(result => {
                if (!token.isCancellationRequested) this.roots = inPriorityOrder(result.roots);
            }).catch(error => {
                if (!token.isCancellationRequested) this.rootError = String(error);
            }).finally(() => {
                if (token.isCancellationRequested) return;
                this.loading = undefined;
                this.changed.fire();
            });
        return this.loading;
    }

    async refresh(): Promise<void> {
        if (this.view.visible && this.loading) return this.loading;
        this.reset();
        this.changed.fire();
        return this.loadRoots();
    }

    private async selectFilter(): Promise<void> {
        const modes = [
            { label: vscode.l10n.t('All files'), value: 'all' },
            { label: vscode.l10n.t('Active files'), value: 'active' },
            { label: vscode.l10n.t('Overridden files'), value: 'overridden' },
            { label: vscode.l10n.t('Read-only sources'), value: 'readOnly' },
        ] as const;
        const choice = await vscode.window.showQuickPick(modes, { title: vscode.l10n.t('Filter Loaded Files') });
        if (!choice) return;
        const query = await vscode.window.showInputBox({
            title: choice.label, value: this.query, ignoreFocusOut: true,
            prompt: vscode.l10n.t('Match any part of a file path. Leave empty to show all matches.'),
        });
        if (query === undefined) return;
        this.filter = choice.value;
        this.query = query.trim();
        this.view.message = this.filter === 'all' && !this.query ? undefined :
            [choice.label, this.query].filter(Boolean).join(' · ');
        const roots = this.roots;
        this.reset();
        this.roots = roots;
        this.changed.fire();
        void this.loadRoots();
    }

    getChildren(node?: Node): Node[] | Promise<Node[]> {
        const branch = (root: WorkspaceFileRoot): Branch => ({ kind: 'root', root, path: '' });
        if (!node) {
            if (this.rootError) return [{ kind: 'error', message: this.rootError }];
            if (!this.roots) return [];
            const items: Node[] = this.roots.filter(root => root.kind === 'project').map(branch);
            if (this.roots.some(root => root.kind === 'dependency')) items.push({ kind: 'dependencies' });
            items.push(...this.roots.filter(root => root.kind === 'vanilla').map(branch));
            return items;
        }
        if (node.kind === 'dependencies') return (this.roots ?? []).filter(root => root.kind === 'dependency').map(branch);
        if (node.kind !== 'root' && node.kind !== 'directory') return [];
        const key = node.root.id + '/' + node.path;
        const listing = this.listings.get(key);
        if (listing) return listing.pending ?? listing.nodes;
        const first = { nodes: [], offset: 0 };
        this.listings.set(key, first);
        return this.page(node, first);
    }

    private async more(node: More): Promise<void> {
        const listing = this.listings.get(node.parent.root.id + '/' + node.parent.path);
        if (!listing || listing.pending || listing.offset === null || !listing.nodes.includes(node)) return;
        await this.page(node.parent, listing);
        if (this.listings.get(node.parent.root.id + '/' + node.parent.path) === listing) this.changed.fire(node.parent);
    }

    private page(parent: Branch, listing: Listing): Promise<Node[]> {
        if (!this.client) return Promise.resolve([]);
        const token = this.cancellation.token;
        listing.pending = this.client.sendRequest<Page>('pdc/workspaceFiles', {
            view: 'directory', rootId: parent.root.id, path: parent.path, offset: listing.offset,
            limit: 200, revision: listing.revision, query: this.query, filter: this.filter,
        }, token).then(result => {
            if (token.isCancellationRequested) return [];
            if (listing.revision !== undefined && listing.revision !== result.revision) {
                throw new Error(vscode.l10n.t('The workspace changed. Refresh the file list.'));
            }
            listing.nodes = listing.nodes.filter(node => node.kind !== 'more');
            for (const dir of result.directories) {
                listing.nodes.push({ kind: 'directory', root: parent.root, path: dir.path, count: dir.count });
            }
            for (const file of result.files) listing.nodes.push({ kind: 'file', root: parent.root, file });
            listing.revision = result.revision;
            listing.offset = result.nextOffset;
            if (listing.offset !== null) listing.nodes.push({ kind: 'more', parent, remaining: result.total - listing.offset });
            return listing.nodes;
        }).catch(error => {
            if (token.isCancellationRequested) return [];
            listing.nodes = [{ kind: 'error', message: String(error) }];
            return listing.nodes;
        }).finally(() => { listing.pending = undefined; });
        return listing.pending;
    }

    getTreeItem(node: Node): vscode.TreeItem {
        const collapsed = vscode.TreeItemCollapsibleState.Collapsed;
        if (node.kind === 'dependencies') {
            const item = new vscode.TreeItem(vscode.l10n.t('Dependency Mods'), collapsed);
            item.iconPath = new vscode.ThemeIcon('library');
            item.description = String(this.roots?.filter(root => root.kind === 'dependency').length ?? 0);
            item.id = 'dependencies';
            return item;
        }
        if (node.kind === 'more' || node.kind === 'error') {
            const label = node.kind === 'more' ? vscode.l10n.t('Load more ({0} remaining)', node.remaining)
                : vscode.l10n.t('Could not load files. Click to retry.');
            const item = new vscode.TreeItem(label);
            item.iconPath = new vscode.ThemeIcon(node.kind === 'more' ? 'ellipsis' : 'warning');
            if (node.kind === 'error') item.tooltip = node.message;
            item.command = { command: refreshId, title: label, arguments: [node] };
            return item;
        }
        if (node.kind === 'file') {
            const { file, root } = node;
            const item = new vscode.TreeItem(leaf(file.logicalPath));
            item.id = 'file/' + root.id + '/' + file.id;
            const active = file.overlay ? vscode.l10n.t('Open buffer') : vscode.l10n.t('Active');
            item.description = [file.active ? active : vscode.l10n.t('Overridden'),
                !root.writable && vscode.l10n.t('read-only')].filter(Boolean).join(' · ');
            item.tooltip = [file.logicalPath, layerName(root), file.uri, item.description].join('\n');
            item.contextValue = 'paradoxcode.resourceFile';
            item.iconPath = new vscode.ThemeIcon(file.active ? 'file-code' : 'layers');
            item.command = { command: 'vscode.open', title: vscode.l10n.t('Open Loaded File'),
                arguments: [navigationUri(vscode.Uri.parse(file.uri))] };
            return item;
        }
        const item = new vscode.TreeItem(node.path ? leaf(node.path) : layerName(node.root), collapsed);
        item.id = 'branch/' + node.root.id + '/' + node.path;
        item.description = node.path ? String(node.count) : [
            node.root.source === 'cache' ? vscode.l10n.t('Index cache') : vscode.l10n.t('Live scan'),
            node.root.writable ? vscode.l10n.t('editable') : vscode.l10n.t('read-only'),
        ].join(' · ');
        item.tooltip = node.path || node.root.path;
        item.iconPath = new vscode.ThemeIcon(node.path ? 'folder' : node.root.kind === 'project' ? 'root-folder' : 'library');
        return item;
    }
}
