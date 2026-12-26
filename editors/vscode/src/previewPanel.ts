import * as fs from 'fs';
import * as path from 'path';
import * as vscode from 'vscode';
import { LanguageClient } from 'vscode-languageclient/node';
import { FRAME_SPRITE, FontAssets, GameAssetStore, findChineseFontMod, findGameDirectory } from './gameAssets';
import { parseLocFormat } from './hoverCards';
import { previewFontFamily, useGameFonts } from './previewFonts';
import { realUriOf } from './transparentLoc';
import { missionPreviewStrings, webviewI18nMessage } from './webviewI18n';
import type { PreviewTarget } from './eventPreviewPanel';

const PREVIEW_VIEW_TYPE = 'paradoxcode.missionPreview';

/** Wire shape of `pdc/missionPreview` (see `pdc::requests`). */
export interface MissionNode {
    tree: number;
    mission: number;
    id: string;
    /** Mission icon sprite name (`icon = mission_x`), or null. */
    icon: string | null;
    /** Derived localisation key (`{id}_title`), always present. */
    titleKey: string;
    /** Resolved localised title, or `null` when no active definition exists. */
    title: { language: string | null; value: string } | null;
    x: number;
    y: number;
    /** UTF-16 LSP range supplied by pdc. */
    sourceRange: SourceRange | null;
    hasError: boolean;
    hasWarning: boolean;
}

export interface MissionArrow {
    glyph: string;
    /** Game sprite name for this glyph, or null when unavailable. */
    texture: string | null;
    /** Tree (series) of the dependent mission the run points into. */
    tree: number;
    /** Tree (series) of the prerequisite mission the run starts from. */
    from: number;
    x: number;
    y: number;
}

export interface MissionGroup {
    tree: number;
    label: string;
    x: number;
    y: number;
    sourceRange: SourceRange | null;
}

export interface MissionExternal {
    tree: number;
    mission: number;
    label: string;
}

export interface MissionPreview {
    /** URI/version of the document used to compute this payload. */
    documentUri: string;
    documentVersion: number;
    nodes: MissionNode[];
    arrows: MissionArrow[];
    groups: MissionGroup[];
    external: MissionExternal[];
    diagnostics: { severity: number; code: string; message: string }[];
}

export interface SourcePosition {
    line: number;
    character: number;
}

export interface SourceRange {
    start: SourcePosition;
    end: SourcePosition;
}

/** Webview messages sent to the renderer. */
type OutboundMessage =
    | { type: 'preview'; payload: MissionPreview; focusMission?: number }
    | { type: 'empty'; message: string }
    | { type: 'error'; message: string }
    /** Localised UI strings; always the first message so no data paint beats it. */
    | ReturnType<typeof webviewI18nMessage>
    /** Sprite pixels and game fonts the renderer asked for, decoded client-side. */
    | { type: 'assets'; textures: Record<string, string | null>; fonts?: FontAssets }
    | {
        type: 'options';
        zoomSensitivity: number;
        showTextures: boolean;
        showExternalPrerequisites: boolean;
        showDiagnostics: boolean;
        gameFonts: boolean;
        fontFamily: string;
    };

/** Webview messages received from the renderer. */
type InboundMessage =
    | { type: 'ready' }
    | { type: 'jump'; uri: string; range: SourceRange | null }
    | { type: 'openGroup'; uri: string; range: SourceRange | null };

/** Mission-tree preview is only meaningful for `.txt` files inside a
 * `missions` folder — the game only loads mission trees from there, and the
 * server parses any top-level block as a series, so rendering other script
 * files produces pseudo trees. Path-based, not language-based, so the preview
 * still works when the editor language assignment did not kick in (e.g. the
 * file opened before the extension was loaded). `[\\/]` matches both
 * separator styles; `common/missions/` also ends with a `/missions/`
 * segment. */
const MISSION_PATH_PATTERN = /[\\/]missions[\\/][^\\/]+\.txt$/i;

function isPreviewDocument(document: vscode.TextDocument): boolean {
    return MISSION_PATH_PATTERN.test(document.uri.fsPath);
}

/** The logical path expected by the server, relative to the workspace root
 * (the same convention `pdc/classifyPaths` uses). `pdcloc://` decoded views
 * mirror their backing `file://` path but `getWorkspaceFolder` only matches
 * `file` URIs, so unwrap the twin before locating the folder. Exported for
 * the extension-host contract test. */
export function logicalPath(document: vscode.TextDocument): string | undefined {
    const uri = realUriOf(document.uri) ?? document.uri;
    const workspace = vscode.workspace.getWorkspaceFolder(uri);
    if (!workspace) {
        return undefined;
    }
    // fsPath is the decoded, native-spelling form; the URI path component
    // would deliver percent-encoded segments (`%20`, `%3A`) the server would
    // then see as literal directory names.
    const relative = path
        .relative(workspace.uri.fsPath, uri.fsPath)
        .split(path.sep)
        .join('/');
    if (relative.startsWith('..') || path.isAbsolute(relative)) {
        return undefined;
    }
    return relative;
}

export class MissionPreviewPanel {
    private static panel: vscode.WebviewPanel | undefined;
    private static requestSequence = 0;
    private static previewUri: string | undefined;
    private static previewVersion: number | undefined;
    private static target: PreviewTarget | undefined;
    private static focusPending = false;
    private static waitingForRenderer = false;
    private static pendingRequest: vscode.CancellationTokenSource | undefined;

    /** Closes the preview panel (extension deactivation). */
    public static dispose(): void {
        MissionPreviewPanel.panel?.dispose();
        MissionPreviewPanel.panel = undefined;
        MissionPreviewPanel.requestSequence += 1;
        MissionPreviewPanel.pendingRequest?.cancel();
        MissionPreviewPanel.pendingRequest?.dispose();
        MissionPreviewPanel.pendingRequest = undefined;
        MissionPreviewPanel.previewUri = undefined;
        MissionPreviewPanel.previewVersion = undefined;
    }

    public static show(extensionUri: vscode.Uri, client?: LanguageClient, target?: PreviewTarget): void {
        MissionPreviewPanel.target = target;
        MissionPreviewPanel.focusPending = !!target;
        if (MissionPreviewPanel.panel) {
            MissionPreviewPanel.panel.reveal(vscode.ViewColumn.Beside, true);
            void MissionPreviewPanel.refresh(client);
            return;
        }

        const panel = vscode.window.createWebviewPanel(
            PREVIEW_VIEW_TYPE,
            vscode.l10n.t('Mission Tree Preview'),
            vscode.ViewColumn.Beside,
            {
                enableScripts: true,
                localResourceRoots: [
                    vscode.Uri.joinPath(extensionUri, 'media'),
                ],
                retainContextWhenHidden: true,
            },
        );
        // Like Markdown's "Open Preview to the Side": always open in a new
        // column next to the source editor and keep focus on the editor.
        panel.reveal(vscode.ViewColumn.Beside, true);
        MissionPreviewPanel.panel = panel;
        MissionPreviewPanel.waitingForRenderer = true;
        panel.onDidDispose(() => {
            if (MissionPreviewPanel.panel === panel) {
                MissionPreviewPanel.pendingRequest?.cancel();
                MissionPreviewPanel.requestSequence += 1;
                MissionPreviewPanel.panel = undefined;
            }
        });

        panel.webview.onDidReceiveMessage((message: InboundMessage) => {
            switch (message.type) {
                case 'ready':
                    MissionPreviewPanel.waitingForRenderer = false;
                    MissionPreviewPanel.post(panel, webviewI18nMessage(missionPreviewStrings()));
                    void MissionPreviewPanel.refresh(client);
                    return;
                case 'jump':
                case 'openGroup':
                    void MissionPreviewPanel.jump(message.uri, message.range);
                    return;
            }
        });

        panel.webview.html = MissionPreviewPanel.html(panel.webview, extensionUri);
    }

    /** Fetches the mission layout for the active EU4 document from pdc and
     * pushes it to the webview. No-ops when the panel is closed. */
    public static async refresh(client?: LanguageClient): Promise<void> {
        const panel = MissionPreviewPanel.panel;
        if (!panel || MissionPreviewPanel.waitingForRenderer) {
            return;
        }
        MissionPreviewPanel.postOptions(panel);
        const requestId = ++MissionPreviewPanel.requestSequence;
        MissionPreviewPanel.pendingRequest?.cancel();
        // The preview pins to the most recently focused mission document:
        // focusing a non-mission file keeps the pinned tree on screen instead
        // of clearing it, while focusing another mission document re-targets
        // the preview. The pinned document stays eligible only while its tab
        // is still open; once closed, the preview falls back to judging the
        // active editor (usually landing on the empty-state hint). Picking any
        // other open document would silently re-target the preview.
        const active = vscode.window.activeTextEditor?.document;
        const pinned = MissionPreviewPanel.previewUri === undefined
            ? undefined
            : vscode.workspace.textDocuments.find(
                  (document) =>
                      document.uri.toString() === MissionPreviewPanel.previewUri,
              );
        const requested = MissionPreviewPanel.focusPending && MissionPreviewPanel.target
            ? vscode.workspace.textDocuments.find(doc => doc.uri.toString() === MissionPreviewPanel.target?.location.uri)
            : undefined;
        const editor = requested ?? (active !== undefined && isPreviewDocument(active) ? active : pinned ?? active);
        if (!editor || !isPreviewDocument(editor)) {
            MissionPreviewPanel.post(panel, {
                type: 'empty',
                message: editor
                    ? vscode.l10n.t(
                        'Mission tree preview only renders .txt files inside a missions folder.\n\n'
                        + 'active: {0}',
                        editor.uri.fsPath,
                    )
                    : vscode.l10n.t('Open a .txt file inside a missions folder and focus it to preview its mission tree.'),
            });
            return;
        }
        const documentUri = editor.uri.toString();
        const documentVersion = editor.version;
        if (MissionPreviewPanel.target && MissionPreviewPanel.target.location.uri !== documentUri) {
            MissionPreviewPanel.target = undefined;
            MissionPreviewPanel.focusPending = false;
        }
        const logical = logicalPath(editor) ?? MissionPreviewPanel.target?.path;
        if (!logical) {
            MissionPreviewPanel.post(panel, {
                type: 'error',
                message: vscode.l10n.t('The mission file must live inside the workspace root.'),
            });
            return;
        }
        if (!client) {
            MissionPreviewPanel.post(panel, {
                type: 'error',
                message: vscode.l10n.t('The ParadoxCode language server is not running.'),
            });
            return;
        }
        const cancellation = new vscode.CancellationTokenSource();
        MissionPreviewPanel.pendingRequest = cancellation;
        try {
            const payload = (await client.sendRequest(
                'pdc/missionPreview',
                {
                    path: logical,
                    text: editor.getText(),
                    uri: documentUri,
                    version: documentVersion,
                },
                cancellation.token,
            )) as MissionPreview;
            // A response is only useful when it still describes the document/version that was
            // captured.  This prevents a slow preview request from repainting a newer edit.
            if (requestId !== MissionPreviewPanel.requestSequence || panel !== MissionPreviewPanel.panel) {
                return;
            }
            const current = vscode.workspace.textDocuments.find(
                (document) => document.uri.toString() === documentUri,
            );
            if (!current || current.version !== documentVersion) {
                return;
            }
            MissionPreviewPanel.previewUri = documentUri;
            MissionPreviewPanel.previewVersion = documentVersion;
            let focusMission: number | undefined;
            const target = MissionPreviewPanel.target;
            if (MissionPreviewPanel.focusPending && target) {
                const matches = payload.nodes.filter(n => n.id.toLowerCase() === target.id.toLowerCase());
                const pos = target.location.range.start;
                const match = matches.length === 1 ? matches[0] : matches.find(n =>
                    n.sourceRange?.start.line === pos.line && n.sourceRange.start.character === pos.character);
                if (match) focusMission = payload.nodes.indexOf(match);
                else void vscode.window.showInformationMessage(vscode.l10n.t('Mission {0} is no longer at this location.', target.id));
                MissionPreviewPanel.focusPending = false;
            }
            MissionPreviewPanel.post(panel, { type: 'preview', payload, focusMission });
            void MissionPreviewPanel.postAssets(panel, payload, requestId);
        } catch (error) {
            if (cancellation.token.isCancellationRequested || requestId !== MissionPreviewPanel.requestSequence || panel !== MissionPreviewPanel.panel) {
                return;
            }
            MissionPreviewPanel.post(panel, {
                type: 'error',
                message: error instanceof Error ? error.message : String(error),
            });
        } finally {
            if (MissionPreviewPanel.pendingRequest === cancellation) {
                MissionPreviewPanel.pendingRequest = undefined;
            }
            cancellation.dispose();
        }
    }

    private static post(panel: vscode.WebviewPanel, message: OutboundMessage): void {
        void panel.webview.postMessage(message);
    }

    /** Client-side asset store, rebuilt when its source directories change. */
    private static assetStore: GameAssetStore | undefined;
    private static assetStoreKey: string | undefined;
    private static assetConfigurationKey: string | undefined;
    private static assetDiscoveryTime = 0;
    /** Fonts are large payloads: post them once per store generation and panel. */
    private static postedFonts: { panel: vscode.WebviewPanel; key: string } | undefined;
    /** Tracks the URLs actually posted to this panel, independently of the decode cache. */
    private static postedTextures: { panel: vscode.WebviewPanel; urls: Map<string, string> } | undefined;

    /** Builds the shared client-side asset store, rebuilt when its source
     * directories change. Shared with the hover texture preview middleware. */
    public static store(): GameAssetStore {
        const config = vscode.workspace.getConfiguration('paradoxcode');
        const gameFonts = useGameFonts(config);
        const configuredGame = config.get<string>('gameDirectory', '');
        const configuredFont = config.get<string>('preview.chineseFontMod', '');
        const configuredMod = config.get<string>('modDirectory', '');
        const folders = (vscode.workspace.workspaceFolders ?? []).map((folder) => folder.uri.fsPath);
        const configurationKey = JSON.stringify([configuredGame, configuredFont, configuredMod, gameFonts, folders]);
        const now = Date.now();
        // Workshop discovery performs synchronous filesystem reads. Keep it
        // off every hover, completion resolve and preview edit; periodically
        // discover newly installed fonts while settings changes take effect immediately.
        if (MissionPreviewPanel.assetStore && MissionPreviewPanel.assetConfigurationKey === configurationKey
            && now - MissionPreviewPanel.assetDiscoveryTime < 30_000) {
            return MissionPreviewPanel.assetStore;
        }
        const gameDirectory = findGameDirectory(configuredGame) ?? '';
        // The Chinese bitmap font is not shipped with the game: resolve the
        // mod that remaps vic_18 (setting override > newest workshop match).
        const chineseFontDirectory = gameFonts
            ? findChineseFontMod(gameDirectory || undefined, configuredFont)
            : undefined;
        // The mod side of the texture lookup: an explicit mod directory,
        // else the workspace folders — the same roots the server treats as
        // the Project source root.
        const modRoots: string[] = [];
        const modDirectory = config.get<string>('modDirectory', '');
        if (modDirectory.trim() !== '') {
            modRoots.push(modDirectory);
        }
        for (const folder of vscode.workspace.workspaceFolders ?? []) {
            modRoots.push(folder.uri.fsPath);
        }
        const uniqueModRoots = [...new Set(modRoots)];
        const key = `${gameDirectory}\0${chineseFontDirectory ?? ''}\0${uniqueModRoots.join('\0')}`;
        if (!MissionPreviewPanel.assetStore || MissionPreviewPanel.assetStoreKey !== key) {
            MissionPreviewPanel.assetStore = new GameAssetStore(
                gameDirectory || undefined,
                chineseFontDirectory,
                uniqueModRoots,
            );
            MissionPreviewPanel.assetStoreKey = key;
        }
        MissionPreviewPanel.assetConfigurationKey = configurationKey;
        MissionPreviewPanel.assetDiscoveryTime = now;
        return MissionPreviewPanel.assetStore;
    }

    /** Decodes referenced sprites and flags on the client and posts changed URLs. */
    private static async postAssets(
        panel: vscode.WebviewPanel,
        payload: MissionPreview,
        requestId: number,
    ): Promise<void> {
        const wanted = new Set<string>([FRAME_SPRITE]);
        const tags = new Set<string>();
        for (const node of payload.nodes) {
            if (node.icon) {
                wanted.add(node.icon);
            }
            if (node.title?.value.includes('@')) {
                for (const { flag } of parseLocFormat(node.title.value).segments) {
                    if (flag) tags.add(flag);
                }
            }
        }
        for (const arrow of payload.arrows) {
            if (arrow.texture) {
                wanted.add(arrow.texture);
            }
        }
        const store = MissionPreviewPanel.store();
        const fontsKey = MissionPreviewPanel.assetStoreKey ?? '';
        const [sprites, flagUrls] = await Promise.all([
            store.spriteUrls([...wanted], wanted),
            store.flagUrls(tags),
        ]);
        const config = vscode.workspace.getConfiguration('paradoxcode');
        const gameFonts = useGameFonts(config);
        let fonts: FontAssets | undefined;
        if (
            gameFonts &&
            (!MissionPreviewPanel.postedFonts ||
                MissionPreviewPanel.postedFonts.panel !== panel ||
                MissionPreviewPanel.postedFonts.key !== fontsKey)
        ) {
            const loaded = await store.loadFonts();
            if (loaded.english || loaded.chinese) {
                fonts = loaded;
            }
        }
        if (MissionPreviewPanel.panel !== panel || MissionPreviewPanel.requestSequence !== requestId) {
            return;
        }
        if (gameFonts) {
            MissionPreviewPanel.postedFonts = { panel, key: fontsKey };
        }
        const delivered = MissionPreviewPanel.postedTextures?.panel === panel
            ? MissionPreviewPanel.postedTextures.urls
            : new Map<string, string>();
        for (const [tag, url] of flagUrls) {
            sprites[`@${tag}`] = url;
        }
        const textures: Record<string, string | null> = {};
        for (const [name, url] of Object.entries(sprites)) {
            if (delivered.get(name) !== url) {
                textures[name] = url;
                delivered.set(name, url);
            }
        }
        for (const name of delivered.keys()) {
            if (name.startsWith('@') && !Object.hasOwn(sprites, name)) {
                textures[name] = null;
                delivered.delete(name);
            }
        }
        MissionPreviewPanel.postedTextures = { panel, urls: delivered };
        if (Object.keys(textures).length === 0 && !fonts) {
            return;
        }
        MissionPreviewPanel.post(panel, { type: 'assets', textures, fonts });
    }

    private static postOptions(panel: vscode.WebviewPanel): void {
        const config = vscode.workspace.getConfiguration('paradoxcode');
        MissionPreviewPanel.post(panel, {
            type: 'options',
            zoomSensitivity: config.get<number>('preview.zoomSensitivity', 1),
            showTextures: config.get<boolean>('preview.showTextures', true),
            showExternalPrerequisites: config.get<boolean>('preview.showExternalPrerequisites', true),
            showDiagnostics: config.get<boolean>('preview.showDiagnostics', true),
            gameFonts: useGameFonts(config),
            fontFamily: previewFontFamily(config),
        });
    }

    private static async jump(
        uri: string,
        sourceRange: SourceRange | null,
    ): Promise<void> {
        if (uri && MissionPreviewPanel.previewUri && uri !== MissionPreviewPanel.previewUri) {
            return;
        }
        let editor = vscode.window.visibleTextEditors.find(
            (candidate) => candidate.document.uri.toString() === uri,
        );
        if (!editor) {
            try {
                const document = await vscode.workspace.openTextDocument(vscode.Uri.parse(uri));
                editor = await vscode.window.showTextDocument(document, vscode.ViewColumn.One, false);
            } catch (error) {
                const message = error instanceof Error ? error.message : String(error);
                void vscode.window.showWarningMessage(
                    vscode.l10n.t('ParadoxCode: could not open mission source: {0}', message),
                );
                return;
            }
        }
        if (MissionPreviewPanel.previewVersion !== undefined && editor.document.version !== MissionPreviewPanel.previewVersion) {
            void vscode.window.showInformationMessage(
                vscode.l10n.t('ParadoxCode: the mission preview is out of date; edit refresh is still pending.'),
            );
            return;
        }
        if (!sourceRange) {
            void vscode.window.showWarningMessage(
                vscode.l10n.t('ParadoxCode: the language server did not return a UTF-16 source range for this item.'),
            );
            return;
        }
        const range = new vscode.Range(
            new vscode.Position(sourceRange.start.line, sourceRange.start.character),
            new vscode.Position(sourceRange.end.line, sourceRange.end.character),
        );
        editor.selection = new vscode.Selection(range.start, range.end);
        editor.revealRange(range, vscode.TextEditorRevealType.InCenterIfOutsideViewport);
    }

    private static html(webview: vscode.Webview, extensionUri: vscode.Uri): string {
        const template = fs.readFileSync(
            path.join(extensionUri.fsPath, 'media', 'index.html'),
            'utf8',
        );
        const styleUri = webview.asWebviewUri(
            vscode.Uri.joinPath(extensionUri, 'media', 'style.css'),
        );
        const locFormatUri = webview.asWebviewUri(
            vscode.Uri.joinPath(extensionUri, 'media', 'loc-format.js'),
        );
        const scriptUri = webview.asWebviewUri(
            vscode.Uri.joinPath(extensionUri, 'media', 'renderer.js'),
        );
        return template
            .replaceAll('{{cspSource}}', webview.cspSource)
            .replaceAll('{{styleUri}}', styleUri.toString())
            .replaceAll('{{locFormatUri}}', locFormatUri.toString())
            .replaceAll('{{scriptUri}}', scriptUri.toString());
    }
}
