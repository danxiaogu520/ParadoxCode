// Texture and bitmap font caches belong to one mission canvas.
// Options can change while images are loading, so read visibility at draw time.
window.createMissionAssets = function (ctx, texturesEnabled, invalidateTitles, scheduleDraw) {
    'use strict';

    // --- game textures -----------------------------------------------------

    const textureImages = new Map(); // sprite name -> HTMLImageElement
    const failedTextures = new Set(); // sprite names that failed to decode
    const textureUrls = {}; // sprite name -> data URL, delivered via 'assets'

    // Merges a batch of decoded sprite data URLs (and, once per font
    // generation, the game bitmap fonts). Sprites arrive separately from the
    // per-keystroke preview payload (which is pure text); a name whose URL
    // changed on disk drops its cached image so the new pixels reload.
    function setAssets(message) {
        let changed = false;
        for (const [name, url] of Object.entries(message.textures || {})) {
            if (textureUrls[name] === url) {
                continue;
            }
            changed = true;
            if (url) {
                textureUrls[name] = url;
            } else {
                delete textureUrls[name];
            }
            if (name.startsWith('@')) invalidateTitles();
            textureImages.delete(name);
            failedTextures.delete(name);
        }
        if (message.fonts) {
            setFonts(message.fonts);
            changed = true;
        }
        if (changed) {
            scheduleDraw();
        }
    }

    // Returns the loaded image for a sprite, or null when no asset has been
    // delivered for it. Images decode asynchronously; drawing happens on `load`.
    // A failed decode is cached as a miss so the schematic fallback stays
    // reachable (a failed `Image` still reports `complete === true`).
    function textureImage(name) {
        if (!texturesEnabled() || !name || failedTextures.has(name)) {
            return null;
        }
        const url = textureUrls[name];
        if (!url) {
            return null;
        }
        let image = textureImages.get(name);
        if (!image) {
            image = new Image();
            image.onload = () => {
                if (name.startsWith('@')) invalidateTitles();
                scheduleDraw();
            };
            image.onerror = () => {
                if (textureImages.get(name) !== image) return;
                failedTextures.add(name);
                textureImages.delete(name);
                scheduleDraw();
            };
            image.src = url;
            textureImages.set(name, image);
        }
        return image.complete && image.naturalWidth > 0 ? image : null;
    }

    // --- game fonts -----------------------------------------------------------

    // § localisation colour parser, provided by media/format.js which is
    // loaded before this script.
    const parseLocFormat = window.LocFormat.parseLocFormat;

    // Game bitmap fonts delivered via the 'assets' message, keyed by id.
    // Rows are the compact wire format: chars[i] =
    // [id, x, y, w, h, xOffset, yOffset, xAdvance]; kernings[i] =
    // [first, second, amount].
    const fontBook = { english: null, chinese: null };

    function setFonts(fonts) {
        invalidateTitles();
        for (const id of ['english', 'chinese']) {
            const payload = fonts && fonts[id];
            if (!payload) {
                fontBook[id] = null;
                continue;
            }
            const chars = new Map();
            for (const row of payload.chars) {
                chars.set(row[0], {
                    x: row[1],
                    y: row[2],
                    w: row[3],
                    h: row[4],
                    xo: row[5],
                    yo: row[6],
                    adv: row[7],
                });
            }
            const kernings = new Map();
            for (const row of payload.kernings || []) {
                kernings.set(`${row[0]},${row[1]}`, row[2]);
            }
            const atlas = new Image();
            atlas.onload = () => {
                invalidateTitles();
                scheduleDraw();
            };
            atlas.onerror = () => {
                fontBook[id] = null;
                invalidateTitles();
                scheduleDraw();
            };
            atlas.src = payload.atlasUrl;
            fontBook[id] = { id, lineHeight: payload.lineHeight, base: payload.base, atlas, chars, kernings };
        }
        glyphTintCache.clear();
        scheduleDraw();
    }

    function fontReady(font) {
        return !!font && font.atlas.complete && font.atlas.naturalWidth > 0;
    }

    function fontKerning(font, first, second) {
        return first ? font.kernings.get(`${first},${second}`) || 0 : 0;
    }

    // CJK detection drives both font choice and per-character wrapping:
    // Chinese replace-file localisation carries l_english headers, so the
    // language tag alone cannot be trusted — the content decides.
    const CJK_RE = /[\u2e80-\u9fff\uf900-\ufaff\ufe30-\ufe4f\uff00-\uffef\u3000-\u303f]/;

    function titleFont(title) {
        const chinese = !!title && (title.language === 'simp_chinese' || CJK_RE.test(title.value));
        const primary = fontBook[chinese ? 'chinese' : 'english'];
        if (fontReady(primary)) {
            return primary;
        }
        const secondary = fontBook[chinese ? 'english' : 'chinese'];
        return fontReady(secondary) ? secondary : null;
    }

    // Glyph resolution order for one codepoint: the primary font, then the
    // other font (mixed-script titles), else null for the system fallback.
    function resolveGlyph(layout, codePoint) {
        if (layout.font) {
            const glyph = layout.font.chars.get(codePoint);
            if (glyph && fontReady(layout.font)) {
                return { font: layout.font, glyph };
            }
            const other = layout.font.id === 'english' ? fontBook.chinese : fontBook.english;
            const alt = other && other.chars.get(codePoint);
            if (alt && fontReady(other)) {
                return { font: other, glyph: alt };
            }
        }
        return null;
    }

    // Per-glyph tint cache: the font atlases are white-on-transparent, so a
    // coloured § run blits through a tiny canvas tinted with 'source-in'.
    // White draws straight from the atlas and skips the cache.
    const glyphTintCache = new Map();

    function glyphSource(font, glyph, codePoint, color) {
        if (color === '#ffffff') {
            return { source: font.atlas, sx: glyph.x, sy: glyph.y };
        }
        const key = `${font.id}|${codePoint}|${color}`;
        let canvas = glyphTintCache.get(key);
        if (!canvas) {
            canvas = document.createElement('canvas');
            canvas.width = Math.max(1, glyph.w);
            canvas.height = Math.max(1, glyph.h);
            const g = canvas.getContext('2d');
            g.drawImage(font.atlas, glyph.x, glyph.y, glyph.w, glyph.h, 0, 0, glyph.w, glyph.h);
            g.globalCompositeOperation = 'source-in';
            g.fillStyle = color;
            g.fillRect(0, 0, canvas.width, canvas.height);
            if (glyphTintCache.size > 8192) {
                glyphTintCache.clear(); // hard cap; titles revisit few glyphs
            }
            glyphTintCache.set(key, canvas);
        }
        return { source: canvas, sx: 0, sy: 0 };
    }

    // Advance of one character in screen pixels, kerned against `prev` when
    // the primary font owns both; the system font estimates the rest.
    function charAdvance(layout, codePoint, prev) {
        const hit = resolveGlyph(layout, codePoint);
        if (hit) {
            const kerning = hit.font === layout.font ? fontKerning(hit.font, prev, codePoint) : 0;
            return (hit.glyph.adv + kerning) * layout.zoom;
        }
        ctx.font = layout.sysFont;
        return ctx.measureText(String.fromCodePoint(codePoint)).width;
    }

    function measureStyled(layout, text) {
        if (!layout.font) {
            // Measure the shaped word, including kerning and ligatures.
            ctx.font = layout.sysFont;
            return ctx.measureText(text).width;
        }
        let width = 0;
        let prev = 0;
        for (const ch of text) {
            const codePoint = ch.codePointAt(0);
            width += charAdvance(layout, codePoint, prev);
            prev = codePoint;
        }
        return width;
    }

    function flagImage(token) {
        return token.flag ? textureImage(token.text) : null;
    }

    function measureToken(token, layout) {
        const flag = flagImage(token);
        return flag ? layout.flagHeight * flag.naturalWidth / flag.naturalHeight : measureStyled(layout, token.text);
    }

    // Splits styled runs into wrap tokens: CJK characters break individually,
    // Latin words stay whole and wrap at word boundaries — whitespace opens a
    // new token (leading the word it precedes, stripped when that word starts
    // a line).
    function tokenizeStyled(line) {
        const tokens = [];
        let word = null;
        for (const run of line) {
            if (run.flag) {
                if (word) tokens.push(word);
                word = null;
                tokens.push(run);
                continue;
            }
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
    function wrapStyledLine(line, maxWidth, layout) {
        const lines = [];
        let current = [];
        let width = 0;
        for (let token of tokenizeStyled(line)) {
            if (current.length > 0 && width + measureToken(token, layout) > maxWidth) {
                lines.push(current);
                current = [];
                width = 0;
            }
            if (current.length === 0 && !token.flag) {
                token = { text: token.text.trimStart(), color: token.color };
            }
            if (!token.text) {
                continue;
            }
            current.push(token);
            width += measureToken(token, layout);
        }
        if (current.length > 0 || lines.length === 0) {
            lines.push(current);
        }
        return lines;
    }

    // Splits parsed segments into explicit lines at newline boundaries.
    function segmentLines(segments) {
        const lines = [[]];
        for (const segment of segments) {
            if (segment.flag) {
                lines[lines.length - 1].push(segment);
                continue;
            }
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

    // Full title pipeline: parse § colour codes, honor newlines, wrap.
    function styledLines(text, maxWidth, layout) {
        const result = [];
        for (const line of segmentLines(parseLocFormat(text).segments)) {
            result.push(...wrapStyledLine(line, maxWidth, layout));
        }
        return result;
    }

    function lineWidth(tokens, layout) {
        let width = 0;
        for (const token of tokens) {
            width += measureToken(token, layout);
        }
        return width;
    }

    // Draws one wrapped line left-to-right from x. Glyphs blit from the game
    // font (tinted per § colour, baseline-aligned when the other font owns
    // the glyph); characters missing from both fonts fall back to a
    // system-font run. `layout.baseline` is the baseline offset from line top.
    function drawStyledLine(tokens, x, lineTop, layout) {
        let pen = x;
        let prev = 0;
        let run = null; // pending system-font run { text, color }
        const flushRun = (advance = true) => {
            if (!run || !run.text) {
                return;
            }
            ctx.font = layout.sysFont;
            ctx.textAlign = 'left';
            ctx.textBaseline = 'alphabetic';
            ctx.fillStyle = run.color ?? layout.defaultColor;
            ctx.fillText(run.text, pen, lineTop + layout.baseline);
            if (advance) pen += ctx.measureText(run.text).width;
            run = null;
        };
        for (const token of tokens) {
            const flag = flagImage(token);
            if (flag) {
                flushRun();
                const height = layout.flagHeight;
                const width = height * flag.naturalWidth / flag.naturalHeight;
                ctx.drawImage(flag, pen, lineTop + layout.baseline - height, width, height);
                pen += width;
                prev = 0;
                continue;
            }
            const color = token.color ?? null;
            for (const ch of token.text) {
                const codePoint = ch.codePointAt(0);
                const hit = resolveGlyph(layout, codePoint);
                if (hit) {
                    flushRun();
                    const kerning = hit.font === layout.font
                        ? fontKerning(hit.font, prev, codePoint) * layout.zoom
                        : 0;
                    const baseline = lineTop + layout.baseline;
                    const top = baseline - hit.font.base * layout.zoom;
                    const { source, sx, sy } = glyphSource(hit.font, hit.glyph, codePoint, token.color ?? layout.defaultColor);
                    ctx.drawImage(
                        source,
                        sx,
                        sy,
                        hit.glyph.w,
                        hit.glyph.h,
                        pen + hit.glyph.xo * layout.zoom + kerning,
                        top + hit.glyph.yo * layout.zoom,
                        hit.glyph.w * layout.zoom,
                        hit.glyph.h * layout.zoom,
                    );
                    pen += hit.glyph.adv * layout.zoom + kerning;
                } else if (run && run.color === color) {
                    run.text += ch;
                } else {
                    flushRun();
                    run = { text: ch, color };
                }
                prev = codePoint;
            }
        }
        flushRun(false);
    }

    return { setAssets, textureImage, textureUrls, styledLines, lineWidth, titleFont, drawStyledLine };
};
