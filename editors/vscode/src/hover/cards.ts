// Mission- and event-card compositors for hover previews, the Node-side
// twin of the webview's mission tree renderer. The server's `pdc/hoverCard`
// response names *what* to draw (resolved texture paths, title text,
// flags); this module turns that into pixels: the game's 103x123 mission
// frame with the icon underneath and a §-coloured bitmap title, or the
// game's 564-wide event window with stacked chrome, picture banner, and
// option buttons. Everything here is plain Node (no vscode, no canvas) so
// the contract tests can exercise the exact blending math.

import { DecodedImage, FontRaster, BmChar, FontBook } from '../assets';
import { type HoverCardMissionWire, type HoverCardEventWire } from './wire';
import { toHoverImageUrl } from './cache';

export {
    type HoverCardAssetWire,
    type HoverCardMissionWire,
    type HoverCardEventOptionWire,
    type HoverCardEventWire,
    type HoverCardAssetsWire,
    type HoverCardWire,
    type HoverCardResponseWire,
    parseHoverCardResponse,
    isPreviewLocation,
} from './wire';
export { toHoverImageUrl, cachedCardDataUrl, clearCardCache } from './cache';

interface LocSegment {
    text: string;
    color: string | null;
    flag?: string;
}

interface LocFormatApi {
    EVENT_DESC_COLORS: Readonly<Record<string, string>>;
    parseLocFormat(text: string, colors?: Readonly<Record<string, string>>): { segments: LocSegment[]; plain: string };
}

// The §-colour parser ships as a UMD the webview loads via <script>; from
// the compiled out/ directory the same file is one plain require away.
const locFormat = require('../../media/format') as LocFormatApi;

export const parseLocFormat = locFormat.parseLocFormat;
export const EVENT_DESC_COLORS = locFormat.EVENT_DESC_COLORS;

// --- card layout (vanilla mission frame, verified in game files) -------------

const CARD_WIDTH = 103;
const CARD_HEIGHT = 123;
const ICON_X = 22;
const ICON_Y = 20;
const TITLE_X = 8;
const TITLE_Y = 84;
const TITLE_WIDTH = 96;
const MAX_TITLE_LINES = 2;
/** Display width for the composed card in hover markdown (2x render size). */
export const MISSION_CARD_DISPLAY_WIDTH = CARD_WIDTH * 2;

// --- event window layout (vanilla interface/eventwindow.gui) --------------------

// The window is 564 wide; the stacked chrome pieces sit at x=-43 and are
// 656 wide, so their transparent margins hang off both canvas edges.
const EVENT_WIDTH = 564;
const EVENT_BG_X = -43;
const EVENT_BG_TOP_Y = 0;
const EVENT_PICTURE_X = 30;
const EVENT_PICTURE_Y = 81;
const EVENT_TITLE_Y = 39;
const EVENT_DESC_X = 31;
const EVENT_DESC_Y = 230;
const EVENT_DESC_WIDTH = 512;
const EVENT_OPTION_X = 8;
const EVENT_OPTION_WIDTH = 547;
const EVENT_OPTION_HEIGHT = 31;
const EVENT_OPTION_STRIDE = 32;
const EVENT_OPTIONS_GAP = 14;
// Game text colours: title (vic_29s) and option buttons (vic_18) render white
// with a dark shadow; the description (vic_18_black) renders dark on the
// parchment. § colours override all three as authored.
const EVENT_TITLE_COLOR = '#ffffff';
const EVENT_DESC_COLOR = '#000000';
const EVENT_OPTION_COLOR = '#ffffff';
const TEXT_SHADOW_OFFSET = 1;
const TEXT_SHADOW_COLOR = '#000000';
/** Display width for the composed event card in hover markdown. */
export const EVENT_CARD_DISPLAY_WIDTH = 500;

// --- RGBA blending ------------------------------------------------------------

type Rgb = { r: number; g: number; b: number };

function hexToRgb(hex: string): Rgb | null {
    const match = /^#([0-9a-f]{6})$/i.exec(hex.trim());
    if (!match) {
        return null;
    }
    const value = Number.parseInt(match[1], 16);
    return { r: (value >> 16) & 0xff, g: (value >> 8) & 0xff, b: value & 0xff };
}

function blankImage(width: number, height: number): DecodedImage {
    return { width, height, pixels: new Uint8Array(width * height * 4) };
}

/**
 * Alpha-composites a sub-rectangle of `src` onto `dst` at (dstX, dstY),
 * optionally multiplying the source RGB by `tint` (alpha preserved — the §
 * colour model). Regions outside either image are clipped.
 */
export function blitTinted(
    dst: DecodedImage,
    dstX: number,
    dstY: number,
    src: DecodedImage,
    rect: { x: number; y: number; width: number; height: number },
    tint: Rgb | null,
): void {
    const x0 = Math.max(0, dstX);
    const y0 = Math.max(0, dstY);
    const x1 = Math.min(dst.width, dstX + rect.width);
    const y1 = Math.min(dst.height, dstY + rect.height);
    for (let y = y0; y < y1; y++) {
        const sy = rect.y + (y - dstY);
        if (sy < 0 || sy >= src.height) {
            continue;
        }
        let di = (y * dst.width + x0) * 4;
        let si = (sy * src.width + rect.x + (x0 - dstX)) * 4;
        for (let x = x0; x < x1; x++, di += 4, si += 4) {
            const sx = rect.x + (x - dstX);
            if (sx < 0 || sx >= src.width) {
                continue;
            }
            const sa = src.pixels[si + 3];
            if (sa === 0) {
                continue;
            }
            const da = dst.pixels[di + 3];
            const outA = sa + (da * (255 - sa)) / 255;
            if (outA <= 0) {
                continue;
            }
            const mix = (sc: number, dc: number): number =>
                (sc * sa + (dc * da * (255 - sa)) / 255) / outA;
            dst.pixels[di] = Math.round(mix(tint ? (src.pixels[si] * tint.r) / 255 : src.pixels[si], dst.pixels[di]));
            dst.pixels[di + 1] = Math.round(mix(tint ? (src.pixels[si + 1] * tint.g) / 255 : src.pixels[si + 1], dst.pixels[di + 1]));
            dst.pixels[di + 2] = Math.round(mix(tint ? (src.pixels[si + 2] * tint.b) / 255 : src.pixels[si + 2], dst.pixels[di + 2]));
            dst.pixels[di + 3] = Math.round(outA);
        }
    }
}

function blit(dst: DecodedImage, dstX: number, dstY: number, src: DecodedImage): void {
    blitTinted(dst, dstX, dstY, src, { x: 0, y: 0, width: src.width, height: src.height }, null);
}

/**
 * Sub-rectangle of frame `frame` in a horizontally stacked strip. `frames`
 * comes from the sprite's `noOfFrames`; anything invalid means one frame.
 */
export function frameRect(
    image: DecodedImage,
    frames: number | undefined,
    frame: number,
): { x: number; y: number; width: number; height: number } {
    const count = frames !== undefined && frames >= 1 ? Math.floor(frames) : 1;
    const width = Math.floor(image.width / count);
    const index = Math.min(Math.max(frame, 0), count - 1);
    return { x: width * index, y: 0, width, height: image.height };
}

// --- title typography (ported from media/renderer.js, zoom fixed at 1) ---------

// CJK detection drives both font choice and per-character wrapping:
// Chinese replace-file localisation carries l_english headers, so the
// language tag alone cannot be trusted — the content decides.
const CJK_RE = /[\u2e80-\u9fff\uf900-\ufaff\ufe30-\ufe4f\uff00-\uffef\u3000-\u303f]/;

interface StyledToken {
    text: string;
    color: string | null;
}

interface GlyphHit {
    font: FontRaster;
    glyph: BmChar;
}

function fontReady(font: FontRaster | undefined): font is FontRaster {
    return !!font && font.chars.size > 0 && font.atlas.width > 0 && font.atlas.height > 0;
}

function titleFont(title: { language?: string; value: string } | null | undefined, fonts: FontBook): FontRaster | null {
    const chinese = !!title && (title.language === 'simp_chinese' || CJK_RE.test(title.value));
    const primary = fonts[chinese ? 'chinese' : 'english'];
    if (fontReady(primary)) {
        return primary;
    }
    const secondary = fonts[chinese ? 'english' : 'chinese'];
    return fontReady(secondary) ? secondary : null;
}

// Glyph resolution order for one codepoint: the primary font, then the
// other font (mixed-script titles), else null for the fallback advance.
function resolveGlyph(font: FontRaster, codePoint: number, fonts: FontBook): GlyphHit | null {
    const glyph = font.chars.get(codePoint);
    if (glyph) {
        return { font, glyph };
    }
    const other = fonts[font.id === 'english' ? 'chinese' : 'english'];
    const alt = other && other.chars.get(codePoint);
    return alt && fontReady(other) ? { font: other, glyph: alt } : null;
}

function fontKerning(font: FontRaster, first: number, second: number): number {
    return first ? font.kernings.get(`${first}:${second}`) ?? 0 : 0;
}

// Advance for a codepoint missing from both fonts: Node has no system font
// to measure with, so the space glyph's advance (4px in vic_18) stands in.
function fallbackAdvance(font: FontRaster): number {
    return font.chars.get(32)?.xAdvance ?? 4;
}

function charAdvance(font: FontRaster, codePoint: number, prev: number, fonts: FontBook): number {
    const hit = resolveGlyph(font, codePoint, fonts);
    if (hit) {
        return hit.glyph.xAdvance + (hit.font === font ? fontKerning(font, prev, codePoint) : 0);
    }
    return fallbackAdvance(font);
}

function measureStyled(font: FontRaster, text: string, fonts: FontBook): number {
    let width = 0;
    let prev = 0;
    for (const ch of text) {
        const codePoint = ch.codePointAt(0) ?? 0;
        width += charAdvance(font, codePoint, prev, fonts);
        prev = codePoint;
    }
    return width;
}

// Splits styled runs into wrap tokens: CJK characters break individually,
// Latin words stay whole and wrap at word boundaries — whitespace opens a new
// token (leading the word it precedes, stripped when that word starts a line).
function tokenizeStyled(line: StyledToken[]): StyledToken[] {
    const tokens: StyledToken[] = [];
    let word: StyledToken | null = null;
    for (const run of line) {
        for (const ch of run.text) {
            if (CJK_RE.test(ch)) {
                if (word) {
                    tokens.push(word);
                    word = null;
                }
                tokens.push({ text: ch, color: run.color });
            } else if (/\s/.test(ch)) {
                if (word && word.color === run.color && /^\s+$/.test(word.text)) {
                    word.text += ch;
                } else {
                    if (word) {
                        tokens.push(word);
                    }
                    word = { text: ch, color: run.color };
                }
            } else if (word && word.color === run.color) {
                word.text += ch;
            } else {
                if (word) {
                    tokens.push(word);
                }
                word = { text: ch, color: run.color };
            }
        }
    }
    if (word) {
        tokens.push(word);
    }
    return tokens;
}

// Greedy wrap of one styled line at maxWidth; a token moved to a new line
// never carries leading spaces with it.
function wrapStyledLine(line: StyledToken[], maxWidth: number, font: FontRaster, fonts: FontBook): StyledToken[][] {
    const lines: StyledToken[][] = [];
    let current: StyledToken[] = [];
    let width = 0;
    for (let token of tokenizeStyled(line)) {
        if (current.length > 0 && width + measureStyled(font, token.text, fonts) > maxWidth) {
            lines.push(current);
            current = [];
            width = 0;
            token = { text: token.text.replace(/^\s+/, ''), color: token.color };
        } else if (current.length === 0) {
            token = { text: token.text.replace(/^\s+/, ''), color: token.color };
        }
        if (!token.text) {
            continue;
        }
        current.push(token);
        width += measureStyled(font, token.text, fonts);
    }
    if (current.length > 0 || lines.length === 0) {
        lines.push(current);
    }
    return lines;
}

// Splits parsed segments into explicit lines at newline boundaries.
function segmentLines(segments: { text: string; color: string | null }[]): StyledToken[][] {
    const lines: StyledToken[][] = [[]];
    for (const segment of segments) {
        const parts = segment.text.split('\n');
        parts.forEach((part, index) => {
            if (index > 0) {
                lines.push([]);
            }
            if (part) {
                lines[lines.length - 1].push({ text: part, color: segment.color });
            }
        });
    }
    return lines;
}

/** Full title pipeline: parse § colour codes, honor newlines, wrap. */
export function styledTitleLines(
    label: string,
    font: FontRaster,
    fonts: FontBook,
    maxWidth: number = TITLE_WIDTH,
    colors?: Readonly<Record<string, string>>,
): StyledToken[][] {
    const result: StyledToken[][] = [];
    for (const line of segmentLines(parseLocFormat(label, colors).segments)) {
        result.push(...wrapStyledLine(line, maxWidth, font, fonts));
    }
    return result;
}

function lineWidth(tokens: StyledToken[], font: FontRaster, fonts: FontBook): number {
    return tokens.reduce((sum, token) => sum + measureStyled(font, token.text, fonts), 0);
}

// Draws one wrapped line left-to-right: glyphs blit from the game font,
// tinted per § colour and baseline-aligned when the other font owns the
// glyph. Missing glyphs keep their advance but draw nothing.
function drawStyledLine(
    dst: DecodedImage,
    tokens: StyledToken[],
    x: number,
    lineTop: number,
    font: FontRaster,
    fonts: FontBook,
    defaultColor: string,
    forceColor?: string,
): void {
    let pen = x;
    let prev = 0;
    for (const token of tokens) {
        const tint = hexToRgb(forceColor ?? token.color ?? defaultColor);
        for (const ch of token.text) {
            const codePoint = ch.codePointAt(0) ?? 0;
            const hit = resolveGlyph(font, codePoint, fonts);
            if (hit) {
                const kerning = hit.font === font ? fontKerning(font, prev, codePoint) : 0;
                const baseline = lineTop + font.base;
                blitTinted(
                    dst,
                    Math.round(pen + hit.glyph.xOffset + kerning),
                    Math.round(baseline - hit.font.base + hit.glyph.yOffset),
                    hit.font.atlas,
                    { x: hit.glyph.x, y: hit.glyph.y, width: hit.glyph.width, height: hit.glyph.height },
                    tint,
                );
                pen += hit.glyph.xAdvance + kerning;
            } else {
                pen += fallbackAdvance(font);
            }
            prev = codePoint;
        }
    }
}

// Light-on-dark game text (white titles, option labels) carries a one-pixel
// dark shadow, so the glyph is drawn twice: solid black offset, then colour.
function drawShadowedStyledLine(
    dst: DecodedImage,
    tokens: StyledToken[],
    x: number,
    lineTop: number,
    font: FontRaster,
    fonts: FontBook,
    defaultColor: string,
): void {
    drawStyledLine(
        dst,
        tokens,
        x + TEXT_SHADOW_OFFSET,
        lineTop + TEXT_SHADOW_OFFSET,
        font,
        fonts,
        defaultColor,
        TEXT_SHADOW_COLOR,
    );
    drawStyledLine(dst, tokens, x, lineTop, font, fonts, defaultColor);
}

// --- mission card -------------------------------------------------------------

export interface MissionCardParts {
    /** `GFX_mission_icons_frame` texture (103x123). */
    frame?: DecodedImage;
    /** The mission's icon strip; frame 0 is drawn under the frame. */
    icon?: DecodedImage;
    iconFrames?: number;
    fonts?: FontBook;
}

/**
 * Composes the game-look mission card: icon underneath the frame texture
 * and the §-coloured title centred in the frame's lower slot (two
 * line-heights, top-aligned). Without a usable font the card degrades to
 * frame + icon.
 */
export function composeMissionCard(mission: HoverCardMissionWire, parts: MissionCardParts): DecodedImage {
    const card = blankImage(CARD_WIDTH, CARD_HEIGHT);
    if (parts.icon) {
        blitTinted(card, ICON_X, ICON_Y, parts.icon, frameRect(parts.icon, parts.iconFrames, 0), null);
    }
    if (parts.frame) {
        blit(card, 0, 0, parts.frame);
    }
    drawMissionTitle(card, mission, parts.fonts ?? {});
    return card;
}

function drawMissionTitle(card: DecodedImage, mission: HoverCardMissionWire, fonts: FontBook): void {
    const font = titleFont(mission.title, fonts);
    if (!font) {
        return;
    }
    const label = mission.title?.value || mission.id;
    const wrapped = styledTitleLines(label, font, fonts);
    // The title plaque fits two lines; text beyond that folds away instead of
    // spilling past the frame, with "..." marking the cut on the last line.
    const lines = wrapped.length > MAX_TITLE_LINES
        ? [...wrapped.slice(0, MAX_TITLE_LINES - 1), foldWithEllipsis(wrapped[MAX_TITLE_LINES - 1], font, fonts)]
        : wrapped;
    lines.forEach((tokens, index) => {
        const centered = TITLE_X + Math.max(0, (TITLE_WIDTH - lineWidth(tokens, font, fonts)) / 2);
        drawStyledLine(card, tokens, centered, TITLE_Y + index * font.lineHeight, font, fonts, '#ffffff');
    });
}

/** Truncates one wrapped line and appends "..." within the title width. */
function foldWithEllipsis(
    tokens: StyledToken[],
    font: FontRaster,
    fonts: FontBook,
): StyledToken[] {
    const dots = '...';
    const dotsWidth = measureStyled(font, dots, fonts);
    const kept = [...tokens];
    while (kept.length > 1 && lineWidth(kept, font, fonts) + dotsWidth > TITLE_WIDTH) {
        kept.pop();
    }
    const last = kept[kept.length - 1];
    if (last) {
        kept[kept.length - 1] = { text: `${last.text}${dots}`, color: last.color };
    } else {
        kept.push({ text: dots, color: null });
    }
    return kept;
}

/** Markdown image for a composed card, sized for hover display. */
export function missionCardMarkdown(dataUrl: string): string {
    return `![mission card](${toHoverImageUrl(dataUrl)}|width=${MISSION_CARD_DISPLAY_WIDTH})`;
}

// --- event card -------------------------------------------------------------------

export interface EventCardParts {
    backgroundTop?: DecodedImage;
    backgroundMiddle?: DecodedImage;
    backgroundBottomS?: DecodedImage;
    backgroundBottomM?: DecodedImage;
    backgroundBottomL?: DecodedImage;
    optionButton?: DecodedImage;
    /** The event's `picture` texture (a 512x132 banner in vanilla). */
    picture?: DecodedImage;
    fonts?: FontBook;
}

/** Picks the event's primary font from its title, else its description. */
function eventFont(event: HoverCardEventWire, fonts: FontBook): FontRaster | null {
    const probe = event.title ?? (event.desc ? { language: undefined, value: event.desc.value } : null);
    return titleFont(probe, fonts);
}

/**
 * Composes the game-look event window: stacked background chrome with the
 * picture banner at the top, centred white title, wrapped black description,
 * one button row per option, and the bottom piece sized for the option count
 * (S ≤2, M ≤4, L beyond; first available piece stands in when the preferred
 * one is missing). Unlike the engine — which clips the description at a
 * 128px box — the whole description wraps and the window grows (the middle
 * chrome tiles) to fit any length. § colours apply as authored; without a
 * usable font the card degrades to chrome + picture only.
 */
export function composeEventCard(event: HoverCardEventWire, parts: EventCardParts,
    region?: (key: string, label: string, top: number, height: number) => void): DecodedImage | undefined {
    const fonts = parts.fonts ?? {};
    const font = eventFont(event, fonts);
    const lineHeight = font ? font.lineHeight : 0;
    const descLines = font && event.desc
        ? styledTitleLines(event.desc.value, font, fonts, EVENT_DESC_WIDTH, EVENT_DESC_COLORS)
        : [];
    const descBottom = EVENT_DESC_Y + descLines.length * lineHeight;
    const optionsStart = Math.max(descBottom, EVENT_DESC_Y) + EVENT_OPTIONS_GAP;
    if (event.titleKey) region?.(event.titleKey, event.title?.value || event.titleKey, EVENT_TITLE_Y, lineHeight);
    if (event.descKey) region?.(event.descKey, event.desc?.value || event.descKey, EVENT_DESC_Y, descLines.length * lineHeight);
    event.options.forEach((opt, i) => region?.(opt.nameKey, opt.name?.value || opt.nameKey,
        optionsStart + i * EVENT_OPTION_STRIDE, EVENT_OPTION_HEIGHT));
    const optionsBottom = optionsStart + event.options.length * EVENT_OPTION_STRIDE;
    const bottoms = [parts.backgroundBottomS, parts.backgroundBottomM, parts.backgroundBottomL];
    const preferred = event.options.length <= 2 ? 0 : event.options.length <= 4 ? 1 : 2;
    const bottom = bottoms[preferred] ?? bottoms.find((candidate) => candidate !== undefined);
    const height = Math.max(
        EVENT_BG_TOP_Y + (parts.backgroundTop?.height ?? 0),
        parts.picture ? EVENT_PICTURE_Y + parts.picture.height : 0,
        optionsBottom + (bottom?.height ?? 8),
    );
    // A long description or a modded font can produce a very tall bitmap.
    // Let the panel render the complete text with native wrapping in that case.
    if (height > 4096) return undefined;
    const card = blankImage(EVENT_WIDTH, height);
    if (parts.backgroundTop) {
        blit(card, EVENT_BG_X, EVENT_BG_TOP_Y, parts.backgroundTop);
    }
    if (parts.picture) {
        blit(card, EVENT_PICTURE_X, EVENT_PICTURE_Y, parts.picture);
    }
    // The middle piece tiles vertically from below the top piece until the
    // options end, exactly where the engine stacks it behind the content.
    if (parts.backgroundMiddle) {
        for (let y = EVENT_BG_TOP_Y + (parts.backgroundTop?.height ?? 0); y < optionsBottom; y += parts.backgroundMiddle.height) {
            blit(card, EVENT_BG_X, y, parts.backgroundMiddle);
        }
    }
    if (bottom) {
        blit(card, EVENT_BG_X, optionsBottom, bottom);
    }
    if (font) {
        const title = styledTitleLines(event.title?.value || event.id, font, fonts, EVENT_WIDTH)[0] ?? [];
        drawShadowedStyledLine(
            card,
            title,
            (EVENT_WIDTH - lineWidth(title, font, fonts)) / 2,
            EVENT_TITLE_Y,
            font,
            fonts,
            EVENT_TITLE_COLOR,
        );
        descLines.forEach((tokens, index) => {
            drawStyledLine(card, tokens, EVENT_DESC_X, EVENT_DESC_Y + index * lineHeight, font, fonts, EVENT_DESC_COLOR);
        });
    }
    event.options.forEach((option, index) => {
        const y = optionsStart + index * EVENT_OPTION_STRIDE;
        if (parts.optionButton) {
            blit(card, EVENT_OPTION_X, y, parts.optionButton);
        }
        if (!font) {
            return;
        }
        const label = option.name?.value || option.nameKey;
        const [tokens] = styledTitleLines(label, font, fonts, EVENT_OPTION_WIDTH - 16);
        if (!tokens) {
            return;
        }
        drawShadowedStyledLine(
            card,
            tokens,
            EVENT_OPTION_X + (EVENT_OPTION_WIDTH - lineWidth(tokens, font, fonts)) / 2,
            y + Math.max(0, Math.floor((EVENT_OPTION_HEIGHT - lineHeight) / 2)),
            font,
            fonts,
            EVENT_OPTION_COLOR,
        );
    });
    return card;
}

/** Markdown image for a composed event card, sized for hover display. */
export function eventCardMarkdown(dataUrl: string): string {
    return `![event card](${toHoverImageUrl(dataUrl)}|width=${EVENT_CARD_DISPLAY_WIDTH})`;
}
