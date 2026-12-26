import * as path from 'node:path';
import * as vscode from 'vscode';
import type { LanguageClient } from 'vscode-languageclient/node';
import type { TextureImageData } from './gameAssets';
import { previewFontFamily } from './previewFonts';
import { MissionPreviewPanel, type SourceRange } from './previewPanel';
import { contains, escapeHtml, type PreviewFrame } from './previewShell';

interface GuiNode {
    kind: string;
    parent: number | null;
    name?: string;
    range: SourceRange;
    sprite?: string;
    background?: string;
    tags?: string[];
}

interface GuiSource {
    uri: string;
    file: string;
    tags: string[];
    weights: Record<string, number>;
}

interface GuiCatalog {
    nodes: GuiNode[];
    sources: GuiSource[];
    countries: Record<string, string>;
}

interface GuiTexture extends TextureImageData {
    frames: number;
    alternate?: string;
    track?: TextureImageData;
    progress?: boolean;
    vertical?: boolean;
    size?: { width: number; height: number };
}

function page(webview: vscode.Webview, root: vscode.Uri): string {
    const media = (name: string) => escapeHtml(webview.asWebviewUri(vscode.Uri.joinPath(root, 'media', name)).toString());
    const controls = escapeHtml(vscode.l10n.t('Controls'));
    const zoomIn = escapeHtml(vscode.l10n.t('Zoom in'));
    const zoomOut = escapeHtml(vscode.l10n.t('Zoom out'));
    return `<!DOCTYPE html><html><head>
<meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${webview.cspSource}; font-src ${webview.cspSource}; script-src ${webview.cspSource}; img-src data:;">
<link rel="stylesheet" href="${media('gui-preview.css')}">
</head><body>
<header id="gui-tools">
    <button id="toggle" aria-pressed="true">${controls}</button>
    <label id="tag-picker">TAG
        <select id="tags" aria-label="${escapeHtml(vscode.l10n.t('Country tag'))}"
            data-auto="${escapeHtml(vscode.l10n.t('Follow selection'))}"
            data-all="${escapeHtml(vscode.l10n.t('Entire file'))}"></select>
    </label>
    <select id="roots" aria-label="${escapeHtml(vscode.l10n.t('Select window'))}"></select>
    <select id="resolution" aria-label="${escapeHtml(vscode.l10n.t('Resolution'))}">
        <option>1280 × 720</option><option>1366 × 768</option><option>1600 × 900</option>
        <option selected>1920 × 1080</option><option>2560 × 1440</option><option>3840 × 2160</option>
    </select>
    <div class="view-tools">
        <button id="out" title="${zoomOut}" aria-label="${zoomOut}">−</button>
        <button id="zoom" title="100%">100%</button>
        <button id="in" title="${zoomIn}" aria-label="${zoomIn}">+</button>
        <button id="fit">${escapeHtml(vscode.l10n.t('Fit'))}</button>
        <button id="bounds" aria-pressed="false">${escapeHtml(vscode.l10n.t('Bounds'))}</button>
    </div>
</header>
<div id="simulation" hidden
    data-page-label="${escapeHtml(vscode.l10n.t('Page'))}"
    data-card="${escapeHtml(vscode.l10n.t('Card page'))}"
    data-index="${escapeHtml(vscode.l10n.t('Index page'))}"
    data-war="${escapeHtml(vscode.l10n.t('At war'))}"
    data-layer="${escapeHtml(vscode.l10n.t('Layer'))}">
    <span title="${escapeHtml(vscode.l10n.t('Preview only. No game effects are executed.'))}">${escapeHtml(vscode.l10n.t('Simulated state'))}</span>
    <div id="choices"></div>
    <label id="progress-label">${escapeHtml(vscode.l10n.t('Progress'))}
        <input id="progress" type="range" min="0" max="100" value="50"><output id="percent" for="progress"></output>
    </label>
    <button id="more" hidden>${escapeHtml(vscode.l10n.t('Script conditions'))}</button>
    <button id="reset">${escapeHtml(vscode.l10n.t('Reset state'))}</button>
</div>
<main>
    <aside>
        <input type="search" id="filter" placeholder="${escapeHtml(vscode.l10n.t('Find controls…'))}" aria-label="${controls}">
        <details id="parameters" hidden>
            <summary>${escapeHtml(vscode.l10n.t('Script conditions'))}</summary>
            <div id="conditions"></div>
        </details>
        <div id="outline" data-visible="${escapeHtml(vscode.l10n.t('Show control'))}"></div>
    </aside>
    <section id="viewport" tabindex="0" aria-label="${escapeHtml(vscode.l10n.t('GUI Preview'))}">
        <div id="screen"></div>
        <div id="empty-state" hidden>${escapeHtml(vscode.l10n.t('All controls are hidden by the current conditions or overrides.'))}
            <button id="reveal">${escapeHtml(vscode.l10n.t('Show hidden controls'))}</button>
        </div>
        <div id="notice" role="status">${escapeHtml(vscode.l10n.t('Loading GUI preview…'))}</div>
    </section>
</main>
<footer><span id="file"></span><span id="info"></span>
    <span id="dynamic">${escapeHtml(vscode.l10n.t('Dynamic values'))}</span>
    <span id="alternate">${escapeHtml(vscode.l10n.t('Matched by filename'))}</span>
    <span id="unresolved">${escapeHtml(vscode.l10n.t('Missing localisation'))}</span>
    <span id="missing">${escapeHtml(vscode.l10n.t('Missing textures'))}</span>
</footer>
<script src="${media('loc-format.js')}"></script>
<script src="${media('gui-state.js')}"></script>
<script src="${media('gui-preview.js')}"></script>
</body></html>`;
}

/** The webview only sends indices. Source ranges and the document version stay
 * on the extension side, so stale clicks can never open arbitrary paths. */
export class GuiPreview {
    private readonly listener: vscode.Disposable;
    private ready = false;
    private queued?: unknown;
    private document?: vscode.TextDocument;
    private version?: number;
    private nodes: GuiNode[] = [];
    private sources: GuiSource[] = [];
    private revision = 0;

    constructor(private readonly panel: vscode.WebviewPanel, root: vscode.Uri, frame: PreviewFrame,
        open: (uri: vscode.Uri, tag: string) => void, private initialTag?: string) {
        this.listener = frame.listen<{ type: string; index: number; version: number; tag: string; revision: number }>(message => {
            if (message?.type === 'guiReady') {
                this.ready = true;
                if (this.queued) this.post(this.queued);
                this.queued = undefined;
            } else if (!Number.isSafeInteger(message?.index) || message.revision !== this.revision) {
                return;
            } else if (message.type === 'guiSource') {
                const source = this.sources[message.index];
                if (source?.tags.includes(message.tag)) open(vscode.Uri.parse(source.uri), message.tag);
            } else if (message.type === 'guiJump') {
                void this.jump(message.index, message.version);
            }
        });
        panel.webview.html = frame.render(page(panel.webview, root));
    }

    private post(message: unknown): void {
        if (this.ready) void this.panel.webview.postMessage(message);
        else this.queued = message;
    }

    notice(message: string): void {
        this.nodes = [];
        this.sources = [];
        this.revision++;
        this.post({ type: 'guiNotice', message });
    }

    async refresh(document: vscode.TextDocument | undefined, client: LanguageClient, token: vscode.CancellationToken): Promise<void> {
        const version = document?.version;
        const uri = document?.uri.toString() ?? '';
        const result = await client.sendRequest<GuiNode[] | GuiCatalog>('pdc/guiPreview', {
            text: document?.getText() ?? '', uri, catalog: true,
        }, token);
        if (token.isCancellationRequested || version !== document?.version) return;
        // An earlier language server only returns the active file's widget list.
        const { nodes, sources, countries } = Array.isArray(result)
            ? { nodes: result, sources: [], countries: {} } : result;
        const available = sources.filter(s => /^file:\/\/\/.*\.gui$/i.test(s.uri) && s.uri !== uri && s.tags.length);
        const empty = document ? vscode.l10n.t('No GUI controls found in this file.')
            : vscode.l10n.t('Open a .gui file to preview its controls.');
        if (!nodes.length && !available.length) return this.notice(empty);
        const config = vscode.workspace.getConfiguration('paradoxcode');
        const showTextures = config.get('preview.showTextures', true);
        const sprites: Record<string, GuiTexture> = Object.create(null);
        if (showTextures && nodes.length) {
            const store = MissionPreviewPanel.store();
            const names = new Set(nodes.map(node => node.sprite || node.background)
                .filter((name): name is string => !!name));
            for (const name of names) {
                if (token.isCancellationRequested) return;
                const sprite = store.spriteTexture(name);
                if (!sprite) continue;
                const exact = store.resolveTexture(sprite.textureFile);
                const file = exact ?? store.alternateGuiTexture(sprite.textureFile);
                const image = file && await store.textureFile(file);
                if (!image) continue;
                const track = sprite.trackFile && store.resolveTexture(sprite.trackFile);
                sprites[name] = {
                    ...image, frames: sprite.frames ?? 1, size: sprite.size, vertical: sprite.vertical,
                    alternate: !exact && file ? path.basename(path.dirname(file)) + '/' + path.basename(file) : undefined,
                    progress: sprite.progress, track: track ? await store.textureFile(track) : undefined,
                };
            }
        }
        if (token.isCancellationRequested || version !== document?.version) return;
        this.document = document;
        this.version = version;
        this.nodes = nodes;
        this.sources = available;
        const pos = vscode.window.visibleTextEditors.find(e => e.document === document)?.selection.active;
        this.post({
            type: 'gui', version, uri, file: document ? path.basename(document.uri.fsPath) : '',
            nodes, sprites, showTextures, selection: pos && this.indexAt(pos),
            countries, tag: this.initialTag, revision: ++this.revision,
            sources: available.map(({ file, tags, weights }) => ({ file, tags, weights })),
            empty: !nodes.length && vscode.l10n.t('Choose a country tag or open a .gui file.'),
            fontFamily: previewFontFamily(config), sensitivity: config.get('preview.zoomSensitivity', 1),
        });
        this.initialTag = undefined;
    }

    private indexAt(pos: vscode.Position): number {
        // Parents precede their children, so the last match is the innermost widget.
        for (let i = this.nodes.length - 1; i >= 0; i--) {
            if (contains(this.nodes[i].range, pos)) return i;
        }
        return -1;
    }

    highlight(pos: vscode.Position): void {
        if (!this.ready || !this.document || this.document.version !== this.version) return;
        const index = this.indexAt(pos);
        if (index >= 0) this.post({ type: 'guiHighlight', index });
    }

    private async jump(index: number, version: number): Promise<void> {
        const document = this.document;
        const node = this.nodes[index];
        if (!document || !node || version !== this.version) return;
        if (document.version !== version) {
            void vscode.window.showInformationMessage(vscode.l10n.t('Refresh the preview before navigating to edited source.'));
            return;
        }
        const { line, character } = node.range.start;
        await vscode.window.showTextDocument(document, {
            selection: new vscode.Range(line, character, line, character),
            viewColumn: vscode.window.visibleTextEditors.find(e => e.document === document)?.viewColumn ?? vscode.ViewColumn.One,
        });
    }

    dispose(): void { this.listener.dispose(); }
}
