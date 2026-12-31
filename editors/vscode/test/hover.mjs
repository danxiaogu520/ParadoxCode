// Hover texture markdown and mission/event bitmap compositing contracts.
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const scriptDir = dirname(fileURLToPath(import.meta.url));

// --- hover texture assembly --------------------------------------------------------

{
    const hover = require(join(scriptDir, '..', 'out', 'hover/textures.js'));
    assert.equal(hover.extractSpriteHoverName('### sprite `GFX_x`\n\n#### Resolved definition'), 'GFX_x');
    assert.equal(hover.extractSpriteHoverName('### event_modifier `GFX_x`'), undefined);
    assert.equal(hover.extractSpriteHoverName('plain text'), undefined);

    const line = '\t\ttexturefile = "gfx/interface/missions/conquest_1550.dds"';
    assert.equal(
        hover.texturefileValueAt(line, line.indexOf('"') + 5),
        'gfx/interface/missions/conquest_1550.dds',
    );
    assert.equal(hover.texturefileValueAt(line, 2), undefined); // cursor on the key
    assert.equal(hover.texturefileValueAt('icon = "GFX_x"', 8), undefined);
    assert.equal(hover.texturefileValueAt('texturefile = "unterminated', 20), undefined);
    assert.equal(hover.texturefileValueAt('texturefile = bare/texture.dds', 20), 'bare/texture.dds');
    assert.equal(hover.texturefileValueAt('texturefile = bare/texture.dds', 5), undefined);

    // A frame-strip sprite wider than the hover cap carries |width=400.
    const preview = { name: 'GFX_x', rel: 'gfx/interface/x.dds', frames: 4, url: 'data:image/png;base64,AAA', width: 800 };
    const appended = hover.appendTextureSection('### sprite `GFX_x`', preview);
    assert.ok(appended.startsWith('### sprite `GFX_x`\n\n#### Texture\n\n- Path: `gfx/interface/x.dds`\n\n'));
    assert.ok(!appended.includes('Frames:'));
    assert.ok(appended.endsWith('![GFX_x](data:image/png;base64,AAA|width=400)'));
    // Single-frame, narrow sprites render at natural size without a suffix.
    const single = hover.appendTextureSection('m', { name: 'GFX_y', rel: 'y.dds', url: 'data:image/png;base64,BBB', width: 90 });
    assert.ok(!single.includes('Frames:'));
    assert.ok(single.includes('![GFX_y](data:image/png;base64,BBB)'));
    const standalone = hover.texturefileHoverMarkdown(preview);
    assert.ok(standalone.startsWith('#### Texture\n\n- Path: `gfx/interface/x.dds`\n\n'));
    assert.ok(standalone.includes('|width=400'));
    const source = 'Defined in [interface/test.gfx](file:///interface/test.gfx#L3,2)';
    const chinese = source.replace('Defined in', '定义于');
    assert.ok(hover.appendTextureSection('### sprite `GFX_x`\n\n' + chinese, preview).endsWith('\n\n' + chinese));
    const sprite = '### sprite `GFX_x`\n\n' + source;
    assert.ok(hover.appendTextureSection(sprite, preview).endsWith('\n\n' + source));
    assert.equal(
        hover.insertHoverSection(sprite, '[Preview Event](command:paradoxcode.previewEvent)'),
        '### sprite `GFX_x`\n\n[Preview Event](command:paradoxcode.previewEvent)\n\n' + source,
    );

    // VS Code's Hover class always wraps contents in an array, and the
    // languageclient's MarkupContent conversion is a bare MarkdownString;
    // both shapes must yield the markdown payload (regression: the array
    // shape used to silently disable every sprite hover augmentation).
    const markdown = { value: '### sprite `GFX_x`' };
    assert.equal(hover.markdownFromHoverContents(markdown), markdown);
    assert.equal(hover.markdownFromHoverContents([markdown]), markdown);
    assert.equal(
        hover.markdownFromHoverContents([{ value: 'first' }, { value: 'second' }]).value,
        'first',
    );
    assert.equal(hover.markdownFromHoverContents('plain marked string'), undefined);
    assert.equal(hover.markdownFromHoverContents([{ language: 'eu4', value: 'code' }]), undefined);
    assert.equal(hover.markdownFromHoverContents([{ value: 42 }]), undefined);
    assert.equal(hover.markdownFromHoverContents(null), undefined);
}

// --- hover mission-card compositor (src/hover/cards.ts) -----------------------------

{
    const cards = require(join(scriptDir, '..', 'out', 'hover/cards.js'));

    function makeImage(width, height, fill = [0, 0, 0, 0]) {
        const pixels = new Uint8Array(width * height * 4);
        for (let i = 0; i < pixels.length; i += 4) {
            pixels.set(fill, i);
        }
        return { width, height, pixels };
    }

    const px = (image, x, y) => [
        ...image.pixels.subarray((y * image.width + x) * 4, (y * image.width + x) * 4 + 4),
    ];
    const near = (actual, expected, tol = 2) =>
        actual.every((value, index) => Math.abs(value - expected[index]) <= tol);

    // frameRect: horizontal strips divide the atlas width; invalid frames = 1.
    const strip = makeImage(99, 33, [255, 255, 255, 255]);
    assert.deepEqual(cards.frameRect(strip, 3, 0), { x: 0, y: 0, width: 33, height: 33 });
    assert.deepEqual(cards.frameRect(strip, 3, 2), { x: 66, y: 0, width: 33, height: 33 });
    assert.deepEqual(cards.frameRect(strip, undefined, 0), { x: 0, y: 0, width: 99, height: 33 });
    assert.deepEqual(cards.frameRect(strip, 0, 5), { x: 0, y: 0, width: 99, height: 33 });

    // blitTinted: alpha-over onto transparent, then a second coat.
    {
        const dst = makeImage(1, 1);
        cards.blitTinted(dst, 0, 0, makeImage(1, 1, [10, 20, 30, 128]), { x: 0, y: 0, width: 1, height: 1 }, null);
        assert.ok(near(px(dst, 0, 0), [10, 20, 30, 128]));
        cards.blitTinted(dst, 0, 0, makeImage(1, 1, [200, 200, 200, 64]), { x: 0, y: 0, width: 1, height: 1 }, null);
        assert.ok(near(px(dst, 0, 0), [86, 92, 98, 160]));
    }
    // Tint multiplies RGB and keeps alpha (the § colour model).
    {
        const dst = makeImage(1, 1);
        cards.blitTinted(
            dst, 0, 0, makeImage(1, 1, [255, 255, 255, 255]),
            { x: 0, y: 0, width: 1, height: 1 }, { r: 181, g: 61, b: 61 },
        );
        assert.deepEqual(px(dst, 0, 0), [181, 61, 61, 255]);
    }
    // Destination clipping keeps partial blits inside the canvas.
    {
        const dst = makeImage(2, 1);
        cards.blitTinted(dst, -1, 0, makeImage(2, 1, [9, 9, 9, 255]), { x: 0, y: 0, width: 2, height: 1 }, null);
        assert.deepEqual(px(dst, 0, 0), [9, 9, 9, 255]); // src column 1
        assert.deepEqual(px(dst, 1, 0), [0, 0, 0, 0]);
    }

    // A hand-built font: 'A'/'B' as 4x4 white blocks (advance 6, A:B kerning
    // -1), space with advance 4, plus CJK glyphs '测'/'试' (advance 10).
    function glyphFont(id, charIds, advance) {
        const atlas = makeImage(charIds.length * 5, 4, [0, 0, 0, 0]);
        const chars = new Map();
        charIds.forEach((codePoint, index) => {
            const x0 = index * 5;
            for (let y = 0; y < 4; y += 1) {
                for (let x = 0; x < 4; x += 1) {
                    atlas.pixels.set([255, 255, 255, 255], (y * atlas.width + x0 + x) * 4);
                }
            }
            chars.set(codePoint, { x: x0, y: 0, width: 4, height: 4, xOffset: 0, yOffset: 0, xAdvance: advance });
        });
        chars.set(32, { x: 0, y: 0, width: 0, height: 0, xOffset: 0, yOffset: 0, xAdvance: 4 });
        return { id, lineHeight: 10, base: 8, chars, kernings: new Map([['65:66', -1]]), atlas };
    }

    const latinFont = glyphFont('english', [65, 66, 46], 6);
    latinFont.chars.get(46).xAdvance = 4; // '.' narrower than letters
    const cjkFont = glyphFont('chinese', [0x6d4b, 0x8bd5], 10);
    const blankMission = {
        id: 'probe', icon: 'GFX_probe', titleKey: 'probe_title',
        title: null, required: [],
    };

    // Card geometry: 103x123 canvas; the icon shows through a translucent
    // frame at (22,20).
    {
        const frame = makeImage(103, 123, [0, 0, 0, 128]);
        const icon = makeImage(59, 63, [255, 0, 0, 255]);
        const card = cards.composeMissionCard(blankMission, { frame, icon });
        assert.equal(card.width, 103);
        assert.equal(card.height, 123);
        assert.ok(near(px(card, 40, 40), [127, 0, 0, 255])); // icon under the half-frame
        assert.deepEqual(px(card, 5, 5), [0, 0, 0, 128]); // frame alone

        // 66-wide icon strip, white in frame 0's 22 columns and red beyond:
        // if the frame crop failed, the red would bleed into the card.
        const strip = makeImage(66, 33, [255, 0, 0, 255]);
        for (let x = 0; x < 22; x += 1) {
            for (let y = 0; y < 33; y += 1) {
                strip.pixels.set([255, 255, 255, 255], (y * strip.width + x) * 4);
            }
        }
        const cropped = cards.composeMissionCard(blankMission, { frame, icon: strip, iconFrames: 3 });
        assert.ok(near(px(cropped, 30, 30), [127, 127, 127, 255])); // icon frame 0 (22px wide)
        assert.deepEqual(px(cropped, 46, 30), [0, 0, 0, 128]); // beyond the cropped frame
    }

    // Title: centred, baseline-placed glyphs from the atlas; §R tints red.
    {
        const frame = makeImage(103, 123, [0, 0, 0, 128]);
        const fonts = { english: latinFont };
        const card = cards.composeMissionCard(
            { ...blankMission, title: { language: 'l_english', value: 'AB' } },
            { frame, fonts },
        );
        // 'AB' = 6 + 6 - 1 kerning = 11px wide, centred in the 96px slot:
        // A blits from x=51, B (after -1 kerning) from x=56, both at y=84.
        assert.deepEqual(px(card, 52, 85), [255, 255, 255, 255]);
        assert.deepEqual(px(card, 57, 85), [255, 255, 255, 255]);
        assert.deepEqual(px(card, 55, 85), [0, 0, 0, 128]); // gap between glyphs
        assert.deepEqual(px(card, 8, 85), [0, 0, 0, 128]); // slot padding

        const tinted = cards.composeMissionCard(
            { ...blankMission, title: { language: 'l_english', value: '§RA' } },
            { frame, fonts },
        );
        assert.ok(near(px(tinted, 54, 85), [181, 61, 61, 255], 1)); // §R = #b53d3d
    }

    // CJK wrapping: characters break individually at the 96px slot width.
    {
        const fonts = { chinese: cjkFont };
        const lines = cards.styledTitleLines('测试'.repeat(10), cjkFont, fonts);
        assert.equal(lines.length, 3); // 9 + 9 + 2 tokens at 10px advance
        assert.equal(lines[0].length, 9);
        // CJK content selects the Chinese font even under an l_english tag.
        const card = cards.composeMissionCard(
            { ...blankMission, title: { language: 'l_english', value: '测试测试' } },
            { frame: makeImage(103, 123, [0, 0, 0, 128]), fonts },
        );
        // 4 chars * 10px = 40 wide -> first glyph x = 8 + 28 = 36..39, y = 84.
        assert.deepEqual(px(card, 37, 85), [255, 255, 255, 255]);
        assert.deepEqual(px(card, 47, 85), [255, 255, 255, 255]); // second glyph x = 46..49
    }

    // Latin wrapping + the two-line fold: 15 'AB' words wrap 6/6/3 at the
    // 96px slot; lines beyond two fold away and the cut is marked with dots.
    {
        const fonts = { english: latinFont };
        const wrapped = cards.styledTitleLines(Array(15).fill('AB').join(' '), latinFont, fonts);
        assert.equal(wrapped.length, 3);
        assert.equal(wrapped[0].length, 6); // 'AB' + five space-led words

        const card = cards.composeMissionCard(
            { ...blankMission, title: { language: 'l_english', value: Array(15).fill('AB').join(' ') } },
            { frame: makeImage(103, 123, [0, 0, 0, 128]), fonts },
        );
        // Line 1 keeps six words (86px): first glyph at x=13..16, y=84..87.
        assert.deepEqual(px(card, 14, 85), [255, 255, 255, 255]);
        // Line 2 (y=94) folds to five words + '...' (83px, x=14.5): the dots
        // land at x=86..97 as three 4px blocks.
        assert.deepEqual(px(card, 87, 95), [255, 255, 255, 255]);
        assert.deepEqual(px(card, 91, 95), [255, 255, 255, 255]);
        assert.deepEqual(px(card, 95, 95), [255, 255, 255, 255]);
        // The would-be third line (y=104) stays empty frame.
        assert.deepEqual(px(card, 40, 105), [0, 0, 0, 128]);
    }

    // No font at all: the card degrades to frame + icon.
    {
        const card = cards.composeMissionCard(
            { ...blankMission, title: { language: 'l_english', value: 'AB' } },
            { frame: makeImage(103, 123, [0, 0, 0, 128]) },
        );
        assert.deepEqual(px(card, 52, 85), [0, 0, 0, 128]);
    }

    // Markdown assembly and the LRU behind composed cards.
    assert.equal(
        cards.missionCardMarkdown('data:image/png;base64,AAA'),
        '![mission card](data:image/png;base64,AAA|width=206)',
    );
    cards.clearCardCache();
    let produced = 0;
    assert.equal(cards.cachedCardDataUrl('k', () => { produced += 1; return 'v'; }), 'v');
    assert.equal(cards.cachedCardDataUrl('k', () => { produced += 1; return 'v2'; }), 'v');
    assert.equal(produced, 1);
    for (let i = 0; i < 40; i += 1) {
        cards.cachedCardDataUrl(`k${i}`, () => `x${i}`);
    }
    assert.equal(cards.cachedCardDataUrl('k', () => 'rebuilt'), 'rebuilt'); // evicted at cap 32

    // Wire parsing: valid payloads survive, malformed ones yield undefined
    // (the middleware then falls back to the legacy hover path).
    const parsed = cards.parseHoverCardResponse({
        version: 1,
        card: {
            kind: 'mission',
            mission: {
                id: 'p', icon: 'GFX_p', titleKey: 'k',
                title: { language: 'l_english', value: 'v' },
                required: ['q'],
            },
            asset: { sprite: 's', path: 'C:/x.dds', rootKind: 'project', extensionFallback: false, frames: 2 },
            cardAssets: {
                frame: { path: 'C:/f.dds', rootKind: 'vanilla', extensionFallback: false },
            },
        },
    });
    assert.equal(parsed.card.kind, 'mission');
    assert.equal(parsed.card.mission.title.value, 'v');
    assert.equal(parsed.card.asset.frames, 2);
    assert.equal(parsed.card.cardAssets.frame.path, 'C:/f.dds');
    const sprite = cards.parseHoverCardResponse({
        version: 1,
        card: { kind: 'sprite', asset: { path: 'x.dds', rootKind: 'dependency', extensionFallback: true, frames: 2.5 } },
    });
    assert.equal(sprite.card.asset.rootKind, 'dependency');
    assert.equal(sprite.card.asset.frames, 2); // fractional frames floor
    assert.equal(cards.parseHoverCardResponse(null), undefined);
    assert.equal(cards.parseHoverCardResponse({ version: 2, card: { kind: 'sprite' } }), undefined);
    assert.equal(cards.parseHoverCardResponse({ version: 1, card: { kind: 'bogus' } }), undefined);
    assert.equal(cards.parseHoverCardResponse({ version: 1, card: { kind: 'mission' } }), undefined);
    assert.equal(cards.parseHoverCardResponse({ version: 1, card: { kind: 'texture', asset: { rootKind: 'vanilla' } } }), undefined);
}

// --- hover event-window compositor --------------------------------------------------

{
    const cards = require(join(scriptDir, '..', 'out', 'hover/cards.js'));

    function makeImage(width, height, fill = [0, 0, 0, 0]) {
        const pixels = new Uint8Array(width * height * 4);
        for (let i = 0; i < pixels.length; i += 4) {
            pixels.set(fill, i);
        }
        return { width, height, pixels };
    }

    const px = (image, x, y) => [
        ...image.pixels.subarray((y * image.width + x) * 4, (y * image.width + x) * 4 + 4),
    ];

    // Event chrome at vanilla geometry: top 656x223, middle 656x58, bottoms
    // 40/60/80 tall standing in for S/M/L, option button 547x31, picture
    // 512x132. Distinct greys tell the pieces apart.
    const parts = {
        backgroundTop: makeImage(656, 223, [120, 110, 100, 255]),
        backgroundMiddle: makeImage(656, 58, [140, 130, 120, 255]),
        backgroundBottomS: makeImage(656, 40, [10, 10, 10, 255]),
        backgroundBottomM: makeImage(656, 60, [20, 20, 20, 255]),
        backgroundBottomL: makeImage(656, 80, [30, 30, 30, 255]),
        optionButton: makeImage(547, 31, [235, 225, 205, 255]),
        picture: makeImage(512, 132, [200, 60, 60, 255]),
    };

    // Hand-built font: 'A'/'B' 4x4 white blocks, advance 6, A:B kerning -1,
    // lineHeight 10, base 8 (same shape as the mission-card fixture).
    const atlas = makeImage(10, 4, [0, 0, 0, 0]);
    for (let y = 0; y < 4; y += 1) {
        for (let x = 0; x < 4; x += 1) {
            atlas.pixels.set([255, 255, 255, 255], (y * atlas.width + x) * 4);
            atlas.pixels.set([255, 255, 255, 255], (y * atlas.width + 5 + x) * 4);
        }
    }
    const font = {
        id: 'english', lineHeight: 10, base: 8,
        chars: new Map([
            [65, { x: 0, y: 0, width: 4, height: 4, xOffset: 0, yOffset: 0, xAdvance: 6 }],
            [66, { x: 5, y: 0, width: 4, height: 4, xOffset: 0, yOffset: 0, xAdvance: 6 }],
            [32, { x: 0, y: 0, width: 0, height: 0, xOffset: 0, yOffset: 0, xAdvance: 4 }],
        ]),
        kernings: new Map([['65:66', -1]]),
        atlas,
    };
    const fonts = { english: font };

    const event = {
        id: 'demo.1',
        titleKey: 'demo.1.t',
        title: { language: 'l_english', value: 'AB' },
        desc: { value: 'AB' },
        options: [
            { nameKey: 'demo.1.a', name: { value: 'A' } },
            { nameKey: 'demo.1.b', name: { value: 'B' } },
        ],
    };

    {
        const regions = [];
        const card = cards.composeEventCard({ ...event, descKey: 'demo.1.d' }, { ...parts, fonts },
            (key, _label, top, height) => regions.push([key, top, height]));
        assert.deepEqual(regions, [
            ['demo.1.t', 39, 10], ['demo.1.d', 230, 10], ['demo.1.a', 254, 31], ['demo.1.b', 286, 31],
        ]);
        assert.equal(cards.composeEventCard({ ...event, options: Array(140).fill(event.options[0]) }, { fonts }), undefined);
        assert.equal(card.width, 564);
        // 1 desc line (10px) -> options 254..317 -> bottom S (40) -> 358.
        assert.equal(card.height, 358);
        assert.deepEqual(px(card, 300, 30), [120, 110, 100, 255]); // top chrome
        assert.deepEqual(px(card, 300, 100), [200, 60, 60, 255]); // picture banner at (30,81)
        assert.deepEqual(px(card, 20, 100), [120, 110, 100, 255]); // beside the banner
        assert.deepEqual(px(card, 300, 245), [140, 130, 120, 255]); // tiled middle
        assert.deepEqual(px(card, 300, 285), [140, 130, 120, 255]); // gap between buttons
        assert.deepEqual(px(card, 100, 260), [235, 225, 205, 255]); // option button 0
        assert.deepEqual(px(card, 100, 292), [235, 225, 205, 255]); // option button 1
        assert.deepEqual(px(card, 300, 330), [10, 10, 10, 255]); // bottom S below options
        // Title 'AB' (11px) centred at y=39; white glyphs with a one-pixel
        // black shadow (B glyph spans x=282..285, its shadow x=283..286).
        assert.deepEqual(px(card, 278, 40), [255, 255, 255, 255]);
        assert.deepEqual(px(card, 284, 40), [255, 255, 255, 255]);
        assert.deepEqual(px(card, 286, 40), [0, 0, 0, 255]); // shadow tail
        assert.deepEqual(px(card, 300, 40), [120, 110, 100, 255]);
        // Desc 'AB' left-aligned at (31,230), black on the parchment.
        assert.deepEqual(px(card, 32, 231), [0, 0, 0, 255]);
        // Option text centred on the button strip: white glyph, black shadow
        // (A glyph x=279..282, shadow x=280..283 at y=265..268).
        assert.deepEqual(px(card, 280, 265), [255, 255, 255, 255]);
        assert.deepEqual(px(card, 283, 265), [0, 0, 0, 255]);
    }

    {
        // An arbitrary-length description wraps at word boundaries (Latin
        // tokens split at spaces) and the window grows to fit it: 100 'AB'
        // words wrap to 34/34/32-per-line at the 512px box -> 3 desc lines
        // -> desc bottom 260 -> options 274..338 -> bottom S -> height 378.
        const long = cards.composeEventCard(
            { ...event, desc: { value: Array(100).fill('AB').join(' ') } },
            { ...parts, fonts },
        );
        assert.equal(long.height, 378);
        assert.deepEqual(px(long, 32, 231), [0, 0, 0, 255]); // desc line 1
        assert.deepEqual(px(long, 32, 251), [0, 0, 0, 255]); // desc line 3
        assert.deepEqual(px(long, 300, 270), [140, 130, 120, 255]); // middle tiles on
        assert.deepEqual(px(long, 300, 360), [10, 10, 10, 255]); // bottom S moved down
    }

    {
        // Five options pick the L bottom; text-less option keys still draw
        // their buttons.
        const five = {
            ...event,
            options: [1, 2, 3, 4, 5].map((index) => ({ nameKey: `k${index}` })),
        };
        const card = cards.composeEventCard(five, { ...parts, fonts });
        // options 254..413 -> bottom L (80) -> 494.
        assert.equal(card.height, 494);
        assert.deepEqual(px(card, 300, 470), [30, 30, 30, 255]);
    }

    {
        // A missing preferred bottom falls through to the first available.
        const card = cards.composeEventCard(event, {
            ...parts,
            backgroundBottomS: undefined,
            backgroundBottomM: undefined,
            fonts,
        });
        assert.deepEqual(px(card, 300, 330), [30, 30, 30, 255]); // L stands in
    }

    {
        // Without a font the card degrades to chrome + picture + buttons.
        const card = cards.composeEventCard(event, parts);
        assert.deepEqual(px(card, 278, 40), [120, 110, 100, 255]); // no title glyphs
        assert.deepEqual(px(card, 100, 260), [235, 225, 205, 255]); // buttons remain
    }

    assert.equal(
        cards.eventCardMarkdown('data:image/png;base64,AAA'),
        '![event card](data:image/png;base64,AAA|width=500)',
    );

    // Oversized data URLs spill into the file cache: VS Code truncates hover
    // markdown at 100k chars, which beheads an inline data URL mid-base64.
    {
        const small = 'data:image/png;base64,AAA';
        assert.equal(cards.toHoverImageUrl(small), small);

        const bigPayload = Buffer.alloc(150_000, 7).toString('base64');
        const big = `data:image/png;base64,${bigPayload}`;
        const spilled = cards.toHoverImageUrl(big);
        assert.ok(spilled.startsWith('file:///'), `expected file:/// URL, got ${spilled.slice(0, 40)}…`);
        const spilledPath = fileURLToPath(spilled);
        assert.ok(existsSync(spilledPath));
        assert.deepEqual(readFileSync(spilledPath), Buffer.alloc(150_000, 7));
        // Same payload again: LRU hit, identical URL, no duplicate file.
        assert.equal(cards.toHoverImageUrl(big), spilled);

        const markdown = cards.eventCardMarkdown(big);
        assert.ok(markdown.startsWith('![event card](file:///'), 'builder routes oversized URLs through the file cache');
        assert.ok(markdown.endsWith('|width=500)'));

        // The cache is bounded: pushing IMAGE_FILE_CACHE_LIMIT+1 distinct
        // payloads evicts (and deletes) the oldest file.
        for (let i = 0; i < 65; i++) {
            cards.toHoverImageUrl(`data:image/png;base64,${Buffer.alloc(100_000, i).toString('base64')}`);
        }
        assert.ok(!existsSync(spilledPath), 'evicted cache entry file was deleted');

        // Non-data URLs are returned untouched.
        const plain = 'file:///already/a/file.png';
        assert.equal(cards.toHoverImageUrl(plain), plain);
    }

    // Wire parsing: event payloads, optional picture asset, malformed input.
    const parsed = cards.parseHoverCardResponse({
        version: 1,
        card: {
            kind: 'event',
            event: {
                id: 'e1', picture: 'pic', titleKey: 'k',
                title: { language: 'l_english', value: 'T' },
                descKey: 'd', desc: { value: 'D' },
                options: [{ nameKey: 'a', name: { value: 'A' } }, { nameKey: 'b' }],
            },
            asset: { path: 'C:/pic.dds', rootKind: 'vanilla', extensionFallback: false },
            cardAssets: {
                backgroundTop: { path: 'C:/t.dds', rootKind: 'vanilla', extensionFallback: false },
                optionButton: { path: 'C:/b.dds', rootKind: 'vanilla', extensionFallback: false },
            },
        },
    });
    assert.equal(parsed.card.kind, 'event');
    assert.equal(parsed.card.event.options.length, 2);
    assert.equal(parsed.card.event.options[1].name, undefined);
    assert.equal(parsed.card.cardAssets.backgroundTop.path, 'C:/t.dds');
    const bare = cards.parseHoverCardResponse({
        version: 1,
        card: { kind: 'event', event: { id: 'e1', titleKey: 'k', options: [] }, cardAssets: {} },
    });
    assert.equal(bare.card.kind, 'event');
    assert.equal(bare.card.asset, undefined);
    assert.equal(cards.parseHoverCardResponse({ version: 1, card: { kind: 'event', asset: { path: 'x' } } }), undefined);
    const skipped = cards.parseHoverCardResponse({
        version: 1,
        card: { kind: 'event', event: { id: 'e1', titleKey: 'k', options: [{ nameKey: 'ok' }, 5, {}] } },
    });
    assert.equal(skipped.card.event.options.length, 1);
}
