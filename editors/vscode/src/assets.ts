// Extension-host game-asset pipeline for the mission preview and hover
// texture previews.
//
// The language server stays text-only: every pixel the preview draws —
// interface sprites (frame, arrows, mission icons) and the game's bitmap
// fonts — is read, decoded, and cached here in the extension host, then
// shipped to the webview as one-shot `data:image/png;base64,` payloads (or,
// for hovers, embedded into the tooltip markdown).
//
// The DDS decoder, the `.gfx` sprite index, and the PNG encoder are ports of
// the former Rust implementation (`crates/game/src/eu4/mission/texture/`);
// the TGA decoder and BMFont (`.fnt`) parser are new — vanilla English font
// atlases are uncompressed TGA and both game fonts are BMFont text format.

import * as fs from 'fs';
import * as path from 'path';
import {
    type CataloguedSprite,
    type BitmapFontEntry,
    type IconPreview,
    type TextureImageData,
    type SpriteEntry,
    normalizeTexturePath,
    extensionDriftSpelling,
    probeFile,
    normalizeFontBasePath,
    buildBitmapFontIndex,
    buildSpriteIndex,
    MAX_SPRITE_INDEX_FILES,
} from './assets/sprites';
import {
    type DecodedImage,
    cropFirstFrame,
    pngDataUrl,
    MAX_TEXTURE_DIMENSION,
    decodeAtlasImage,
} from './assets/image';
import { type FontRaster, type FontAssets, type FontBook, parseBmFont, type BmFont } from './assets/fonts';

export {
    EVENT_TITLE_FONT,
    EVENT_DESC_FONT,
    EVENT_OPTION_FONT,
    type BmChar,
    type BmFont,
    parseBmFont,
    type FontPayload,
    type SubsetFontPayload,
    buildSubsetFontPayload,
    type FontAssets,
    type FontRaster,
    type FontBook,
} from './assets/fonts';
export {
    AssetDecodeError,
    type DecodedImage,
    decodeDds,
    decodeTga,
    decodeAtlasImage,
    encodePng,
    pngDataUrl,
    cropFirstFrame,
} from './assets/image';
export {
    type SpriteEntry,
    type CataloguedSprite,
    type IconPreview,
    isMissionIconSprite,
    type TextureImageData,
    normalizeTexturePath,
    parseGfxSprites,
    buildSpriteIndex,
    type BitmapFontEntry,
    parseGfxBitmapFonts,
    buildBitmapFontIndex,
} from './assets/sprites';
export { findSteamLibraries, findGameDirectory, findChineseFontMod } from './assets/discovery';

/** Sprite name of the mission-node frame texture (from `countrymissionsview.gfx`). */
export const FRAME_SPRITE = 'GFX_mission_icons_frame';
/** Maximum single asset file size read from disk (guards hostile files; large
 * Chinese font atlases such as 3072×4096 DXT5 `zh-hans-24.dds` are ~12.6 MiB). */
const MAX_ASSET_BYTES = 24 * 1024 * 1024;

/** Cached client-side bitmap-font renderer script (`media/event.js`). */
let cachedEventPreviewScript: string | undefined;

/** Returns the browser-ready event bitmap-font renderer script for inline
 * webview embedding (cached after first read). */
export function loadEventPreviewScript(): string {
    if (cachedEventPreviewScript === undefined) {
        cachedEventPreviewScript = fs.readFileSync(
            path.join(__dirname, '..', 'media', 'event.js'),
            'utf8',
        );
    }
    return cachedEventPreviewScript;
}

/**
 * Loads and caches preview assets (interface sprites and bitmap fonts) for
 * one game installation plus an optional Chinese font mod directory.
 *
 * All results are cached by file mtime so repeated preview refreshes stay
 * cheap, and every failure degrades to `undefined` — a preview must never
 * fail because an asset is missing.
 */
export class GameAssetStore {
    private readonly gameDirectory: string | undefined;
    private readonly chineseFontDirectory: string | undefined;
    /** Mod roots in descending server priority (project first). */
    private readonly modRoots: readonly string[];
    private spriteIndex: Map<string, CataloguedSprite> | undefined;
    private foldedSpriteIndex: Map<string, CataloguedSprite> | undefined;
    private readonly alternateTextures = new Map<string, string | undefined>();
    private vanillaFontIndex: Map<string, BitmapFontEntry> | undefined;
    private modFontIndex: Map<string, BitmapFontEntry> | undefined;
    private chineseFontIndex: Map<string, BitmapFontEntry> | undefined;
    private readonly spriteCache = new Map<string, { modified: number; url: string }>();
    private readonly iconUrlCache = new Map<string, { modified: number; preview: IconPreview }>();
    private readonly textureFileCache = new Map<string, { modified: number; image: TextureImageData }>();
    private readonly textureRasterCache = new Map<string, { modified: number; image: DecodedImage }>();
    private readonly namedRasterCache = new Map<string, { modified: string; raster: FontRaster }>();
    private readonly namedRasterInFlight = new Map<string, Promise<FontRaster | undefined>>();
    private fontCache: { modified: string; fonts: FontAssets } | undefined;
    private rasterCache: { modified: string; fonts: FontBook } | undefined;

    public constructor(
        gameDirectory: string | undefined,
        chineseFontDirectory: string | undefined,
        modRoots: readonly string[] = [],
        private readonly masks: ReadonlyMap<string, readonly string[]> = new Map(),
    ) {
        this.gameDirectory = gameDirectory;
        this.chineseFontDirectory = chineseFontDirectory;
        this.modRoots = modRoots;
    }

    /**
     * Resolves sprite names to PNG data URLs. Unknown names and decode
     * failures are simply absent from the result; only newly loaded or
     * mtime-changed sprites are returned, so callers can push incremental
     * `assets` messages without re-sending the world. Names in `force` are
     * also returned from the warm cache, for a consumer that lost part of
     * its accumulated set (a rebuilt preview webview).
     */
    public async spriteUrls(names: readonly string[], force?: ReadonlySet<string>): Promise<Record<string, string>> {
        const urls: Record<string, string> = {};
        if (!this.gameDirectory && this.modRoots.length === 0) {
            return urls;
        }
        const index = this.spriteIndex ?? this.loadSpriteIndex();
        this.spriteIndex = index;
        for (const name of names) {
            const entry = index.get(name);
            if (!entry) {
                continue;
            }
            const file = this.resolveTexture(entry.textureFile);
            if (!file) {
                continue;
            }
            const modified = this.fileModified(file);
            if (modified === undefined) {
                continue;
            }
            const cached = this.spriteCache.get(name);
            if (cached && cached.modified === modified) {
                if (force?.has(name)) {
                    urls[name] = cached.url;
                }
                continue;
            }
            const image = await this.textureFile(file);
            if (!image) {
                continue;
            }
            this.spriteCache.set(name, { modified, url: image.url });
            urls[name] = image.url;
        }
        return urls;
    }

    /** Looks one sprite name up in the merged mod + game sprite index. */
    public spriteTexture(name: string): SpriteEntry | undefined {
        const index = this.spriteCatalog();
        const exact = index.get(name);
        if (exact) return exact;
        this.foldedSpriteIndex ??= new Map([...index].map(([key, entry]) => [key.toLowerCase(), entry]));
        return this.foldedSpriteIndex.get(name.toLowerCase());
    }

    /** The whole merged sprite index with the providing root kind attached.
     * The catalog the mission-icon picker browses; loaded on first use. */
    public spriteCatalog(): Map<string, CataloguedSprite> {
        const index = this.spriteIndex ?? this.loadSpriteIndex();
        this.spriteIndex = index;
        return index;
    }

    /**
     * Resolves sprite names to first-frame PNG previews (the icon-sized
     * images the picker grid and completion documentation render). Same
     * contract as `spriteUrls`: unknown names and decode failures are absent
     * from the result, and only newly loaded or mtime-changed sprites are
     * returned unless `force` names them.
     */
    public async spriteIconUrls(
        names: readonly string[],
        force?: ReadonlySet<string>,
    ): Promise<Record<string, IconPreview>> {
        const previews: Record<string, IconPreview> = {};
        if (!this.gameDirectory && this.modRoots.length === 0) {
            return previews;
        }
        const index = this.spriteIndex ?? this.loadSpriteIndex();
        this.spriteIndex = index;
        for (const name of names) {
            const entry = index.get(name);
            if (!entry) {
                continue;
            }
            const file = this.resolveTexture(entry.textureFile);
            if (!file) {
                continue;
            }
            const modified = this.fileModified(file);
            if (modified === undefined) {
                continue;
            }
            const cached = this.iconUrlCache.get(name);
            if (cached && cached.modified === modified) {
                if (force?.has(name)) {
                    previews[name] = cached.preview;
                }
                continue;
            }
            const raster = await this.textureRaster(file);
            if (!raster) {
                continue;
            }
            const image = cropFirstFrame(raster, entry.frames);
            const preview: IconPreview = {
                url: pngDataUrl(image),
                width: image.width,
                height: image.height,
            };
            this.iconUrlCache.set(name, { modified, preview });
            previews[name] = preview;
        }
        return previews;
    }

    /**
     * Resolves one game-root-relative texture path to a file on disk, mod
     * roots before the game installation: a drop-in texture replacement in
     * the mod wins over the vanilla file it shadows. Probes are
     * case-insensitive like the game's own resolution, and when the exact
     * spelling is absent from every root the `.tga`/`.dds` drift spelling is
     * probed the same way, mirroring the server's texture catalog.
     */
    public resolveTexture(texturePath: string): string | undefined {
        const normalized = normalizeTexturePath(texturePath);
        if (normalized === '') {
            return undefined;
        }
        // Exact spellings resolve before drifted ones across every root, so
        // an exact game file wins over a drifted mod file (the catalog's load
        // order: the first providing root wins within each pass).
        const drifted = extensionDriftSpelling(normalized);
        const candidates = drifted === undefined ? [normalized] : [normalized, drifted];
        for (const candidate of candidates) {
            for (const root of [...this.modRoots, this.gameDirectory]) {
                if (!root) {
                    continue;
                }
                if (this.hidden(root, candidate)) continue;
                const file = probeFile(root, candidate);
                if (file !== undefined) {
                    return file;
                }
            }
        }
        return undefined;
    }

    /** Preview-only recovery for a misplaced texture in a sibling interface
     * folder. Never substitute an ambiguous file or follow directory links. */
    public alternateGuiTexture(texturePath: string): string | undefined {
        const normalized = normalizeTexturePath(texturePath);
        if (!/^gfx\/interface\/[^/]+\/[^/]+\.(?:dds|tga|png)$/i.test(normalized)) return undefined;
        const filename = path.basename(normalized);
        if (this.alternateTextures.has(filename)) return this.alternateTextures.get(filename);
        const matches = new Set<string>();
        for (const root of new Set(this.modRoots)) {
            const base = path.join(root, 'gfx', 'interface');
            try {
                const folders = fs.readdirSync(base, { withFileTypes: true });
                for (const folder of folders) {
                    if (!folder.isDirectory()) continue;
                    if (this.hidden(root, `gfx/interface/${folder.name}/${filename}`)) continue;
                    const candidate = path.join(base, folder.name, filename);
                    if (fs.lstatSync(candidate, { throwIfNoEntry: false })?.isFile()) matches.add(candidate);
                }
            } catch {
                // This mod has no readable interface directory.
            }
        }
        const result = matches.size === 1 ? [...matches][0] : undefined;
        this.alternateTextures.set(filename, result);
        return result;
    }

    /** Decodes the flags referenced by localisation, using the normal texture lookup and cache. */
    public async flagUrls(tags: ReadonlySet<string>): Promise<Map<string, string>> {
        const urls = new Map<string, string>();
        for (const tag of tags) {
            if (!/^[A-Z0-9]{3}$/.test(tag)) {
                continue;
            }
            const file = this.resolveTexture(`gfx/flags/${tag}.tga`);
            const image = file ? await this.textureFile(file) : undefined;
            if (image) {
                urls.set(tag, image.url);
            }
        }
        return urls;
    }

    /**
     * Decodes one texture file to a PNG data URL with its pixel size, cached
     * by mtime. Missing or undecodable files yield `undefined` — a preview
     * must never surface a decode error.
     */
    public async textureFile(file: string): Promise<TextureImageData | undefined> {
        const modified = this.fileModified(file);
        if (modified === undefined) {
            return undefined;
        }
        const cached = this.textureFileCache.get(file);
        if (cached && cached.modified === modified) {
            return cached.image;
        }
        const bytes = await this.readBytes(file);
        if (!bytes) {
            return undefined;
        }
        try {
            // A mod may ship PNG bytes with a .dds extension. Keep the
            // original PNG for the webview, subject to the same size limits.
            const png = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
            if (png.length >= 33 && png.toString('hex', 0, 16) === '89504e470d0a1a0a0000000d49484452') {
                const width = png.readUInt32BE(16), height = png.readUInt32BE(20);
                if (!width || !height || width > MAX_TEXTURE_DIMENSION || height > MAX_TEXTURE_DIMENSION) return undefined;
                const image = { url: 'data:image/png;base64,' + png.toString('base64'), width, height };
                this.textureFileCache.set(file, { modified, image });
                return image;
            }
            const decoded = decodeAtlasImage(bytes);
            const image: TextureImageData = {
                url: pngDataUrl(decoded),
                width: decoded.width,
                height: decoded.height,
            };
            this.textureFileCache.set(file, { modified, image });
            return image;
        } catch {
            return undefined;
        }
    }

    /**
     * Decodes one texture file to raw RGBA for Node-side compositing (hover
     * mission cards), cached by mtime. Same degradation contract as
     * `textureFile`.
     */
    public async textureRaster(file: string): Promise<DecodedImage | undefined> {
        const modified = this.fileModified(file);
        if (modified === undefined) {
            return undefined;
        }
        const cached = this.textureRasterCache.get(file);
        if (cached && cached.modified === modified) {
            return cached.image;
        }
        const bytes = await this.readBytes(file);
        if (!bytes) {
            return undefined;
        }
        try {
            const image = decodeAtlasImage(bytes);
            this.textureRasterCache.set(file, { modified, image });
            return image;
        } catch {
            return undefined;
        }
    }

    /** File mtime in ms, or `undefined` when the file is not readable. */
    public mtimeOf(file: string): number | undefined {
        return this.fileModified(file);
    }

    /**
     * Loads the preview font pair. `undefined` fields (or the whole result)
     * mean the corresponding font is unavailable and the renderer falls back
     * to its system-font path.
     */
    public async loadFonts(): Promise<FontAssets> {
        const modifiedKey = this.fontModifiedKey();
        if (this.fontCache && this.fontCache.modified === modifiedKey) {
            return this.fontCache.fonts;
        }
        const fonts: FontAssets = {};
        for (const { id, root } of this.fontSources()) {
            if (!root) {
                continue;
            }
            const decoded = await this.readFont(id, root);
            if (!decoded) {
                continue;
            }
            fonts[id] = {
                id,
                lineHeight: decoded.font.lineHeight,
                base: decoded.font.base,
                atlasUrl: pngDataUrl(decoded.atlas),
                chars: [...decoded.font.chars.entries()].map(([charId, char]) => [
                    charId,
                    char.x,
                    char.y,
                    char.width,
                    char.height,
                    char.xOffset,
                    char.yOffset,
                    char.xAdvance,
                ]),
                kernings: decoded.font.kerningPairs,
            };
        }
        this.fontCache = { modified: modifiedKey, fonts };
        return fonts;
    }

    /**
     * Loads the same font pair as decoded rasters for the hover-card
     * compositor. Same mtime-cache and degradation contract as
     * `loadFonts`: an absent entry just drops the card's title.
     */
    public async loadFontRasters(): Promise<FontBook> {
        const modifiedKey = this.fontModifiedKey();
        if (this.rasterCache && this.rasterCache.modified === modifiedKey) {
            return this.rasterCache.fonts;
        }
        const fonts: FontBook = {};
        for (const { id, root } of this.fontSources()) {
            if (!root) {
                continue;
            }
            const decoded = await this.readFont(id, root);
            if (!decoded) {
                continue;
            }
            fonts[id] = {
                id,
                lineHeight: decoded.font.lineHeight,
                base: decoded.font.base,
                chars: decoded.font.chars,
                kernings: new Map(
                    decoded.font.kerningPairs.map(([first, second, amount]) => [`${first}:${second}`, amount]),
                ),
                atlas: decoded.atlas,
            };
        }
        this.rasterCache = { modified: modifiedKey, fonts };
        return fonts;
    }

    /**
     * Loads a named EU4 bitmap font (such as `vic_29s`, `vic_18_black`, or
     * `vic_18`) as a decoded RGBA raster, resolving its `bitmapfont` mapping
     * from `interface/*.gfx` (falling back to vanilla / Chinese-mod defaults)
     * and caching by resolved file mtime.
     */
    public async loadNamedFontRaster(
        fontName: string,
        variant: 'english' | 'chinese',
    ): Promise<FontRaster | undefined> {
        const resolved = this.resolveNamedFontFiles(fontName, variant);
        if (!resolved) {
            return undefined;
        }
        const fntMtime = this.fileModified(resolved.fntFile);
        const atlasMtime = this.fileModified(resolved.atlasFile);
        if (fntMtime === undefined || atlasMtime === undefined) {
            return undefined;
        }
        const cacheKey = `${variant}\0${resolved.fntFile}\0${resolved.atlasFile}`;
        const modifiedKey = `${fntMtime}|${atlasMtime}`;
        const cached = this.namedRasterCache.get(cacheKey);
        if (cached && cached.modified === modifiedKey) {
            return cached.raster;
        }
        const inFlightKey = `${cacheKey}\0${modifiedKey}`;
        const pending = this.namedRasterInFlight.get(inFlightKey);
        if (pending) {
            return pending;
        }
        const task = (async (): Promise<FontRaster | undefined> => {
            const text = await this.readFile(resolved.fntFile);
            if (!text) {
                return undefined;
            }
            const font = parseBmFont(text);
            if (!font || font.chars.size === 0) {
                return undefined;
            }
            const atlasBytes = await this.readBytes(resolved.atlasFile);
            if (!atlasBytes) {
                return undefined;
            }
            try {
                const atlas = decodeAtlasImage(atlasBytes);
                const raster: FontRaster = {
                    id: variant,
                    lineHeight: font.lineHeight,
                    base: font.base,
                    chars: font.chars,
                    kernings: new Map(
                        font.kerningPairs.map(([first, second, amount]) => [`${first}:${second}`, amount]),
                    ),
                    atlas,
                };
                this.namedRasterCache.set(cacheKey, { modified: modifiedKey, raster });
                return raster;
            } catch {
                return undefined;
            }
        })();
        this.namedRasterInFlight.set(inFlightKey, task);
        try {
            return await task;
        } finally {
            if (this.namedRasterInFlight.get(inFlightKey) === task) {
                this.namedRasterInFlight.delete(inFlightKey);
            }
        }
    }

    /** Resolves a named EU4 bitmap font to concrete `.fnt` and `.dds`/`.tga`
     * files on disk according to vanilla `interface/core.gfx` and mod overrides. */
    private resolveNamedFontFiles(
        fontName: string,
        variant: 'english' | 'chinese',
    ): { fntFile: string; atlasFile: string } | undefined {
        const key = fontName.toLowerCase();
        const probeFont = (roots: readonly (string | undefined)[], basePaths: readonly string[]) => {
            const seen = new Set<string>();
            for (const basePath of basePaths) {
                const normalized = normalizeFontBasePath(basePath);
                if (!normalized || seen.has(normalized.toLowerCase())) {
                    continue;
                }
                seen.add(normalized.toLowerCase());
                for (const root of roots) {
                    if (!root) {
                        continue;
                    }
                    if (this.hidden(root, `${normalized}.fnt`)) continue;
                    const fntFile = probeFile(root, `${normalized}.fnt`);
                    if (!fntFile) {
                        continue;
                    }
                    const atlasFile = probeFile(root, `${normalized}.dds`)
                        ?? probeFile(root, `${normalized}.tga`);
                    if (atlasFile) {
                        return { fntFile, atlasFile };
                    }
                }
            }
            return undefined;
        };

        if (variant === 'chinese') {
            const defaults = key === 'vic_29s' || key === 'vic_29' || key === 'vic_29_black'
                ? ['gfx/fonts/zh-hans-24', 'gfx/fonts/zh-hans-16']
                : ['gfx/fonts/zh-hans-16'];
            if (this.chineseFontDirectory) {
                const chineseIndex = this.loadChineseFontIndex();
                const mapped = chineseIndex.get(key)?.path;
                const candidates = mapped ? [mapped, ...defaults] : defaults;
                const found = probeFont([this.chineseFontDirectory], candidates);
                if (found) {
                    return found;
                }
            }
            // Self-contained Chinese mods may ship zh-hans-* directly in the workspace.
            return probeFont(this.modRoots, defaults);
        }

        const roots = [...this.modRoots, this.gameDirectory];
        const modMapped = this.loadModFontIndex().get(key)?.path;
        const vanillaMapped = this.loadVanillaFontIndex().get(key)?.path;
        const defaultPath = key === 'vic_18_black'
            ? 'gfx/fonts/vic_18'
            : `gfx/fonts/${fontName}`;
        const candidates: string[] = [];
        if (modMapped) {
            candidates.push(modMapped);
        }
        if (vanillaMapped) {
            candidates.push(vanillaMapped);
        }
        candidates.push(defaultPath);
        return probeFont(roots, candidates);
    }

    private hidden(root: string, logical: string): boolean {
        const masks = this.masks.get(root);
        if (!masks?.length) return false;
        const key = logical.toLowerCase();
        return masks.some(prefix => key.startsWith(prefix + '/'));
    }

    private loadVanillaFontIndex(): Map<string, BitmapFontEntry> {
        this.loadCatalogues();
        return this.vanillaFontIndex!;
    }

    private loadModFontIndex(): Map<string, BitmapFontEntry> {
        this.loadCatalogues();
        return this.modFontIndex!;
    }

    private loadChineseFontIndex(): Map<string, BitmapFontEntry> {
        if (!this.chineseFontIndex) {
            this.chineseFontIndex = this.chineseFontDirectory
                ? buildBitmapFontIndex(this.readGfxFiles(path.join(this.chineseFontDirectory, 'interface')))
                : new Map();
        }
        return this.chineseFontIndex;
    }

    private fontSources(): { id: 'english' | 'chinese'; root: string | undefined }[] {
        return [
            { id: 'english', root: [...this.modRoots, this.gameDirectory].find(root =>
                root && !this.hidden(root, 'gfx/fonts/vic_18.fnt') && probeFile(root, 'gfx/fonts/vic_18.fnt')) },
            { id: 'chinese', root: this.chineseFontDirectory ?? this.modRoots.find(root =>
                !this.hidden(root, 'gfx/fonts/zh-hans-16.fnt') && probeFile(root, 'gfx/fonts/zh-hans-16.fnt')) },
        ];
    }

    /** Cache key folding both fonts' .fnt mtimes ('missing'/'none' when absent). */
    private fontModifiedKey(): string {
        return this.fontSources().map(({ id, root }) => {
            const font = root ? path.join(root, 'gfx', 'fonts', id === 'english' ? 'vic_18.fnt' : 'zh-hans-16.fnt') : '';
            return `${id}:${root ? this.fileModified(font) ?? 'missing' : 'none'}`;
        }).join('|');
    }

    private async readFont(
        id: 'english' | 'chinese',
        root: string,
    ): Promise<{ font: BmFont; atlas: DecodedImage } | undefined> {
        const fontPath = path.join(root, 'gfx', 'fonts', id === 'english' ? 'vic_18' : 'zh-hans-16');
        const text = await this.readFile(fontPath + '.fnt');
        if (!text) {
            return undefined;
        }
        const font = parseBmFont(text);
        if (!font || font.chars.size === 0) {
            return undefined;
        }
        // EU4 font atlases sit next to the metrics with either extension;
        // prefer .dds (compressed, smaller on disk), then .tga.
        const atlasBytes = (await this.readBytes(fontPath + '.dds'))
            ?? (await this.readBytes(fontPath + '.tga'));
        if (!atlasBytes) {
            return undefined;
        }
        try {
            return { font, atlas: decodeAtlasImage(atlasBytes) };
        } catch {
            return undefined;
        }
    }

    private loadSpriteIndex(): Map<string, CataloguedSprite> {
        this.loadCatalogues();
        return this.spriteIndex!;
    }

    private loadCatalogues(): void {
        if (this.spriteIndex) return;
        // A higher-priority .gfx file replaces the whole lower file, even entries
        // omitted from the replacement. Build both maps in the same bounded walk.
        const seen = new Set<string>();
        const modFiles = this.modRoots.flatMap(root => this.readGfxFiles(path.join(root, 'interface'), seen));
        const gameFiles = this.gameDirectory
            ? this.readGfxFiles(path.join(this.gameDirectory, 'interface'), seen) : [];
        this.modFontIndex = buildBitmapFontIndex(modFiles);
        this.vanillaFontIndex = buildBitmapFontIndex(gameFiles);
        const index = new Map<string, CataloguedSprite>();
        for (const [name, entry] of buildSpriteIndex(gameFiles)) {
            index.set(name, { ...entry, origin: 'vanilla' });
        }
        for (const [name, entry] of buildSpriteIndex(modFiles)) {
            index.set(name, { ...entry, origin: 'mod' });
        }
        this.spriteIndex = index;
    }

    /** Reads the `.gfx` sources under one `interface` directory (bounded,
     * alphabetically ordered walk so first-wins merging stays deterministic). */
    private readGfxFiles(interfaceDirectory: string, seen = new Set<string>()): string[] {
        const root = path.dirname(interfaceDirectory);
        const sources: string[] = [];
        const walk = (directory: string, depth: number): void => {
            if (depth > 3 || sources.length >= MAX_SPRITE_INDEX_FILES) {
                return;
            }
            let entries: fs.Dirent[];
            try {
                entries = fs.readdirSync(directory, { withFileTypes: true });
            } catch {
                return; // Missing or unreadable: nothing to index here.
            }
            entries.sort((a, b) => a.name.localeCompare(b.name));
            for (const entry of entries) {
                if (sources.length >= MAX_SPRITE_INDEX_FILES) return;
                const full = path.join(directory, entry.name);
                const relative = path.relative(root, full).split(path.sep).join('/').toLowerCase();
                if (this.hidden(root, relative)) continue;
                if (entry.isDirectory()) {
                    walk(full, depth + 1);
                } else if (entry.isFile() && entry.name.toLowerCase().endsWith('.gfx')) {
                    try {
                        if (seen.has(relative)) continue;
                        seen.add(relative);
                        sources.push(fs.readFileSync(full, 'latin1'));
                    } catch {
                        // Unreadable file: skip it.
                    }
                }
            }
        };
        walk(interfaceDirectory, 0);
        return sources;
    }

    private async readBytes(file: string): Promise<Uint8Array | undefined> {
        try {
            const stats = fs.statSync(file);
            if (!stats.isFile() || stats.size > MAX_ASSET_BYTES) {
                return undefined;
            }
            return fs.promises.readFile(file);
        } catch {
            return undefined;
        }
    }

    private async readFile(file: string): Promise<string | undefined> {
        try {
            const stats = fs.statSync(file);
            if (!stats.isFile() || stats.size > MAX_ASSET_BYTES) {
                return undefined;
            }
            return await fs.promises.readFile(file, 'latin1');
        } catch {
            return undefined;
        }
    }

    private fileModified(file: string): number | undefined {
        try {
            return Math.trunc(fs.statSync(file).mtimeMs);
        } catch {
            return undefined;
        }
    }
}
