import { pngDataUrl, type DecodedImage } from './image';

/** Vanilla EU4 event-window font names (`interface/eventwindow.gui`). */
export const EVENT_TITLE_FONT = 'vic_29s';
export const EVENT_DESC_FONT = 'vic_18_black';
export const EVENT_OPTION_FONT = 'vic_18';

// --- BMFont (.fnt) ----------------------------------------------------------

/** One BMFont glyph placement, in atlas pixels. */
export interface BmChar {
    x: number;
    y: number;
    width: number;
    height: number;
    xOffset: number;
    yOffset: number;
    xAdvance: number;
}

/** Parsed BMFont text-format font (metrics only; the atlas is decoded apart). */
export interface BmFont {
    lineHeight: number;
    base: number;
    chars: Map<number, BmChar>;
    /** Compact kerning rows: `[first, second, amount]`. */
    kerningPairs: number[][];
    /** kerning amount for a (first, second) pair, when present. */
    kerning: (first: number, second: number) => number;
}

/**
 * Parses the BMFont text format the game uses (`vic_18.fnt`, `zh-hans-16.fnt`):
 * `common`/`char`/`kerning` lines with `key=value` fields. Unknown lines are
 * ignored; `char` lines with missing numeric fields are skipped rather than
 * fatal — a partially readable font still renders most glyphs.
 */
export function parseBmFont(text: string): BmFont | undefined {
    let lineHeight: number | undefined;
    let base = 0;
    const chars = new Map<number, BmChar>();
    const kerningPairs: number[][] = [];
    for (const line of text.split(/\r?\n/)) {
        const fields = (key: string): Map<string, string> | undefined => {
            const match = line.match(new RegExp(`^${key}\\b`));
            if (!match) {
                return undefined;
            }
            const values = new Map<string, string>();
            for (const match of line.matchAll(/(\w+)\s*=\s*(?:"([^"]*)"|(\S+))/g)) {
                values.set(match[1], match[2] ?? match[3] ?? '');
            }
            return values;
        };
        const number = (values: Map<string, string>, key: string): number | undefined => {
            const raw = values.get(key);
            if (raw === undefined) {
                return undefined;
            }
            const parsed = Number(raw);
            return Number.isFinite(parsed) ? parsed : undefined;
        };
        const common = fields('common');
        if (common) {
            lineHeight = number(common, 'lineHeight');
            base = number(common, 'base') ?? 0;
            continue;
        }
        const char = fields('char');
        if (char) {
            const id = number(char, 'id');
            const x = number(char, 'x');
            const y = number(char, 'y');
            const width = number(char, 'width');
            const height = number(char, 'height');
            const xOffset = number(char, 'xoffset');
            const yOffset = number(char, 'yoffset');
            const xAdvance = number(char, 'xadvance');
            if (
                id === undefined || x === undefined || y === undefined || width === undefined
                || height === undefined || xOffset === undefined || yOffset === undefined
                || xAdvance === undefined
            ) {
                continue;
            }
            chars.set(id, { x, y, width, height, xOffset, yOffset, xAdvance });
            continue;
        }
        const kerning = fields('kerning');
        if (kerning) {
            const first = number(kerning, 'first');
            const second = number(kerning, 'second');
            const amount = number(kerning, 'amount');
            if (first !== undefined && second !== undefined && amount !== undefined) {
                kerningPairs.push([first, second, amount]);
            }
        }
    }
    if (lineHeight === undefined) {
        return undefined;
    }
    const kerningMap = new Map(kerningPairs.map(([first, second, amount]) => [`${first}:${second}`, amount]));
    return {
        lineHeight,
        base,
        chars,
        kerningPairs,
        kerning: (first, second) => kerningMap.get(`${first}:${second}`) ?? 0,
    };
}

// --- asset store -------------------------------------------------------------

/** Wire shape of one bitmap font shipped to the webview (`assets` message). */
export interface FontPayload {
    id: 'english' | 'chinese';
    lineHeight: number;
    base: number;
    atlasUrl: string;
    /** Compact glyph rows: `[id, x, y, w, h, xOffset, yOffset, xAdvance]`. */
    chars: number[][];
    /** Compact kerning rows: `[first, second, amount]`. */
    kernings: number[][];
}

/**
 * Subset bitmap font payload packed from only the codepoints an event uses.
 * Keeps multi-megabyte CJK atlases (`zh-hans-16`, `zh-hans-24`) to a few KiB
 * per preview refresh while preserving exact BMFont metrics and kerning.
 */
export interface SubsetFontPayload extends FontPayload {
    /** True when any packed glyph carries non-white RGB pixels (such as
     * vanilla `vic_29s`'s baked-in dark drop shadow), requiring multiplicative
     * tinting instead of solid `source-in` fill. */
    shaded: boolean;
}

/**
 * Packs only the requested `codePoints` from `raster` into a compact shelf-
 * packed PNG atlas. Missing codepoints are skipped; returns `undefined` when
 * none of the requested codepoints exist in `raster`.
 */
export function buildSubsetFontPayload(
    raster: FontRaster,
    codePoints: Iterable<number>,
): SubsetFontPayload | undefined {
    const used = new Set<number>();
    for (const cp of codePoints) {
        if (raster.chars.has(cp)) {
            used.add(cp);
        }
    }
    if (used.size === 0) {
        return undefined;
    }
    interface PackedGlyph {
        id: number;
        char: BmChar;
        sx: number;
        sy: number;
        sw: number;
        sh: number;
        dx: number;
        dy: number;
    }
    const visual: PackedGlyph[] = [];
    const chars: number[][] = [];
    let maxGlyphWidth = 1;
    for (const id of used) {
        const char = raster.chars.get(id)!;
        const sx = Math.max(0, Math.min(raster.atlas.width, char.x));
        const sy = Math.max(0, Math.min(raster.atlas.height, char.y));
        const sw = Math.max(0, Math.min(char.width, raster.atlas.width - sx));
        const sh = Math.max(0, Math.min(char.height, raster.atlas.height - sy));
        if (sw > 0 && sh > 0) {
            maxGlyphWidth = Math.max(maxGlyphWidth, sw);
            visual.push({ id, char, sx, sy, sw, sh, dx: 0, dy: 0 });
        } else {
            chars.push([id, 0, 0, 0, 0, char.xOffset, char.yOffset, char.xAdvance]);
        }
    }
    visual.sort((a, b) => b.sh - a.sh || a.id - b.id);
    const maxRowWidth = Math.max(512, maxGlyphWidth);
    let cursorX = 0;
    let cursorY = 0;
    let shelfHeight = 0;
    let usedWidth = 1;
    for (const glyph of visual) {
        if (cursorX > 0 && cursorX + glyph.sw > maxRowWidth) {
            cursorX = 0;
            cursorY += shelfHeight + 1;
            shelfHeight = 0;
        }
        glyph.dx = cursorX;
        glyph.dy = cursorY;
        cursorX += glyph.sw + 1;
        usedWidth = Math.max(usedWidth, glyph.dx + glyph.sw);
        shelfHeight = Math.max(shelfHeight, glyph.sh);
    }
    const atlasWidth = Math.max(1, usedWidth);
    const atlasHeight = Math.max(1, cursorY + shelfHeight);
    const pixels = new Uint8Array(atlasWidth * atlasHeight * 4);
    let shaded = false;
    for (const glyph of visual) {
        for (let row = 0; row < glyph.sh; row += 1) {
            const srcStart = ((glyph.sy + row) * raster.atlas.width + glyph.sx) * 4;
            const dstStart = ((glyph.dy + row) * atlasWidth + glyph.dx) * 4;
            pixels.set(raster.atlas.pixels.subarray(srcStart, srcStart + glyph.sw * 4), dstStart);
            if (!shaded) {
                for (let col = 0; col < glyph.sw * 4; col += 4) {
                    const a = pixels[dstStart + col + 3];
                    if (a > 16 && (
                        pixels[dstStart + col] < 240
                        || pixels[dstStart + col + 1] < 240
                        || pixels[dstStart + col + 2] < 240
                    )) {
                        shaded = true;
                        break;
                    }
                }
            }
        }
        chars.push([
            glyph.id,
            glyph.dx,
            glyph.dy,
            glyph.sw,
            glyph.sh,
            glyph.char.xOffset,
            glyph.char.yOffset,
            glyph.char.xAdvance,
        ]);
    }
    const kernings: number[][] = [];
    for (const [pair, amount] of raster.kernings) {
        const colon = pair.indexOf(':');
        if (colon === -1) {
            continue;
        }
        const first = Number(pair.slice(0, colon));
        const second = Number(pair.slice(colon + 1));
        if (used.has(first) && used.has(second)) {
            kernings.push([first, second, amount]);
        }
    }
    return {
        id: raster.id,
        lineHeight: raster.lineHeight,
        base: raster.base,
        atlasUrl: pngDataUrl({ width: atlasWidth, height: atlasHeight, pixels }),
        chars,
        kernings,
        shaded,
    };
}

/** Decoded font pair for the preview (`english` is vanilla `vic_18`). */
export interface FontAssets {
    english?: FontPayload;
    chinese?: FontPayload;
}

/** One bitmap font with its atlas decoded to RGBA (unlike the webview payload). */
export interface FontRaster {
    id: 'english' | 'chinese';
    lineHeight: number;
    base: number;
    chars: Map<number, BmChar>;
    /** Kerning amounts keyed `first:second` (BMFont codepoints). */
    kernings: Map<string, number>;
    atlas: DecodedImage;
}

/** Decoded font pair for Node-side compositing (hover mission cards). */
export interface FontBook {
    english?: FontRaster;
    chinese?: FontRaster;
}
