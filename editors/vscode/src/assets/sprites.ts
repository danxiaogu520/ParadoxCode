import * as path from 'path';
import * as fs from 'fs';
import { MAX_TEXTURE_DIMENSION } from './image';

/** Maximum `.gfx` sources indexed per root (guards pathological trees). */
export const MAX_SPRITE_INDEX_FILES = 256;

// --- interface/*.gfx sprite index -------------------------------------------

/** One parsed sprite mapping: `name` -> normalized `texturefile` path. */
export interface SpriteEntry {
    name: string;
    textureFile: string;
    /** `noOfFrames` when the spriteType declares a horizontal frame strip. */
    frames?: number;
    /** Empty track and display properties for a progress bar. */
    trackFile?: string;
    progress?: boolean;
    vertical?: boolean;
    size?: { width: number; height: number };
}

/** One sprite of the merged index plus the root kind that provided it. */
export interface CataloguedSprite extends SpriteEntry {
    /** `vanilla` = the game installation, `mod` = a mod root (workspace or
     * explicit `paradoxcode.workspace.modDirectory`), which overrides vanilla by name. */
    origin: 'vanilla' | 'mod';
}

/** One decoded sprite ready for icon-sized display (first frame only). */
export interface IconPreview {
    url: string;
    width: number;
    height: number;
}

/** Directory vanilla mission-icon textures live under (normalized form of
 * the `gfx//interface//missions//…` spellings the game's .gfx files use). */
const MISSION_TEXTURE_PREFIX = 'gfx/interface/missions/';

/**
 * Union filter for sprites usable as mission `icon` values. The vanilla set
 * proves both arms are needed: name-only would miss the 545 sprites that
 * only the texture directory identifies (base-game icons live in
 * `countrymissionsview.gfx`), directory-only would miss sprites named
 * `mission_*` with textures elsewhere; together they cover every icon value
 * vanilla missions use. Deliberately over-inclusive: a few unreferenced
 * mission-view UI sprites ride along.
 */
export function isMissionIconSprite(entry: { name: string; textureFile: string }): boolean {
    if (entry.name.toLowerCase().startsWith('mission')) {
        return true;
    }
    return entry.textureFile.toLowerCase().startsWith(MISSION_TEXTURE_PREFIX);
}

/** One decoded texture file ready for markdown embedding. */
export interface TextureImageData {
    url: string;
    width: number;
    height: number;
}

/**
 * Normalizes an EU4 texture path (`gfx//interface//x.dds`, `gfx/interface/…`,
 * or Windows-separator `gfx\interface\x.dds`) into a clean root-relative path
 * with `/` separators. Escaping or absolute paths yield the empty string.
 */
export function normalizeTexturePath(value: string): string {
    const trimmed = value.trim().replace(/^"|"$/g, '').trim();
    let cleaned = trimmed.replaceAll('\\', '/').replaceAll('//', '/');
    while (cleaned.startsWith('/')) {
        cleaned = cleaned.slice(1);
    }
    if (cleaned.split('/').includes('..') || cleaned.includes('\0') || cleaned[1] === ':') {
        return '';
    }
    return cleaned;
}

/** The `.tga`/`.dds` extension-drift spelling of a normalized path, or
 * `undefined` when the extension is neither (mirrors the engine texture
 * catalog's fallback). */
export function extensionDriftSpelling(normalized: string): string | undefined {
    const dot = normalized.lastIndexOf('.');
    if (dot === -1) {
        return undefined;
    }
    const extension = normalized.slice(dot + 1).toLowerCase();
    const replacement = extension === 'tga' ? '.dds' : extension === 'dds' ? '.tga' : undefined;
    return replacement === undefined ? undefined : `${normalized.slice(0, dot)}${replacement}`;
}

/** Probes `root`/`relative` for a file: verbatim first, then with the game's
 * case-insensitive resolution — every path segment is matched against the
 * directory listing ignoring case, because the engine ignores casing on every
 * platform while `statSync` alone stays case-sensitive on Linux. */
export function probeFile(root: string, relative: string): string | undefined {
    const direct = path.join(root, relative);
    try {
        if (fs.statSync(direct).isFile()) {
            return direct;
        }
    } catch {
        // Missing verbatim: fall through to the case-insensitive walk.
    }
    const folded = relative.toLowerCase();
    let current = root;
    let remaining = folded;
    while (remaining !== '') {
        const slash = remaining.indexOf('/');
        const segment = slash === -1 ? remaining : remaining.slice(0, slash);
        remaining = slash === -1 ? '' : remaining.slice(slash + 1);
        let match: string | undefined;
        try {
            for (const name of fs.readdirSync(current)) {
                if (name.toLowerCase() === segment) {
                    match = name;
                    break;
                }
            }
        } catch {
            return undefined;
        }
        if (match === undefined) {
            return undefined;
        }
        current = path.join(current, match);
    }
    try {
        return fs.statSync(current).isFile() ? current : undefined;
    } catch {
        return undefined;
    }
}

/** Read drawable sprite definitions in source order. */
export function parseGfxSprites(source: string): SpriteEntry[] {
    const entries: SpriteEntry[] = [];
    source = stripGfxComments(source);
    const blockStart = /\b((?:text|frameAnimated)?spriteType|progressBarType)\s*=\s*\{/gi;
    let match: RegExpExecArray | null;
    while ((match = blockStart.exec(source)) !== null) {
        const open = source.indexOf('{', match.index + match[0].length - 1);
        if (open === -1) {
            break;
        }
        let depth = 1;
        let close = open + 1;
        while (close < source.length && depth > 0) {
            const ch = source[close];
            depth += ch === '{' ? 1 : ch === '}' ? -1 : 0;
            close += 1;
        }
        if (depth !== 0) {
            break;
        }
        const block = source.slice(open + 1, close - 1);
        blockStart.lastIndex = close;
        const type = match[1].toLowerCase();
        const name = block.match(/\bname\s*=\s*(?:"([^"]+)"|([A-Za-z0-9_.\-]+))/i);
        const texture = block.match(/\btexturefile1?\s*=\s*(?:"([^"]+)"|([^\s{}"]+))/i);
        const frames = block.match(/\bnoofframes\s*=\s*"?(\d+)/i);
        const nameValue = name?.[1] ?? name?.[2];
        const textureValue = texture?.[1] ?? texture?.[2];
        const framesValue = frames ? Number(frames[1]) : undefined;
        if (nameValue && textureValue) {
            const normalized = normalizeTexturePath(textureValue);
            if (normalized !== '') {
                const entry: SpriteEntry = {
                    name: nameValue,
                    textureFile: normalized,
                    frames: framesValue !== undefined && framesValue > 0 ? framesValue : undefined,
                };
                if (type === 'progressbartype') {
                    entry.progress = true;
                    const second = block.match(/\btexturefile2\s*=\s*(?:"([^"]+)"|([^\s{}"]+))/i);
                    const track = normalizeTexturePath(second?.[1] ?? second?.[2] ?? '');
                    if (track) entry.trackFile = track;
                    if (/\bhorizontal\s*=\s*"?(?:no|0)\b/i.test(block)) entry.vertical = true;
                    const size = block.match(/\bsize\s*=\s*\{([^}]*)\}/i)?.[1];
                    const width = Number(size?.match(/\bx\s*=\s*(\d+)/i)?.[1]);
                    const height = Number(size?.match(/\by\s*=\s*(\d+)/i)?.[1]);
                    if (width > 0 && height > 0 && width <= MAX_TEXTURE_DIMENSION && height <= MAX_TEXTURE_DIMENSION) {
                        entry.size = { width, height };
                    }
                }
                entries.push(entry);
            }
        }
    }
    return entries;
}

/**
 * Builds a name -> sprite entry map from several `.gfx` sources. Earlier
 * files win; repeated names (mod overrides) keep their first occurrence,
 * matching the game's `spriteType` lookup.
 */
export function buildSpriteIndex(files: string[]): Map<string, SpriteEntry> {
    const index = new Map<string, SpriteEntry>();
    for (const source of files) {
        for (const entry of parseGfxSprites(source)) {
            if (!index.has(entry.name)) {
                index.set(entry.name, entry);
            }
        }
    }
    return index;
}

/** One parsed `bitmapfont` mapping from `interface/*.gfx`: `name` -> normalized
 * root-relative font base path without `.fnt`/`.dds`/`.tga` extension. */
export interface BitmapFontEntry {
    name: string;
    path: string;
}

/** Removes `#` line comments outside double-quoted strings so commented-out
 * `.gfx` definitions are never matched. */
function stripGfxComments(source: string): string {
    let out = '';
    let inQuotes = false;
    let i = 0;
    while (i < source.length) {
        const ch = source[i];
        if (ch === '"') {
            inQuotes = !inQuotes;
            out += ch;
            i += 1;
            continue;
        }
        if (ch === '#' && !inQuotes) {
            while (i < source.length && source[i] !== '\n' && source[i] !== '\r') {
                i += 1;
            }
            continue;
        }
        if (ch === '\n' || ch === '\r') {
            inQuotes = false;
        }
        out += ch;
        i += 1;
    }
    return out;
}

/** Removes nested `{ ... }` sub-blocks (such as `textcolors = { ... }`) so
 * top-level key scans inside a block cannot read inner keys. */
function stripNestedBlocks(block: string): string {
    let out = '';
    let depth = 0;
    let inQuotes = false;
    for (let i = 0; i < block.length; i += 1) {
        const ch = block[i];
        if (ch === '"') {
            inQuotes = !inQuotes;
            if (depth === 0) {
                out += ch;
            }
            continue;
        }
        if (!inQuotes && ch === '{') {
            depth += 1;
            continue;
        }
        if (!inQuotes && ch === '}') {
            if (depth > 0) {
                depth -= 1;
            }
            continue;
        }
        if (depth === 0) {
            out += ch;
        }
    }
    return out;
}

/** Normalizes a `bitmapfont` `path` field into a root-relative base path
 * without `.fnt`/`.dds`/`.tga`. */
export function normalizeFontBasePath(value: string): string {
    return normalizeTexturePath(value).replace(/\.(?:fnt|dds|tga)$/i, '');
}

/**
 * Parses `bitmapfont = { name = "..." path = "..." }` entries from one `.gfx`
 * file (such as `interface/core.gfx`) in source order.
 */
export function parseGfxBitmapFonts(source: string): BitmapFontEntry[] {
    const cleaned = stripGfxComments(source);
    const entries: BitmapFontEntry[] = [];
    const blockStart = /(?:^|[\s{])bitmapfont\s*=\s*\{/gi;
    let match: RegExpExecArray | null;
    while ((match = blockStart.exec(cleaned)) !== null) {
        const open = cleaned.indexOf('{', match.index + match[0].length - 1);
        if (open === -1) {
            break;
        }
        let depth = 1;
        let close = open + 1;
        let inQuotes = false;
        while (close < cleaned.length && depth > 0) {
            const ch = cleaned[close];
            if (ch === '"') {
                inQuotes = !inQuotes;
            } else if (!inQuotes) {
                depth += ch === '{' ? 1 : ch === '}' ? -1 : 0;
            }
            close += 1;
        }
        if (depth !== 0) {
            break;
        }
        const block = stripNestedBlocks(cleaned.slice(open + 1, close - 1));
        blockStart.lastIndex = close;
        const name = block.match(/\bname\s*=\s*(?:"([^"]+)"|([A-Za-z0-9_.\-]+))/i);
        const fontPath = block.match(/\bpath\s*=\s*(?:"([^"]+)"|(\S+))/i);
        const nameValue = name?.[1] ?? name?.[2];
        const pathValue = fontPath?.[1] ?? fontPath?.[2];
        if (nameValue && pathValue) {
            const normalized = normalizeFontBasePath(pathValue);
            if (normalized !== '') {
                entries.push({ name: nameValue, path: normalized });
            }
        }
    }
    return entries;
}

/**
 * Builds a lowercased name -> bitmapfont entry map from `.gfx` sources.
 * Earlier files win, matching the sprite index's first-wins merge.
 */
export function buildBitmapFontIndex(files: string[]): Map<string, BitmapFontEntry> {
    const index = new Map<string, BitmapFontEntry>();
    for (const source of files) {
        for (const entry of parseGfxBitmapFonts(source)) {
            const key = entry.name.toLowerCase();
            if (!index.has(key)) {
                index.set(key, entry);
            }
        }
    }
    return index;
}
