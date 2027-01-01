import { invalidateAssets } from '../assets/workspace';
import * as path from 'node:path';
import * as vscode from 'vscode';
import type { LanguageClient } from 'vscode-languageclient/node';
import { EventPreviewPanel, type PreviewTarget } from './event';
import { GuiPreview } from './gui';
import { isPreviewDocument, MissionPreviewPanel, type SourceRange } from './panel';
import { contains, escapeHtml, previewKinds, previewShell, type PreviewFrame, type PreviewKind } from './shell';

export function previewKind(doc?: vscode.TextDocument): PreviewKind | undefined {
    if (!doc) return undefined;
    if (isPreviewDocument(doc)) return 'mission';
    if (/\.gui$/i.test(doc.uri.fsPath)) return 'gui';
    if (/[\\/]events[\\/].+\.txt$/i.test(doc.uri.fsPath)) return 'event';
    return undefined;
}

function refreshMode(): string {
    return vscode.workspace.getConfiguration('paradoxcode.preview').get('refreshMode', 'always');
}

interface EventEntry { id: string; range: SourceRange }

/** One panel per extension window. Sources survive tab switches, but only the
 * mounted renderer can listen for navigation or finish a request. */
export class PreviewManager {
    private panel?: vscode.WebviewPanel;
    private kind: PreviewKind = 'mission';
    private sources: Partial<Record<PreviewKind, vscode.TextDocument>> = {};
    private pinned = false;
    private event?: EventPreviewPanel;
    private events: EventEntry[] = [];
    private eventId?: string;
    private eventVersion?: number;
    private gui?: GuiPreview;
    private guiSwitch = 0;
    private pending?: vscode.CancellationTokenSource;
    private timer?: NodeJS.Timeout;
    private readonly listeners: vscode.Disposable[] = [];

    constructor(private readonly root: vscode.Uri, private readonly client: () => LanguageClient | undefined) {}

    // A Webview may still deliver the previous page's ready or click messages.
    // Each render gets a distinct id, even if the same template is opened twice.
    private page = 0;
    private readonly frame: PreviewFrame = {
        render: (content, nonce) => {
            const source = this.sources[this.kind];
            return previewShell(this.panel!.webview, this.root, {
                page: ++this.page, kind: this.kind, pinned: this.pinned,
                events: this.events, eventId: this.eventId,
                file: source && path.basename(source.uri.fsPath),
            }, content, nonce);
        },
        listen: receive => this.panel!.webview.onDidReceiveMessage(message => {
            if (message?.page === this.page) receive(message);
        }),
    };

    private notice(message: string): void {
        if (this.panel) this.panel.webview.html = this.frame.render(escapeHtml(message));
    }

    private create(): void {
        const panel = vscode.window.createWebviewPanel('paradoxcode.preview', vscode.l10n.t('ParadoxCode Preview'),
            { viewColumn: vscode.ViewColumn.Beside, preserveFocus: true }, {
                enableScripts: true, retainContextWhenHidden: true,
                localResourceRoots: [vscode.Uri.joinPath(this.root, 'media')],
            });
        this.panel = panel;
        void vscode.commands.executeCommand('setContext', 'paradoxcodePreviewOpen', true);
        panel.onDidDispose(() => this.clear());
        this.listeners.push(
            this.frame.listen<{ type: string; action: string; value: unknown }>(message => {
                if (message?.type !== 'previewControl') return;
                const value = message.value;
                switch (message.action) {
                    case 'tab': {
                        const kind = previewKinds.find(key => key === value);
                        if (kind && kind !== this.kind) void this.select(kind, this.sources[kind]);
                        break;
                    }
                    case 'pin':
                        this.pinned = value === true;
                        if (!this.pinned) this.follow(vscode.window.activeTextEditor);
                        break;
                    case 'refresh': void this.refresh(); break;
                    case 'open': void this.chooseFile(); break;
                    case 'event':
                        if (this.kind === 'event' && typeof value === 'number' && Number.isSafeInteger(value) && this.events[value]) {
                            void this.chooseEvent(this.events[value]);
                        }
                        break;
                    case 'source': void this.openEventSource(); break;
                }
            }),
            vscode.window.onDidChangeActiveTextEditor(editor => this.follow(editor)),
            vscode.window.onDidChangeTextEditorSelection(({ textEditor }) => {
                if (textEditor.document !== this.sources[this.kind]) return;
                const pos = textEditor.selection.active;
                if (this.kind === 'gui') this.gui?.highlight(pos);
                if (this.kind === 'event' && !this.pinned && textEditor.document.version === this.eventVersion) {
                    const event = this.events.find(e => contains(e.range, pos));
                    if (event && event.id !== this.eventId) void this.chooseEvent(event);
                }
            }),
            vscode.workspace.onDidChangeTextDocument(({ document, contentChanges }) => {
                if (contentChanges.length && refreshMode() === 'always' && !/\.gfx$/i.test(document.uri.fsPath)) {
                    this.schedule(document);
                }
            }),
            vscode.workspace.onDidSaveTextDocument(document => {
                // The texture catalog reads .gfx files from disk, so invalidate it only on save.
                const gfx = /\.gfx$/i.test(document.uri.fsPath);
                if (gfx) invalidateAssets();
                const mode = refreshMode();
                if (mode === 'onSave' || (mode === 'always' && gfx)) this.schedule(document);
            }),
            vscode.workspace.onDidCloseTextDocument(document => {
                const kind = previewKinds.find(key => this.sources[key] === document);
                if (!kind) return;
                delete this.sources[kind];
                if (kind === 'event') this.resetEvents();
                if (kind === this.kind) {
                    if (kind === 'gui') void this.select('gui');
                    else {
                        this.unmount();
                        this.notice(this.hint());
                    }
                }
            }),
        );
    }

    private follow(editor?: vscode.TextEditor): void {
        const kind = previewKind(editor?.document);
        if (!editor || !kind || this.pinned) return;
        if (kind !== this.kind || this.sources[kind] !== editor.document) void this.select(kind, editor.document);
    }

    private async chooseFile(): Promise<void> {
        const kind = this.kind;
        const panel = this.panel;
        const files = await vscode.window.showOpenDialog({
            canSelectMany: false, filters: { ParadoxCode: [kind === 'gui' ? 'gui' : 'txt'] },
            defaultUri: this.sources[kind]?.uri,
        });
        if (!files?.length || !panel || panel !== this.panel || kind !== this.kind) return;
        let document: vscode.TextDocument;
        try {
            document = await vscode.workspace.openTextDocument(files[0]);
        } catch (error) {
            void vscode.window.showWarningMessage(String(error));
            return;
        }
        if (panel !== this.panel || kind !== this.kind) return;
        if (previewKind(document) !== kind) {
            void vscode.window.showInformationMessage(this.hint());
            return;
        }
        await this.select(kind, document);
    }

    private schedule(document: vscode.TextDocument): void {
        const guiDependency = this.kind === 'gui'
            && /(?:\.gui$|[\\/]common[\\/](?:custom_gui|country_tags)[\\/].+\.txt$)/i.test(document.uri.fsPath);
        if (document !== this.sources[this.kind] && document.languageId !== 'localisation'
            && !guiDependency && !/\.gfx$/i.test(document.uri.fsPath)) return;
        this.pending?.cancel();
        this.event?.cancel();
        clearTimeout(this.timer);
        this.timer = setTimeout(() => void this.refresh(),
            vscode.workspace.getConfiguration('paradoxcode.preview').get<number>('refreshDelayMs', 300));
    }

    async show(kind?: PreviewKind, target?: PreviewTarget): Promise<void> {
        const active = vscode.window.activeTextEditor?.document;
        if (!this.panel) this.create();
        else this.panel.reveal(this.panel.viewColumn, true);
        const requested = kind ?? previewKind(active) ?? this.kind;
        await this.select(requested, previewKind(active) === requested ? active : undefined, target);
    }

    private hint(): string {
        if (this.kind === 'gui') return vscode.l10n.t('Open a .gui file to preview its controls.');
        if (this.kind === 'event') return vscode.l10n.t('Open a .txt file in an events folder to preview an event.');
        return vscode.l10n.t('Open a .txt file inside a missions folder and focus it to preview its mission tree.');
    }

    private async openGui(uri: vscode.Uri, tag: string): Promise<void> {
        const current = ++this.guiSwitch;
        try {
            const document = await vscode.workspace.openTextDocument(uri);
            if (current !== this.guiSwitch || previewKind(document) !== 'gui') return;
            await this.select('gui', document, undefined, tag);
        } catch (error) {
            if (current === this.guiSwitch) void vscode.window.showWarningMessage(String(error));
        }
    }

    private async select(kind: PreviewKind, source?: vscode.TextDocument, target?: PreviewTarget, tag?: string): Promise<void> {
        if (!this.panel) return;
        this.unmount();
        this.kind = kind;
        const active = vscode.window.activeTextEditor?.document;
        if (target) {
            const page = this.page;
            try {
                source = await vscode.workspace.openTextDocument(vscode.Uri.parse(target.location.uri));
            } catch (error) {
                if (page === this.page) this.notice(String(error));
                return;
            }
            if (page !== this.page) return;
        }
        source ??= (!active?.isClosed && previewKind(active) === kind && !this.pinned ? active : this.sources[kind])
            ?? vscode.window.visibleTextEditors.find(e => !e.document.isClosed && previewKind(e.document) === kind)?.document
            ?? vscode.workspace.textDocuments.find(doc => !doc.isClosed && previewKind(doc) === kind);
        if (!source && kind !== 'gui') return this.notice(this.hint());
        if (kind === 'event' && this.sources.event !== source) this.resetEvents();
        this.sources[kind] = source;
        if (kind === 'event') {
            this.event = new EventPreviewPanel(this.client, this.root, this.panel, this.frame);
            this.notice(vscode.l10n.t('Loading event preview…'));
        } else if (kind === 'gui') {
            this.gui = new GuiPreview(this.panel, this.root, this.frame,
                (uri, tag) => void this.openGui(uri, tag), tag);
        }
        await this.refresh(target);
    }

    async refresh(target?: PreviewTarget): Promise<void> {
        clearTimeout(this.timer);
        const panel = this.panel;
        const doc = this.sources[this.kind];
        if (!panel) return;
        const client = this.client();
        if (this.kind === 'mission') {
            if (!doc) return;
            MissionPreviewPanel.mount(panel, this.root, this.frame, this.client, doc, target);
            return;
        }
        this.pending?.cancel();
        this.event?.cancel();
        const request = new vscode.CancellationTokenSource();
        this.pending = request;
        const version = doc?.version;
        try {
            if (!client) throw new Error(vscode.l10n.t('The ParadoxCode language server is not running.'));
            if (this.kind === 'gui') {
                await this.gui?.refresh(doc, client, request.token);
                return;
            }
            if (!doc) return;
            let entries: EventEntry[];
            try {
                entries = await client.sendRequest<EventEntry[]>('pdc/eventTargets', { text: doc.getText() }, request.token);
            } catch (error) {
                // An older server can still serve a concrete hover target.
                if ((error as { code?: number })?.code !== -32601 || !target) throw error;
                entries = [{ id: target.id, range: target.location.range }];
            }
            if (request.token.isCancellationRequested || doc.version !== version) return;
            this.events = entries;
            this.eventVersion = version;
            const pos = vscode.window.visibleTextEditors.find(e => e.document === doc)?.selection.active;
            const preferred = target?.id ?? this.eventId;
            const match = entries.find(e => e.id === preferred);
            if (!match && preferred && (target || this.pinned)) {
                this.eventId = preferred;
                this.notice(vscode.l10n.t('Event {0} could not be found unambiguously in its source file.', preferred));
                return;
            }
            const chosen = match ?? (pos && entries.find(e => contains(e.range, pos))) ?? entries[0];
            if (chosen) await this.chooseEvent(chosen);
            else {
                this.eventId = undefined;
                this.notice(vscode.l10n.t('No events found in this file.'));
            }
        } catch (error) {
            if (!request.token.isCancellationRequested) {
                const message = error instanceof Error ? error.message : String(error);
                if (this.gui) this.gui.notice(message);
                else this.notice(message);
            }
        } finally {
            if (this.pending === request) this.pending = undefined;
            request.dispose();
        }
    }

    private async chooseEvent(entry: EventEntry): Promise<void> {
        if (!this.sources.event || !this.event) return;
        this.eventId = entry.id;
        await this.event.show({ kind: 'event', id: entry.id,
            location: { uri: this.sources.event.uri.toString(), range: entry.range } });
    }

    private async openEventSource(): Promise<void> {
        const document = this.sources.event;
        const entry = this.events.find(e => e.id === this.eventId);
        if (this.kind !== 'event' || !document || !entry) return;
        if (document.version !== this.eventVersion) {
            void vscode.window.showInformationMessage(vscode.l10n.t('Refresh the preview before navigating to edited source.'));
            return;
        }
        const { line, character } = entry.range.start;
        await vscode.window.showTextDocument(document, {
            selection: new vscode.Range(line, character, line, character),
            viewColumn: vscode.window.visibleTextEditors.find(e => e.document === document)?.viewColumn ?? vscode.ViewColumn.One,
        });
    }

    private resetEvents(): void {
        this.events = [];
        this.eventId = undefined;
        this.eventVersion = undefined;
    }

    private unmount(): void {
        this.guiSwitch++;
        this.page++;
        clearTimeout(this.timer);
        this.pending?.cancel();
        this.event?.dispose();
        this.event = undefined;
        this.gui?.dispose();
        this.gui = undefined;
        MissionPreviewPanel.detach();
    }

    private clear(): void {
        void vscode.commands.executeCommand('setContext', 'paradoxcodePreviewOpen', false);
        this.unmount();
        this.panel = undefined;
        this.sources = {};
        this.pinned = false;
        this.resetEvents();
        MissionPreviewPanel.dispose();
        for (const listener of this.listeners.splice(0)) listener.dispose();
    }

    dispose(): void { this.panel?.dispose(); }
}
