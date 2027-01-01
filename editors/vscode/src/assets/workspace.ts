import * as path from 'node:path';
import * as vscode from 'vscode';
import { GameAssetStore, findChineseFontMod, findGameDirectory } from '../assets';
import { useGameFonts } from '../preview/fonts';
import { assetLayers, type WorkspaceFileRoot } from '../workspaceModel';

let layers: ReturnType<typeof assetLayers> | undefined;
let rootsKey: string | undefined;
let cached: { key: string; until: number; font?: string; game?: string; store: GameAssetStore } | undefined;

export function invalidateAssets(): void {
    cached = undefined;
}

export function setAssetRoots(roots: WorkspaceFileRoot[] | undefined): boolean {
    const key = JSON.stringify(roots);
    if (key === rootsKey) return false;
    rootsKey = key;
    layers = roots && assetLayers(roots);
    invalidateAssets();
    return true;
}

/** All preview, completion, hover and picker consumers share one generation. */
export function workspaceAssets(): GameAssetStore {
    const config = vscode.workspace.getConfiguration('paradoxcode');
    const base = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
    const resolve = (key: string) => {
        const value = config.get<string>(key, '').trim();
        return value && base ? path.resolve(base, value) : value;
    };
    // The local fallback is for offline tools before a client has supplied its layers.
    const mod = resolve('workspace.modDirectory') || base;
    const configuredGame = resolve('game.directory');
    const configuredFont = resolve('preview.chineseFontMod');
    const gameFonts = useGameFonts(config);
    const vanillaMode = config.get('vanilla.mode', 'auto');
    const key = JSON.stringify([mod, configuredGame, configuredFont, gameFonts, vanillaMode]);
    const now = Date.now();
    if (cached?.key === key && cached.until > now) return cached.store;
    const game = layers ? layers.game
        : vanillaMode === 'auto' ? findGameDirectory(configuredGame) : undefined;
    const font = gameFonts ? findChineseFontMod(game, configuredFont) : undefined;
    const store = cached?.key === key && cached.font === font && cached.game === game
        ? cached.store : new GameAssetStore(game, font, layers?.mods ?? (mod ? [mod] : []), layers?.masks);
    cached = { key, game, font, store, until: now + 30_000 };
    return store;
}

/** Watch only live asset directories. Cached dependencies are refreshed explicitly. */
export class AssetWatchers implements vscode.Disposable {
    private watchers: vscode.FileSystemWatcher[] = [];
    private timer?: ReturnType<typeof setTimeout>;

    constructor(private readonly refresh: () => void) {}

    update(roots?: WorkspaceFileRoot[]): boolean {
        if (!setAssetRoots(roots)) return false;
        this.clear();
        for (const root of roots ?? []) {
            if (root.source !== 'live') continue;
            const watcher = vscode.workspace.createFileSystemWatcher(
                new vscode.RelativePattern(vscode.Uri.file(root.path), '{interface/**/*.gfx,gfx/**/*.{tga,dds,png,fnt}}'));
            const changed = () => {
                invalidateAssets();
                clearTimeout(this.timer);
                this.timer = setTimeout(this.refresh, 250);
            };
            watcher.onDidCreate(changed);
            watcher.onDidChange(changed);
            watcher.onDidDelete(changed);
            this.watchers.push(watcher);
        }
        return true;
    }

    private clear(): void {
        clearTimeout(this.timer);
        for (const watcher of this.watchers) watcher.dispose();
        this.watchers = [];
    }

    dispose(): void {
        this.clear();
        setAssetRoots(undefined);
    }
}
