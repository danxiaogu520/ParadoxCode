import * as vscode from 'vscode';
import { realUriOf, navigationUri, PDCLOC_SCHEME, openTextDocumentForNavigation } from './localisation/transparent';
import { pathRelative, globToRegExp } from './paths';
import {
    LanguageClient,
    LanguageClientOptions,
    HoverRequest,
    type Hover as ProtocolHover,
} from 'vscode-languageclient/node';
import { localisationSync } from './localisation/sync';
import { attachFollowupCompletionTrigger, attachSpritePreviewDocumentation } from './completion';
import { LOCALISATION_LANGUAGE_ID } from './settings';
import { MissionPreviewPanel } from './preview/panel';
import { parsePreviewTarget } from './preview/event';
import {
    insertHoverSection,
    extractSpriteHoverName,
    markdownFromHoverContents,
    texturefileHoverMarkdown,
    texturefileValueAt,
    appendTextureSection,
} from './hover/textures';
import { type HoverCardWire, parseHoverCardResponse } from './hover/cards';
import * as path from 'path';
import { normalizeTexturePath } from './assets';

function diagnosticIgnorePatterns(): string[] {
    return vscode.workspace
        .getConfiguration('paradoxcode')
        .get<string[]>('diagnosticIgnoreFiles', [])
        .filter((value): value is string => typeof value === 'string' && value.length > 0);
}

/** Workspace-relative diagnostic path (forward slashes; full path when
 * outside every folder). `pdcloc://` decoded views mirror their backing
 * `file://` path but `getWorkspaceFolder` only matches `file` URIs, so the
 * twin is unwrapped first and ignore patterns keep matching the logical
 * path. Exported for the extension-host contract test. */
export function relativeDiagnosticPath(uri: vscode.Uri): string {
    const real = realUriOf(uri) ?? uri;
    const folder = vscode.workspace.getWorkspaceFolder(real);
    if (!folder) {
        return real.fsPath.replace(/\\/g, '/');
    }
    return pathRelative(folder.uri.fsPath, real.fsPath);
}

/** Reads the completion sprite-preview switch (on unless opted out). */
function completionSpritePreview(): boolean {
    return vscode.workspace
        .getConfiguration('paradoxcode.completion')
        .get<boolean>('iconPreview', true);
}

export function clientMiddleware(
    getClient: () => LanguageClient,
    activeClient: () => LanguageClient | undefined,
    log: vscode.LogOutputChannel,
): NonNullable<LanguageClientOptions['middleware']> {
    return {
        ...localisationSync(getClient, log),
        provideCompletionItem(document, position, context, token, next) {
            return Promise.resolve(next(document, position, context, token)).then((result) => {
                if (!result) {
                    return result;
                }
                const items = Array.isArray(result) ? result : result.items;
                for (const item of items) {
                    attachFollowupCompletionTrigger(item, document.uri.toString(), document.languageId === LOCALISATION_LANGUAGE_ID);
                }
                return result;
            });
        },
        resolveCompletionItem(item, token, next) {
            return Promise.resolve(next(item, token)).then(async (resolved) => {
                if (resolved) {
                    // VS Code may resolve an item before applying it. Re-attach the command to
                    // the resolved object because the server's resolve response is authoritative.
                    attachFollowupCompletionTrigger(resolved);
                    if (completionSpritePreview()) {
                        // A resolved label naming a sprite gains the decoded
                        // first-frame image in its documentation; resolve fires
                        // per displayed item, so nothing is decoded up front.
                        // Awaited, because VS Code snapshots the item when this
                        // promise settles — a later mutation would be lost.
                        await attachSpritePreviewDocumentation(resolved, MissionPreviewPanel.store())
                            .catch(() => undefined);
                    }
                }
                return resolved;
            });
        },
        async provideHover(document, position, token) {
            const languageClient = getClient();
            let result;
            try {
                result = await languageClient.sendRequest(HoverRequest.type,
                    languageClient.code2ProtocolConverter.asTextDocumentPositionParams(document, position), token);
            } catch (error) {
                return languageClient.handleFailedRequest(HoverRequest.type, token, error, null);
            }
            if (token.isCancellationRequested) return null;
            const hover = languageClient.protocol2CodeConverter.asHover(result);
            const markdown = hover && hoverMarkdownString(hover);
            if (markdown) {
                // Server source links use a line fragment. Choose the decoded document before
                // VS Code opens the link so the automatic tab switch cannot race the selection.
                markdown.value = markdown.value.replace(/\]\(((?:file|pdcloc):[^\s)]+)\)/g, (link, destination: string) => {
                    const source = vscode.Uri.parse(destination);
                    if (!/^L\d+(?:,\d+)?$/.test(source.fragment)) return link;
                    const target = navigationUri(source.with({ fragment: '' }));
                    return target.scheme === PDCLOC_SCHEME
                        ? `](${hoverSourceUrl(markdown, target.with({ fragment: source.fragment }))})`
                        : link;
                });
            }
            const target = parsePreviewTarget((result as (ProtocolHover & { pdcPreview?: unknown }) | null)?.pdcPreview);
            const config = vscode.workspace.getConfiguration('paradoxcode.hover', document.uri);
            if (target && hover) {
                if (markdown && config.get(target.kind === 'event' ? 'eventCard' : 'missionCard', true)) {
                    const command = target.kind === 'event' ? 'paradoxcode.previewEvent' : 'paradoxcode.locateMission';
                    const label = target.kind === 'event' ? vscode.l10n.t('Preview Event') : vscode.l10n.t('Locate in Mission Tree');
                    const args = encodeURIComponent(JSON.stringify([target])).replace(/[()]/g, c => '%' + c.charCodeAt(0).toString(16));
                    markdown.value = insertHoverSection(markdown.value, `[${label}](command:${command}?${args})`);
                    const enabledCommands = typeof markdown.isTrusted === 'object' ? markdown.isTrusted.enabledCommands : [];
                    markdown.isTrusted = { enabledCommands: [...enabledCommands, command] };
                }
                return hover;
            }
            if (!config.get('texturePreview', true)) return hover;
            const range = document.getWordRangeAtPosition(position, /"[^"\r\n]+\.(?:dds|tga|png|bmp|fx)"|[\w.\/\\-]+/i);
            const word = range && document.getText(range).replace(/^"|"$/g, '');
            const sprite = hover && extractSpriteHoverName(hoverMarkdownString(hover)?.value ?? '');
            if (!sprite && !(word && (/^GFX_/i.test(word) || /\.(?:dds|tga|png|bmp|fx)$/i.test(word)))) return hover;
            return augmentHoverTexturePreview(activeClient(), document, position, hover, token);
        },
        handleDiagnostics(uri, diagnostics, next) {
            const config = vscode.workspace.getConfiguration('paradoxcode');
            const ignoredCodes = new Set(
                config
                    .get<string[]>('diagnosticIgnoreCodes', [])
                    .filter((value): value is string => typeof value === 'string'),
            );
            const patterns = diagnosticIgnorePatterns().map(globToRegExp);
            const relative = relativeDiagnosticPath(uri);
            const filtered = diagnostics.filter((diagnostic) => {
                const code = diagnostic.code === undefined ? undefined : String(diagnostic.code);
                if (code && ignoredCodes.has(code)) {
                    return false;
                }
                return !patterns.some((pattern) => pattern.test(relative) || pattern.test(uri.fsPath));
            });
            if (config.get<boolean>('diagnosticLogging', false)) {
                log.appendLine(
                    `[diagnostics] ${relative}: ${filtered.length}/${diagnostics.length} published`,
                );
            }
            next(uri, filtered);
        },
    };
}

export const OPEN_HOVER_LOCALISATION = 'paradoxcode.localisation.openHoverSource';

function hoverSourceUrl(markdown: vscode.MarkdownString, uri: vscode.Uri): string {
    if (uri.scheme === PDCLOC_SCHEME) {
        markdown.isTrusted = { enabledCommands: [OPEN_HOVER_LOCALISATION] };
        const args = encodeURIComponent(JSON.stringify([uri.toString()]));
        return `command:${OPEN_HOVER_LOCALISATION}?${args.replaceAll('(', '%28').replaceAll(')', '%29')}`;
    }
    return uri.toString().replaceAll('(', '%28').replaceAll(')', '%29');
}

export async function openHoverLocalisation(value: unknown): Promise<void> {
    if (typeof value !== 'string') return;
    const uri = vscode.Uri.parse(value);
    const real = realUriOf(uri.with({ fragment: '' }));
    const match = /^L(\d+)(?:,(\d+))?$/.exec(uri.fragment);
    if (!real || !match || !/(?:^|\/)localisation\/.*\.yml$/i.test(real.path)) return;
    const line = Number(match[1]);
    const column = Number(match[2] ?? 1);
    if (!Number.isSafeInteger(line) || line < 1 || !Number.isSafeInteger(column) || column < 1) return;
    const document = await openTextDocumentForNavigation(real);
    const position = new vscode.Position(line - 1, column - 1);
    await vscode.window.showTextDocument(document, { selection: new vscode.Range(position, position) });
}

/** Returns the markdown string of a hover whose contents the language
 * server produced as MarkupContent markdown (pdc's only hover shape). */
function hoverMarkdownString(hover: vscode.Hover): vscode.MarkdownString | undefined {
    return markdownFromHoverContents(hover.contents) as vscode.MarkdownString | undefined;
}

/** Timeout for `pdc/hoverCard`: hover must answer, never hang. */
const HOVER_CARD_TIMEOUT_MS = 1500;

function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
    return new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error(`request timed out after ${ms}ms`)), ms);
        promise.then(
            (value) => {
                clearTimeout(timer);
                resolve(value);
            },
            (error) => {
                clearTimeout(timer);
                reject(error);
            },
        );
    });
}

/** Look up the texture for a direct sprite or file reference, including dependency overrides. */
async function requestHoverCard(
    server: LanguageClient | undefined,
    document: vscode.TextDocument,
    position: vscode.Position,
    token: vscode.CancellationToken,
): Promise<HoverCardWire | undefined> {
    if (!server) {
        return undefined;
    }
    try {
        const payload = await withTimeout(
            server.sendRequest('pdc/hoverCard', {
                textureOnly: true,
                textDocument: { uri: document.uri.toString() },
                position: { line: position.line, character: position.character },
            }, token),
            HOVER_CARD_TIMEOUT_MS,
        );
        return parseHoverCardResponse(payload)?.card;
    } catch {
        return undefined;
    }
}

/** Appends a markdown section to the server hover (standalone when absent). */
function combineHoverMarkdown(
    hover: vscode.Hover | null | undefined,
    section: string,
): vscode.Hover | null {
    const markdown = hover ? hoverMarkdownString(hover) : undefined;
    if (hover && markdown) {
        markdown.value = insertHoverSection(markdown.value, section);
        return hover;
    }
    if (hover) {
        // A non-markdown server hover keeps its own shape untouched.
        return hover;
    }
    const standalone = new vscode.MarkdownString(section);
    return new vscode.Hover(standalone);
}

/** Render the resolved texture inline, with the legacy resolver as a fallback. */
async function augmentHoverWithCard(
    hover: vscode.Hover | null | undefined,
    card: HoverCardWire,
): Promise<vscode.Hover | null | undefined> {
    if (card.kind !== 'sprite' && card.kind !== 'texture') return undefined;
    const asset = card.asset;
    if (!asset) {
        return undefined;
    }
    const store = MissionPreviewPanel.store();
    const image = await store.textureFile(asset.path);
    if (!image) {
        return undefined;
    }
    const section = texturefileHoverMarkdown({
        name: asset.sprite ?? path.basename(asset.path),
        rel: asset.logicalPath ?? path.basename(asset.path),
        url: image.url,
        width: image.width,
    });
    return combineHoverMarkdown(hover, section);
}

/**
 * Appends decoded texture previews to hovers. The server's structured
 * hover card (mission/sprite/texture) is preferred; when the protocol is
 * unavailable the legacy paths take over: sprite symbol hovers get a
 * `#### Texture` section and a hovered `texturefile` value in a `.gfx`
 * file gets the preview appended to the server's semantic hover or as a
 * standalone section. Every failure degrades to the untouched server
 * hover — the preview must never fail.
 */
async function augmentHoverTexturePreview(
    server: LanguageClient | undefined,
    document: vscode.TextDocument,
    position: vscode.Position,
    hover: vscode.Hover | null | undefined,
    token: vscode.CancellationToken,
): Promise<vscode.Hover | null | undefined> {
    const card = await requestHoverCard(server, document, position, token);
    if (token.isCancellationRequested) return null;
    if (card) {
        const handled = await augmentHoverWithCard(hover, card);
        if (handled !== undefined) return handled;
    }
    if (document.uri.fsPath.toLowerCase().endsWith('.gfx')) {
        const value = texturefileValueAt(document.lineAt(position.line).text, position.character);
        if (value !== undefined) {
            const rel = normalizeTexturePath(value);
            const store = MissionPreviewPanel.store();
            const file = rel === '' ? undefined : store.resolveTexture(rel);
            const image = file ? await store.textureFile(file) : undefined;
            if (file && image) {
                const section = texturefileHoverMarkdown({
                    name: path.basename(rel),
                    rel,
                    url: image.url,
                    width: image.width,
                });
                return combineHoverMarkdown(hover, section);
            }
            // No decodable preview (missing or unhandled format): the server
            // hover already reports resolution, so pass it through.
            return hover ?? null;
        }
    }
    if (hover) {
        const markdown = hoverMarkdownString(hover);
        const name = markdown ? extractSpriteHoverName(markdown.value) : undefined;
        if (!markdown || !name) {
            return hover;
        }
        // Only sprite hovers pay for the asset store (its generation key
        // probes the workshop font-mod directory); everything else returns
        // the server hover untouched.
        const store = MissionPreviewPanel.store();
        const entry = store.spriteTexture(name);
        const file = entry ? store.resolveTexture(entry.textureFile) : undefined;
        const image = file ? await store.textureFile(file) : undefined;
        if (!entry || !image) {
            return hover;
        }
        markdown.value = appendTextureSection(markdown.value, {
            name,
            rel: entry.textureFile,
            url: image.url,
            width: image.width,
        });
        return hover;
    }
    return hover ?? null;
}
