// Bitmap-font canvas renderer for the EU4 Event Preview webview.
//
// Embedded inline inside the event preview HTML (and testable directly in Node
// VM). Consumes subset BMFont payloads packed by the extension host from the
// vanilla `eventwindow.gui` fonts (`vic_29s` title, `vic_18_black` description,
// `vic_18` option buttons) and their Chinese-mod remappings (`zh-hans-24`,
// `zh-hans-16`). Keeps HTML fallback text untouched when a font fails to load,
// preserves baked-in shadows (`vic_29s`) via multiplicative tinting, draws
// inline `@TAG` flags, and slices tall descriptions so arbitrarily long events
// never hit GPU canvas height limits.

(function (global) {
    'use strict';

    const CJK_RE = /[\u2e80-\u9fff\uf900-\ufaff\ufe30-\ufe4f\uff00-\uffef\u3000-\u303f]/;
    const MAX_SLICE_HEIGHT = 2048;

    function parseColorToRgb(color) {
        if (typeof color !== 'string') {
            return null;
        }
        const trimmed = color.trim();
        let match = /^#([0-9a-f]{6})$/i.exec(trimmed);
        if (match) {
            const value = Number.parseInt(match[1], 16);
            return { r: (value >> 16) & 0xff, g: (value >> 8) & 0xff, b: value & 0xff };
        }
        match = /^#([0-9a-f]{3})$/i.exec(trimmed);
        if (match) {
            return {
                r: Number.parseInt(match[1][0] + match[1][0], 16),
                g: Number.parseInt(match[1][1] + match[1][1], 16),
                b: Number.parseInt(match[1][2] + match[1][2], 16),
            };
        }
        match = /^rgba?\(\s*(\d+(?:\.\d+)?)\s*,\s*(\d+(?:\.\d+)?)\s*,\s*(\d+(?:\.\d+)?)/i.exec(trimmed);
        if (match) {
            return {
                r: Math.max(0, Math.min(255, Math.round(Number(match[1])))),
                g: Math.max(0, Math.min(255, Math.round(Number(match[2])))),
                b: Math.max(0, Math.min(255, Math.round(Number(match[3])))),
            };
        }
        return null;
    }

    function renderEventBitmapPreview(data, onPainted) {
        if (!data || !Array.isArray(data.blocks) || data.blocks.length === 0) {
            if (onPainted) onPainted();
            return;
        }

        const fonts = new Map();
        const flagImages = new Map();
        const glyphTintCache = new Map();
        const pending = [];

        function loadImage(src) {
            const img = new Image();
            let settled = false;
            const promise = new Promise((resolve) => {
                const finish = () => {
                    if (settled) return;
                    settled = true;
                    resolve(img);
                };
                img.onload = finish;
                img.onerror = finish;
                img.src = src;
                if (img.complete && img.naturalWidth > 0) {
                    finish();
                }
            });
            return { img, promise };
        }

        for (const [key, payload] of Object.entries(data.fonts || {})) {
            if (!payload || !payload.atlasUrl) {
                continue;
            }
            const chars = new Map();
            let minX = 0;
            let minY = 0;
            let maxY = payload.lineHeight;
            let maxRightOver = 0;
            for (const row of payload.chars || []) {
                const glyph = {
                    x: row[1],
                    y: row[2],
                    w: row[3],
                    h: row[4],
                    xo: row[5],
                    yo: row[6],
                    adv: row[7],
                };
                chars.set(row[0], glyph);
                if (glyph.w > 0 && glyph.h > 0) {
                    if (glyph.xo < minX) minX = glyph.xo;
                    if (glyph.yo < minY) minY = glyph.yo;
                    if (glyph.yo + glyph.h > maxY) maxY = glyph.yo + glyph.h;
                    const rightOver = glyph.xo + glyph.w - glyph.adv;
                    if (rightOver > maxRightOver) maxRightOver = rightOver;
                }
            }
            const kernings = new Map();
            for (const row of payload.kernings || []) {
                kernings.set(`${row[0]},${row[1]}`, row[2]);
            }
            const { img, promise } = loadImage(payload.atlasUrl);
            pending.push(promise);
            fonts.set(key, {
                key,
                id: payload.id,
                lineHeight: payload.lineHeight,
                base: payload.base,
                shaded: !!payload.shaded,
                atlas: img,
                chars,
                kernings,
                minX,
                minY,
                maxY,
                maxRightOver,
            });
        }

        for (const [tag, url] of Object.entries(data.flags || {})) {
            if (!url) continue;
            const { img, promise } = loadImage(url);
            pending.push(promise);
            flagImages.set(tag, img);
        }

        function imageReady(img) {
            return !!img && img.complete && img.naturalWidth > 0 && img.naturalHeight > 0;
        }

        function fontReady(font) {
            return !!font && imageReady(font.atlas) && font.chars.size > 0;
        }

        function fontKerning(font, first, second) {
            return first ? font.kernings.get(`${first},${second}`) || 0 : 0;
        }

        function resolveGlyph(layout, codePoint) {
            const glyph = layout.font.chars.get(codePoint);
            if (glyph) {
                return { font: layout.font, glyph };
            }
            if (layout.fallback && fontReady(layout.fallback)) {
                const alt = layout.fallback.chars.get(codePoint);
                if (alt) {
                    return { font: layout.fallback, glyph: alt };
                }
            }
            return null;
        }

        function glyphSource(font, glyph, codePoint, color) {
            const rgb = parseColorToRgb(color) || { r: 255, g: 255, b: 255 };
            if (rgb.r === 255 && rgb.g === 255 && rgb.b === 255) {
                return { source: font.atlas, sx: glyph.x, sy: glyph.y };
            }
            const cacheKey = `${font.key}|${codePoint}|${rgb.r},${rgb.g},${rgb.b}`;
            let tinted = glyphTintCache.get(cacheKey);
            if (!tinted) {
                tinted = document.createElement('canvas');
                tinted.width = Math.max(1, glyph.w);
                tinted.height = Math.max(1, glyph.h);
                const g = tinted.getContext('2d');
                g.drawImage(font.atlas, glyph.x, glyph.y, glyph.w, glyph.h, 0, 0, glyph.w, glyph.h);
                const isBlack = rgb.r === 0 && rgb.g === 0 && rgb.b === 0;
                if (font.shaded && !isBlack && typeof g.getImageData === 'function' && typeof g.putImageData === 'function') {
                    // Multiplicative tinting matches Clausewitz's shader: white
                    // strokes take the § colour while baked-in dark shadows stay black.
                    const imgData = g.getImageData(0, 0, tinted.width, tinted.height);
                    const px = imgData.data;
                    for (let i = 0; i < px.length; i += 4) {
                        if (px[i + 3] === 0) continue;
                        px[i] = (px[i] * rgb.r + 127) / 255 | 0;
                        px[i + 1] = (px[i + 1] * rgb.g + 127) / 255 | 0;
                        px[i + 2] = (px[i + 2] * rgb.b + 127) / 255 | 0;
                    }
                    g.putImageData(imgData, 0, 0);
                } else {
                    g.globalCompositeOperation = 'source-in';
                    g.fillStyle = `rgb(${rgb.r},${rgb.g},${rgb.b})`;
                    g.fillRect(0, 0, tinted.width, tinted.height);
                }
                if (glyphTintCache.size > 8192) {
                    glyphTintCache.clear();
                }
                glyphTintCache.set(cacheKey, tinted);
            }
            return { source: tinted, sx: 0, sy: 0 };
        }

        function flagImageFor(token) {
            if (!token.flag) return null;
            const img = flagImages.get(token.flag);
            return imageReady(img) ? img : null;
        }

        function charAdvance(layout, measureCtx, codePoint, prev) {
            const hit = resolveGlyph(layout, codePoint);
            if (hit) {
                const kerning = hit.font === layout.font ? fontKerning(hit.font, prev, codePoint) : 0;
                return hit.glyph.adv + kerning;
            }
            measureCtx.font = layout.sysFont;
            return measureCtx.measureText(String.fromCodePoint(codePoint)).width;
        }

        function measureText(layout, measureCtx, text, prevStart) {
            let width = 0;
            let prev = prevStart || 0;
            for (const ch of text) {
                const cp = ch.codePointAt(0);
                width += charAdvance(layout, measureCtx, cp, prev);
                prev = cp;
            }
            return { width, prev };
        }

        function measureToken(token, layout, measureCtx, prev) {
            const flag = flagImageFor(token);
            if (flag) {
                return { width: layout.flagHeight * flag.naturalWidth / flag.naturalHeight, prev: 0 };
            }
            return measureText(layout, measureCtx, token.text, prev);
        }

        function segmentLines(segments) {
            const lines = [[]];
            for (const segment of segments) {
                if (segment.flag) {
                    lines[lines.length - 1].push(segment);
                    continue;
                }
                const parts = segment.text.split('\n');
                for (let i = 0; i < parts.length; i += 1) {
                    if (i > 0) {
                        lines.push([]);
                    }
                    if (parts[i]) {
                        lines[lines.length - 1].push({ text: parts[i], color: segment.color });
                    }
                }
            }
            return lines;
        }

        function tokenizeStyled(line) {
            const tokens = [];
            let word = null;
            for (const run of line) {
                if (run.flag) {
                    if (word) {
                        tokens.push(word);
                        word = null;
                    }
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
                            if (word) tokens.push(word);
                            word = { text: ch, color: run.color };
                        }
                    } else if (word && word.color === run.color && !/^\s+$/.test(word.text)) {
                        word.text += ch;
                    } else {
                        if (word) tokens.push(word);
                        word = { text: ch, color: run.color };
                    }
                }
            }
            if (word) {
                tokens.push(word);
            }
            return tokens;
        }

        function wrapStyledLine(line, maxWidth, layout, measureCtx) {
            const wrapped = [];
            let current = [];
            let width = 0;
            let prev = 0;
            const flush = () => {
                while (current.length > 0 && !current[current.length - 1].flag && /^\s+$/.test(current[current.length - 1].text)) {
                    current.pop();
                }
                let finalWidth = 0;
                let p = 0;
                for (const item of current) {
                    const m = measureToken(item, layout, measureCtx, p);
                    finalWidth += m.width;
                    p = m.prev;
                }
                wrapped.push({ tokens: current, width: finalWidth });
                current = [];
                width = 0;
                prev = 0;
            };
            for (let token of tokenizeStyled(line)) {
                let measured = measureToken(token, layout, measureCtx, prev);
                if (current.length > 0 && width + measured.width > maxWidth) {
                    flush();
                    if (!token.flag) {
                        token = { text: token.text.trimStart(), color: token.color };
                    }
                    if (!token.text) continue;
                    measured = measureToken(token, layout, measureCtx, 0);
                }
                if (current.length === 0 && !token.flag && measured.width > maxWidth && [...token.text].length > 1) {
                    // Break an over-wide unbroken token character-by-character so it never clips.
                    for (const ch of token.text) {
                        const chToken = { text: ch, color: token.color };
                        const chMeasured = measureToken(chToken, layout, measureCtx, prev);
                        if (current.length > 0 && width + chMeasured.width > maxWidth) {
                            flush();
                        }
                        const placed = measureToken(chToken, layout, measureCtx, prev);
                        const last = current[current.length - 1];
                        if (last && !last.flag && last.color === chToken.color) {
                            last.text += ch;
                        } else {
                            current.push(chToken);
                        }
                        width += placed.width;
                        prev = placed.prev;
                    }
                    continue;
                }
                current.push(token);
                width += measured.width;
                prev = measured.prev;
            }
            if (current.length > 0) {
                flush();
            } else if (wrapped.length === 0) {
                wrapped.push({ tokens: [], width: 0 });
            }
            return wrapped;
        }

        function drawStyledLine(ctx, tokens, x, lineTop, layout) {
            let pen = x;
            let prev = 0;
            let run = null;
            const flushRun = () => {
                if (!run || !run.text) return;
                ctx.font = layout.sysFont;
                ctx.textAlign = 'left';
                ctx.textBaseline = 'alphabetic';
                ctx.fillStyle = run.color || layout.defaultColor;
                ctx.fillText(run.text, pen, lineTop + layout.font.base);
                pen += ctx.measureText(run.text).width;
                run = null;
            };
            for (const token of tokens) {
                const flag = flagImageFor(token);
                if (flag) {
                    flushRun();
                    const height = layout.flagHeight;
                    const width = height * flag.naturalWidth / flag.naturalHeight;
                    ctx.drawImage(flag, Math.round(pen), Math.round(lineTop + layout.font.base - height), width, height);
                    pen += width;
                    prev = 0;
                    continue;
                }
                const color = token.color || null;
                for (const ch of token.text) {
                    const cp = ch.codePointAt(0);
                    const hit = resolveGlyph(layout, cp);
                    if (hit) {
                        flushRun();
                        const kerning = hit.font === layout.font ? fontKerning(hit.font, prev, cp) : 0;
                        if (hit.glyph.w > 0 && hit.glyph.h > 0) {
                            const baseline = lineTop + layout.font.base;
                            const top = baseline - hit.font.base;
                            const drawColor = color || layout.defaultColor;
                            const { source, sx, sy } = glyphSource(hit.font, hit.glyph, cp, drawColor);
                            ctx.drawImage(
                                source,
                                sx,
                                sy,
                                hit.glyph.w,
                                hit.glyph.h,
                                Math.round(pen + hit.glyph.xo + kerning),
                                Math.round(top + hit.glyph.yo),
                                hit.glyph.w,
                                hit.glyph.h,
                            );
                        }
                        pen += hit.glyph.adv + kerning;
                        prev = cp;
                    } else if (run && run.color === color) {
                        run.text += ch;
                        prev = 0;
                    } else {
                        flushRun();
                        run = { text: ch, color };
                        prev = 0;
                    }
                }
            }
            flushRun();
        }

        const measureCanvas = document.createElement('canvas');
        const measureCtx = measureCanvas.getContext('2d');

        function paintAll() {
            const bodyStyle = getComputedStyle(document.body);
            const sysFontFamily = bodyStyle.fontFamily || 'sans-serif';
            const dpr = Math.max(1, Math.min(4, global.devicePixelRatio || 1));

            for (const block of data.blocks) {
                const slot = document.querySelector(`[data-bm="${block.id}"]`);
                if (!slot) continue;
                const host = slot.querySelector('.bm-canvas-host');
                if (!host) continue;
                const font = fonts.get(block.font);
                if (!fontReady(font)) {
                    slot.classList.remove('bm-ready');
                    host.replaceChildren();
                    continue;
                }
                const fallback = block.fallback ? fonts.get(block.fallback) : null;
                const slotStyle = getComputedStyle(slot);
                const defaultColor = block.defaultColor || slotStyle.color || bodyStyle.color || '#ffffff';
                const layout = {
                    font,
                    fallback: fontReady(fallback) ? fallback : null,
                    defaultColor,
                    flagHeight: font.base,
                    sysFont: `${slotStyle.fontWeight || 'normal'} ${Math.max(8, font.base)}px ${sysFontFamily}`,
                };

                const padLeft = Math.max(0, -font.minX, layout.fallback ? -layout.fallback.minX : 0);
                const padRight = Math.max(0, font.maxRightOver, layout.fallback ? layout.fallback.maxRightOver : 0);
                const topBleed = Math.max(0, -font.minY, layout.fallback ? -layout.fallback.minY : 0);
                const bottomBleed = Math.max(
                    0,
                    font.maxY - font.lineHeight,
                    layout.fallback ? layout.fallback.maxY - layout.fallback.lineHeight : 0,
                );
                const textWidth = Math.max(16, block.width - padLeft - padRight);

                const lines = [];
                for (const line of segmentLines(block.segments)) {
                    lines.push(...wrapStyledLine(line, textWidth, layout, measureCtx));
                }

                const textHeight = lines.length * font.lineHeight;
                const padY = block.padY || 0;
                let totalHeight;
                let startY;
                if (block.valign === 'middle') {
                    const naturalHeight = textHeight + topBleed + bottomBleed + padY * 2;
                    totalHeight = Math.max(block.minHeight || 0, naturalHeight);
                    startY = Math.max(topBleed, Math.floor((totalHeight - textHeight) / 2));
                } else {
                    startY = topBleed;
                    totalHeight = Math.max(block.minHeight || 0, startY + textHeight + bottomBleed);
                }
                totalHeight = Math.max(1, Math.ceil(totalHeight));

                const canvases = [];
                for (let sliceTop = 0; sliceTop < totalHeight; sliceTop += MAX_SLICE_HEIGHT) {
                    const sliceHeight = Math.min(MAX_SLICE_HEIGHT, totalHeight - sliceTop);
                    const canvas = document.createElement('canvas');
                    canvas.width = Math.max(1, Math.round(block.width * dpr));
                    canvas.height = Math.max(1, Math.round(sliceHeight * dpr));
                    canvas.className = 'bm-canvas';
                    canvas.style.aspectRatio = `${block.width} / ${sliceHeight}`;
                    const ctx = canvas.getContext('2d');
                    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

                    const firstLine = Math.max(0, Math.floor((sliceTop - startY - bottomBleed) / font.lineHeight));
                    const lastLine = Math.min(
                        lines.length - 1,
                        Math.ceil((sliceTop + sliceHeight - startY + topBleed) / font.lineHeight),
                    );
                    for (let i = firstLine; i <= lastLine; i += 1) {
                        const line = lines[i];
                        if (line.tokens.length === 0) continue;
                        const x = block.align === 'center'
                            ? padLeft + Math.max(0, (textWidth - line.width) / 2)
                            : padLeft;
                        drawStyledLine(ctx, line.tokens, x, startY + i * font.lineHeight - sliceTop, layout);
                    }
                    canvases.push(canvas);
                }
                host.replaceChildren(...canvases);
                slot.classList.add('bm-ready');
            }
        }

        const hasThemeColorBlock = data.blocks.some((block) => !block.defaultColor);

        Promise.all(pending).then(() => {
            paintAll();
            if (onPainted) onPainted();
            document.fonts?.addEventListener('loadingdone', paintAll);
            if (hasThemeColorBlock && typeof MutationObserver !== 'undefined') {
                new MutationObserver(() => {
                    glyphTintCache.clear();
                    paintAll();
                }).observe(document.body, { attributes: true, attributeFilter: ['class', 'style'] });
            }
        });
    }

    const api = { parseColorToRgb, renderEventBitmapPreview };
    if (typeof module !== 'undefined' && module.exports) {
        module.exports = api;
    } else {
        global.EventBitmapPreview = api;
    }
})(typeof window !== 'undefined' ? window : globalThis);
