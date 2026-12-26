import { randomUUID } from 'node:crypto';
import * as vscode from 'vscode';
import type { Location } from 'vscode-languageserver-protocol';
import type { LanguageClient } from 'vscode-languageclient/node';
import {
    EVENT_DESC_FONT,
    EVENT_OPTION_FONT,
    EVENT_TITLE_FONT,
    buildSubsetFontPayload,
    loadEventPreviewScript,
    type FontRaster,
    type SubsetFontPayload,
    type TextureImageData,
} from './gameAssets';
import { EVENT_DESC_COLORS, isPreviewLocation, parseHoverCardResponse, parseLocFormat, type HoverCardWire } from './hoverCards';
import { MissionPreviewPanel } from './previewPanel';
import { previewFontFamily, useGameFonts } from './previewFonts';
import { openTextDocumentForNavigation } from './transparentLoc';

export interface PreviewTarget {
    kind: 'event' | 'mission';
    id: string;
    title?: string;
    location: Location;
    path?: string;
}

export function parsePreviewTarget(value: unknown): PreviewTarget | undefined {
    const t = value as Partial<PreviewTarget> | undefined;
    if (!t || (t.kind !== 'event' && t.kind !== 'mission') || !t.id || typeof t.id !== 'string'
        || !isPreviewLocation(t.location) || !t.location.uri.startsWith('file:')) return undefined;
    return { kind: t.kind, id: t.id, title: typeof t.title === 'string' ? t.title : undefined,
        location: { ...t.location, uri: vscode.Uri.parse(t.location.uri).toString() },
        path: typeof t.path === 'string' ? t.path : undefined };
}

function escapeHtml(text: string): string {
    return text.replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!);
}

function safeInlineJson(value: unknown): string {
    return JSON.stringify(value)
        .replace(/</g, '\\u003c')
        .replace(/>/g, '\\u003e')
        .replace(/&/g, '\\u0026')
        .replace(/\u2028/g, '\\u2028')
        .replace(/\u2029/g, '\\u2029');
}

// CJK detection matches renderer.js / hoverCards.ts: Chinese replace-file
// localisation carries l_english headers, so text content decides the script.
const CJK_RE = /[\u2e80-\u9fff\uf900-\ufaff\ufe30-\ufe4f\uff00-\uffef\u3000-\u303f]/;

function isChineseText(language: string | undefined, plain: string): boolean {
    return language === 'simp_chinese' || CJK_RE.test(plain);
}

interface BitmapBlockSpec {
    id: number;
    font: string;
    fallback?: string;
    segments: ReturnType<typeof parseLocFormat>['segments'];
    width: number;
    minHeight: number;
    align: 'left' | 'center';
    valign: 'top' | 'middle';
    defaultColor: string | null;
    padY: number;
}

interface EventBitmapData {
    fonts: Record<string, SubsetFontPayload>;
    flags: Record<string, string>;
    blocks: BitmapBlockSpec[];
}

// Vanilla eventwindow.gui text slot widths (within the 564px event window).
const TITLE_CANVAS_WIDTH = 520;
const TITLE_MIN_HEIGHT = 32;
const DESC_CANVAS_WIDTH = 512;
const OPTION_CANVAS_WIDTH = 531;
const OPTION_MIN_HEIGHT = 31;

async function eventPage(card: HoverCardWire, generation: number, uri: string, webview: vscode.Webview, fontRoot: vscode.Uri) {
    const event = card.event!;
    const store = MissionPreviewPanel.store();
    const assets = card.cardAssets ?? {};
    const config = vscode.workspace.getConfiguration('paradoxcode');
    const gameFontsEnabled = useGameFonts(config);
    const title = parseLocFormat(event.title?.value || event.titleKey || event.id);
    const desc = parseLocFormat(event.desc?.value || event.descKey || '', EVENT_DESC_COLORS);
    const options = event.options.map(option => parseLocFormat(option.name?.value || option.nameKey));
    const titleChinese = isChineseText(event.title?.language, title.plain);
    const descChinese = isChineseText(event.desc?.language, desc.plain);
    const optionsChinese = event.options.map((option, i) => isChineseText(option.name?.language, options[i].plain));
    const tags = new Set<string>();
    for (const label of [title, desc, ...options]) {
        for (const { flag } of label.segments) {
            if (flag) tags.add(flag);
        }
    }
    const load = (asset?: HoverCardWire['asset']) => asset && !asset.archiveMember ? store.textureFile(asset.path) : undefined;
    const loadFont = (name: string, variant: 'english' | 'chinese', needed: boolean): Promise<FontRaster | undefined> =>
        needed && gameFontsEnabled && typeof store.loadNamedFontRaster === 'function'
            ? store.loadNamedFontRaster(name, variant)
            : Promise.resolve(undefined);
    const preferred = event.options.length <= 2 ? 0 : event.options.length <= 4 ? 1 : 2;
    const [top, middle, bottoms, optionButton, picture, flags, titleEn, titleZh, descEn, descZh, optionEn, optionZh] = await Promise.all([
        load(assets.backgroundTop), load(assets.backgroundMiddle),
        Promise.all([assets.backgroundBottomS, assets.backgroundBottomM, assets.backgroundBottomL].map(load)),
        load(assets.optionButton), load(card.asset),
        store.flagUrls(tags),
        loadFont(EVENT_TITLE_FONT, 'english', title.segments.length > 0),
        loadFont(EVENT_TITLE_FONT, 'chinese', titleChinese && title.segments.length > 0),
        loadFont(EVENT_DESC_FONT, 'english', desc.segments.length > 0),
        loadFont(EVENT_DESC_FONT, 'chinese', descChinese && desc.segments.length > 0),
        loadFont(EVENT_OPTION_FONT, 'english', options.length > 0),
        loadFont(EVENT_OPTION_FONT, 'chinese', optionsChinese.some(Boolean)),
    ]);
    const bottom = bottoms[preferred] ?? bottoms.find(Boolean);

    // Pack only the glyphs actually used by this event into compact subset
    // atlases, deduplicating identical rasters (vic_18_black and vic_18 share
    // the same underlying font atlas in vanilla and Chinese mods).
    const usedByRaster = new Map<FontRaster, Set<number>>();
    const rasterKeys = new Map<FontRaster, string>();
    const keyForRaster = (raster: FontRaster): string => {
        let key = rasterKeys.get(raster);
        if (!key) {
            key = `f${rasterKeys.size}`;
            rasterKeys.set(raster, key);
        }
        return key;
    };
    const addCodePoint = (raster: FontRaster, cp: number) => {
        let set = usedByRaster.get(raster);
        if (!set) {
            set = new Set<number>();
            usedByRaster.set(raster, set);
        }
        set.add(cp);
    };

    const bitmapFlags: Record<string, string> = {};
    const pendingBlocks: {
        id: number;
        primary: FontRaster;
        secondary?: FontRaster;
        segments: ReturnType<typeof parseLocFormat>['segments'];
        width: number;
        minHeight: number;
        align: 'left' | 'center';
        valign: 'top' | 'middle';
        defaultColor: string | null;
        padY: number;
    }[] = [];

    const reserveBitmapBlock = (
        label: ReturnType<typeof parseLocFormat>,
        chinese: boolean,
        enRaster: FontRaster | undefined,
        zhRaster: FontRaster | undefined,
        spec: Omit<BitmapBlockSpec, 'id' | 'font' | 'fallback' | 'segments'>,
    ): number | undefined => {
        if (label.segments.length === 0) return undefined;
        const primary = chinese ? zhRaster : enRaster;
        if (!primary) return undefined;
        const secondary = chinese && enRaster && enRaster !== primary ? enRaster : undefined;
        let hasNonSpace = false;
        let matchedNonSpace = false;
        for (const seg of label.segments) {
            if (seg.flag && flags.has(seg.flag)) {
                hasNonSpace = true;
                matchedNonSpace = true;
                continue;
            }
            for (const ch of seg.text) {
                if (/\s/.test(ch)) continue;
                hasNonSpace = true;
                const cp = ch.codePointAt(0);
                if (cp !== undefined && (primary.chars.has(cp) || secondary?.chars.has(cp))) {
                    matchedNonSpace = true;
                }
            }
        }
        // If no non-whitespace glyph exists in the selected bitmap font (e.g.
        // non-Latin script without a matching font mod), keep native HTML text.
        if (hasNonSpace && !matchedNonSpace) return undefined;

        if (primary.chars.has(32)) addCodePoint(primary, 32);
        for (const seg of label.segments) {
            if (seg.flag && flags.has(seg.flag)) {
                bitmapFlags[seg.flag] = flags.get(seg.flag)!;
                continue;
            }
            for (const ch of seg.text) {
                if (ch === '\n' || ch === '\r') continue;
                const cp = ch.codePointAt(0);
                if (cp === undefined) continue;
                if (primary.chars.has(cp)) {
                    addCodePoint(primary, cp);
                } else if (secondary?.chars.has(cp)) {
                    addCodePoint(secondary, cp);
                }
            }
        }
        const id = pendingBlocks.length;
        pendingBlocks.push({ id, primary, secondary, segments: label.segments, ...spec });
        return id;
    };

    const titleBmId = reserveBitmapBlock(title, titleChinese, titleEn, titleZh, {
        width: TITLE_CANVAS_WIDTH,
        minHeight: top ? TITLE_MIN_HEIGHT : 0,
        align: 'center',
        valign: 'middle',
        defaultColor: top ? '#ffffff' : null,
        padY: 0,
    });
    const descBmId = reserveBitmapBlock(desc, descChinese, descEn, descZh, {
        width: DESC_CANVAS_WIDTH,
        minHeight: 0,
        align: 'left',
        valign: 'top',
        defaultColor: middle ? '#000000' : null,
        padY: 0,
    });
    const optionBmIds = options.map((option, i) => reserveBitmapBlock(option, optionsChinese[i], optionEn, optionZh, {
        width: OPTION_CANVAS_WIDTH,
        minHeight: optionButton ? OPTION_MIN_HEIGHT : 0,
        align: 'center',
        valign: 'middle',
        defaultColor: optionButton ? '#ffffff' : middle ? '#000000' : null,
        padY: 4,
    }));

    const subsetFonts: Record<string, SubsetFontPayload> = {};
    for (const [raster, codePoints] of usedByRaster) {
        const subset = buildSubsetFontPayload(raster, codePoints);
        if (subset) {
            subsetFonts[keyForRaster(raster)] = subset;
        }
    }
    const blocks: BitmapBlockSpec[] = [];
    for (const block of pendingBlocks) {
        const primaryKey = rasterKeys.get(block.primary);
        if (!primaryKey || !subsetFonts[primaryKey]) continue;
        const secondaryKey = block.secondary ? rasterKeys.get(block.secondary) : undefined;
        blocks.push({
            id: block.id,
            font: primaryKey,
            fallback: secondaryKey && subsetFonts[secondaryKey] ? secondaryKey : undefined,
            segments: block.segments,
            width: block.width,
            minHeight: block.minHeight,
            align: block.align,
            valign: block.valign,
            defaultColor: block.defaultColor,
            padY: block.padY,
        });
    }
    const activeBmIds = new Set(blocks.map(block => block.id));
    const bitmapData: EventBitmapData | undefined = blocks.length > 0
        ? { fonts: subsetFonts, flags: bitmapFlags, blocks }
        : undefined;

    const locations: Location[] = [];
    const button = (label: ReturnType<typeof parseLocFormat>, location?: Location, bmId?: number) => {
        const text = label.segments.map(segment => {
            const flag = segment.flag && flags.get(segment.flag);
            if (flag) return `<img class="loc-flag" alt="${segment.text}" src="${flag}">`;
            const content = escapeHtml(segment.text);
            return segment.color ? `<span style="color:${segment.color}">${content}</span>` : content;
        }).join('');
        const inner = bmId !== undefined && activeBmIds.has(bmId)
            ? `<span class="bm-slot" data-bm="${bmId}"><span class="bm-fallback">${text}</span><span class="bm-canvas-host" aria-hidden="true"></span></span>`
            : text;
        if (!location) return inner;
        return `<button data-index="${locations.push(location) - 1}">${inner}</button>`;
    };
    const source = (key?: string | null) => key && event.sources && Object.hasOwn(event.sources, key) ? event.sources[key] : undefined;
    // The original chrome extends beyond the 564px text window. Preserve its
    // scale and tile the middle behind the entire description and options.
    const chrome = (image: TextureImageData, repeat = 'no-repeat') =>
        `background:url('${image.url}') center top / ${100 * image.width / 564}% auto ${repeat}`;
    const cap = (image: TextureImageData) => `${chrome(image)};aspect-ratio:564/${image.height}`;
    const optionStyle = optionButton ? ` style="background:url('${optionButton.url}') center / 100% 100% no-repeat"` : '';
    const optionClass = optionButton ? 'event-option textured' : middle ? 'event-option on-parchment' : 'event-option';
    const eventKey = escapeHtml(JSON.stringify([uri, event.id]));
    const nonce = randomUUID();
    const bitmapScript = bitmapData
        ? `${loadEventPreviewScript()}\nwindow.EventBitmapPreview.renderEventBitmapPreview(${safeInlineJson(bitmapData)},restoreScroll);`
        : 'document.fonts.ready.then(restoreScroll);';
    const fontStyle = webview.asWebviewUri(vscode.Uri.joinPath(fontRoot, 'preview.css'));
    const html = `<!doctype html><html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline' ${webview.cspSource}; font-src ${webview.cspSource}; script-src 'nonce-${nonce}'">
<link rel="stylesheet" href="${escapeHtml(fontStyle.toString())}">
<style>
body{font-family:${previewFontFamily(config)};max-width:564px;margin:1em auto;padding:0 1em}
.event-content{position:relative;isolation:isolate;display:flow-root}
.event-chrome{position:absolute;z-index:-1;inset:0;display:flex;flex-direction:column;pointer-events:none}
.chrome-top{flex:none}
.chrome-middle{flex:1}
.event-header{box-sizing:border-box;text-align:center;padding:8px 0 0}
.event-header.textured{padding:6.915% 0 1.773%;aspect-ratio:564/223;color:#fff;text-shadow:1px 1px #000}
h2{margin:0 auto;width:92.199%;line-height:1.15;font-weight:400;font-size:clamp(18px,5vw,29px)}
.picture{display:block;width:90.78%;max-width:512px;height:auto;margin:1.773% auto 0}
.event-desc,.event-option{font-size:16px;font-weight:700;line-height:1.35}
.event-desc{width:90.78%;margin:1.241% auto 2.482%}
.event-desc.textured{color:#000}
.event-options{width:96.986%;margin:0 auto;display:grid;grid-template-columns:minmax(0,1fr);gap:1px}
.event-option{box-sizing:border-box;min-width:0;padding:4px 8px;text-align:center;min-height:23px}
.event-option.textured{color:#fff;text-shadow:1px 1px #000}
.event-option.on-parchment{color:#000}
.event-option:has(.bm-ready){padding:0 1.463%;min-height:0}
h2,.event-desc,.event-option{white-space:pre-wrap;overflow-wrap:anywhere}
.loc-flag{display:inline-block;height:1em;width:auto;vertical-align:-.1em}
.bm-slot{position:relative;display:block;min-width:0}
.bm-canvas-host{display:none}
.bm-ready>.bm-canvas-host{display:block}
.bm-ready>.bm-fallback{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%);white-space:nowrap}
.bm-canvas{display:block;width:100%;max-width:100%;height:auto}
button{display:block;width:100%;color:inherit;font:inherit;text-shadow:inherit;white-space:inherit;overflow-wrap:inherit;text-align:inherit;
    background:none;border:0;padding:0;cursor:pointer}
button:hover{text-decoration:underline}
button:hover .bm-ready{outline:1px dashed currentColor;outline-offset:2px}
button:focus-visible{outline:2px solid var(--vscode-focusBorder)}
</style></head><body data-event="${eventKey}">
<article>
<div class="event-content">
<div class="event-chrome" aria-hidden="true">
${top ? `<div class="chrome-top" style="${cap(top)}"></div>` : ''}
${middle ? `<div class="chrome-middle" style="${chrome(middle, 'repeat-y')}"></div>` : ''}
</div>
<header class="event-header${top ? ' textured' : ''}">
<h2>${button(title, source(event.titleKey), titleBmId)}</h2>
${picture ? `<img class="picture" width="${picture.width}" height="${picture.height}" alt="" src="${picture.url}">` : ''}
</header>
<p class="event-desc${middle ? ' textured' : ''}">${button(desc, source(event.descKey), descBmId)}</p>
<div class="event-options">${options.map((option, i) =>
        `<div class="${optionClass}"${optionStyle}>${button(option, source(event.options[i].nameKey), optionBmIds[i])}</div>`).join('')}</div>
</div>
${bottom ? `<div aria-hidden="true" style="${cap(bottom)}"></div>` : ''}
</article>
${event.conditionalDesc ? `<p>${button(parseLocFormat(vscode.l10n.t('Conditional description — open script')), event.conditionalDesc)}</p>` : ''}
<script nonce="${nonce}">
const vscode=acquireVsCodeApi();
const eventKey=document.body.dataset.event;
const saved=vscode.getState();
const restoreScroll=()=>{if(saved?.eventKey===eventKey) window.scrollTo(0,saved.scrollTop);};
window.addEventListener('scroll',()=>vscode.setState({eventKey,scrollTop:window.scrollY}),{passive:true});
document.addEventListener('click',e=>{
    const button=e.target.closest('button[data-index]');
    if(button) vscode.postMessage({generation:${generation},index:Number(button.dataset.index)});
});
${bitmapScript}
</script></body></html>`;
    return { html, locations };
}

/** A single explicitly opened preview, pinned to an event identity across document edits. */
export class EventPreviewPanel {
    private panel?: vscode.WebviewPanel;
    private target?: PreviewTarget;
    private request?: vscode.CancellationTokenSource;
    private timer?: ReturnType<typeof setTimeout>;
    private locations: Location[] = [];
    private generation = 0;
    private dirty = false;
    private listeners: vscode.Disposable[] = [];

    private readonly fontRoot: vscode.Uri;

    constructor(private readonly client: () => LanguageClient | undefined, extensionUri: vscode.Uri) {
        this.fontRoot = vscode.Uri.joinPath(extensionUri, 'media', 'fonts');
    }

    async show(target: PreviewTarget): Promise<void> {
        this.invalidate();
        this.target = target;
        if (!this.panel) {
            const panel = vscode.window.createWebviewPanel('paradoxcode.eventPreview', target.id,
                { viewColumn: vscode.ViewColumn.Beside, preserveFocus: true }, { enableScripts: true, localResourceRoots: [this.fontRoot] });
            this.panel = panel;
            panel.onDidDispose(() => this.clear());
            this.listeners.push(panel.onDidChangeViewState(() => {
                if (panel.visible && this.dirty) this.schedule();
            }), panel.webview.onDidReceiveMessage(async message => {
                if (message?.generation !== this.generation || !Number.isSafeInteger(message.index)) return;
                const loc = this.locations[message.index];
                if (!loc) return;
                const doc = await openTextDocumentForNavigation(vscode.Uri.parse(loc.uri));
                const { line, character } = loc.range.start;
                const position = new vscode.Position(line, character);
                await vscode.window.showTextDocument(doc, { viewColumn: vscode.window.visibleTextEditors.find(e => e.viewColumn !== panel.viewColumn)?.viewColumn
                    ?? vscode.ViewColumn.One, selection: new vscode.Range(position, position) });
            }), vscode.workspace.onDidChangeTextDocument(e => {
                if (e.contentChanges.length && (e.document.uri.toString() === this.target?.location.uri || e.document.languageId === 'localisation')) this.schedule();
            }));
        } else {
            this.panel.reveal(this.panel.viewColumn, true);
        }
        this.panel.title = target.id;
        this.panel.webview.html = escapeHtml(vscode.l10n.t('Loading event preview…'));
        await this.refresh();
    }

    /** Refreshes the open preview when preview/game-directory settings change. */
    refreshForSettings(): void {
        if (this.panel && this.target) {
            this.schedule();
        }
    }

    private invalidate(): void {
        this.generation++;
        this.request?.cancel();
        clearTimeout(this.timer);
        this.locations = [];
    }

    private schedule(): void {
        this.invalidate();
        this.dirty = true;
        if (this.panel?.visible) this.timer = setTimeout(() => { void this.refresh(); }, 180);
    }

    private async refresh(): Promise<void> {
        const panel = this.panel;
        const target = this.target;
        if (!panel || !target) return;
        this.invalidate();
        this.dirty = false;
        const generation = this.generation;
        const request = new vscode.CancellationTokenSource();
        this.request = request;
        try {
            const client = this.client();
            if (!client) throw new Error(vscode.l10n.t('The ParadoxCode language server is not running.'));
            const document = await vscode.workspace.openTextDocument(vscode.Uri.parse(target.location.uri));
            if (request.token.isCancellationRequested) return;
            const result = await client.sendRequest('pdc/eventPreview', { textDocument: { uri: document.uri.toString() }, id: target.id }, request.token);
            if (request.token.isCancellationRequested) return;
            const card = parseHoverCardResponse(result)?.card;
            if (card?.kind !== 'event' || !card.event) throw new Error(vscode.l10n.t('Event {0} could not be found unambiguously in its source file.', target.id));
            const page = await eventPage(card, generation, target.location.uri, panel.webview, this.fontRoot);
            if (generation !== this.generation) return;
            this.locations = page.locations;
            panel.webview.html = page.html;
        } catch (error) {
            if (generation === this.generation) panel.webview.html = escapeHtml(error instanceof Error ? error.message : String(error));
        } finally {
            if (this.request === request) this.request = undefined;
            request.dispose();
        }
    }

    private clear(): void {
        this.invalidate();
        this.panel = undefined;
        this.target = undefined;
        this.dirty = false;
        for (const listener of this.listeners.splice(0)) listener.dispose();
    }

    dispose(): void { this.panel?.dispose(); }
}
