// Contract test for the extension-host game asset pipeline (src/assets.ts),
// the hover texture preview assembly (src/hover/textures.ts), the mission-icon
// picker insertion helpers (src/picker/insert.ts), and the completion
// sprite-preview documentation (src/completion.ts).
//
// The DDS decoder cases are ports of the former Rust suite
// (crates/game/src/eu4/mission/texture/dds.rs); TGA, BMFont, and the sprite
// index carry equivalents of their Rust tests where those existed. The
// GameAssetStore cases use temp fixtures mirroring the on-disk layout.
import { createRequire } from 'node:module';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync, existsSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inflateSync } from 'node:zlib';
import assert from 'node:assert/strict';
import { pickerHost } from './harness.mjs';

const require = createRequire(import.meta.url);
const scriptDir = dirname(fileURLToPath(import.meta.url));
// The TS module compiles to out/assets.js; run after `npm run compile`.
const assets = require(join(scriptDir, '..', 'out', 'assets.js'));

const DDPF_ALPHAPIXELS = 0x1;
const DDPF_FOURCC = 0x4;

function ddsHeader(width, height, formatFlags, fourcc) {
    const bytes = Buffer.alloc(128);
    bytes.write('DDS ', 0, 'latin1');
    bytes.writeUInt32LE(124, 4);
    bytes.writeUInt32LE(0x1007, 8);
    bytes.writeUInt32LE(height, 12);
    bytes.writeUInt32LE(width, 16);
    bytes.writeUInt32LE(width * 4, 20);
    bytes.writeUInt32LE(1, 28);
    bytes.writeUInt32LE(32, 76);
    bytes.writeUInt32LE(formatFlags, 80);
    if (fourcc) {
        bytes.write(fourcc, 84, 'latin1');
    }
    bytes.writeUInt32LE(fourcc ? 0 : 32, 88);
    bytes.writeUInt32LE(0x00ff0000, 92);
    bytes.writeUInt32LE(0x0000ff00, 96);
    bytes.writeUInt32LE(0x000000ff, 100);
    bytes.writeUInt32LE(0xff000000, 104);
    return bytes;
}

function withData(header, data) {
    return Buffer.concat([header, Buffer.from(data)]);
}

// --- DDS: uncompressed -----------------------------------------------------

{
    const header = withData(ddsHeader(1, 1, DDPF_FOURCC, 'DX10'), Buffer.alloc(20));
    header.writeUInt32LE(91, 128);
    const bgra = assets.decodeDds(withData(header, [56, 34, 12, 78]));
    assert.deepEqual([...bgra.pixels], [12, 34, 56, 78]);
    assert.throws(() => assets.decodeDds(header.subarray(0, 147)), /truncated DX10/);
    assert.throws(() => assets.decodeDds(header), /truncated pixel/);
    header.writeUInt32LE(28, 128);
    assert.deepEqual([...assets.decodeDds(withData(header, [56, 34, 12, 78])).pixels], [56, 34, 12, 78]);
}

{
    // 2x1 BGRA32: red + translucent green, like the Rust round-trip case.
    const bytes = withData(ddsHeader(2, 1, 0x40 | DDPF_ALPHAPIXELS, null), [0, 0, 255, 255, 0, 255, 0, 128]);
    const image = assets.decodeDds(bytes);
    assert.equal(image.width, 2);
    assert.equal(image.height, 1);
    assert.deepEqual([...image.pixels.subarray(0, 4)], [255, 0, 0, 255]);
    assert.deepEqual([...image.pixels.subarray(4, 8)], [0, 255, 0, 128]);
}

{
    // 2x1 24-bit with BGRA-style masks and no alpha plane.
    const bytes = ddsHeader(2, 1, 0x40, null);
    bytes.writeUInt32LE(24, 88);
    bytes.writeUInt32LE(0, 104);
    const image = assets.decodeDds(withData(bytes, [10, 20, 30, 40, 50, 60]));
    assert.deepEqual([...image.pixels.subarray(0, 3)], [30, 20, 10]);
    assert.equal(image.pixels[3], 255);
    assert.deepEqual([...image.pixels.subarray(4, 7)], [60, 50, 40]);
}

// --- DDS: DXT1/3/5 -----------------------------------------------------------

{
    // 4x1 DXT1: c0=0xF800 (red) > c1=0x07E0 (green), all indices 0 -> red row.
    const block = Buffer.alloc(8);
    block.writeUInt16LE(0xf800, 0);
    block.writeUInt16LE(0x07e0, 2);
    const image = assets.decodeDds(withData(ddsHeader(4, 1, DDPF_FOURCC, 'DXT1'), block));
    assert.deepEqual([...image.pixels.subarray(0, 4)], [255, 0, 0, 255]);
    assert.deepEqual([...image.pixels.subarray(12, 16)], [255, 0, 0, 255]);
}

{
    // 2x2 DXT3 all-zero blocks decode to 16 output pixels (Rust case).
    const image = assets.decodeDds(withData(ddsHeader(2, 2, DDPF_FOURCC, 'DXT3'), Buffer.alloc(16)));
    assert.equal(image.pixels.length, 16);
}

{
    // 4x1 DXT3: explicit 4-bit alpha (pixel 0 = 0xF, pixel 1 = 0x1).
    const block = Buffer.alloc(16);
    block[0] = 0x1f;
    const image = assets.decodeDds(withData(ddsHeader(4, 1, DDPF_FOURCC, 'DXT3'), block));
    assert.equal(image.pixels[3], 0xf * 17);
    assert.equal(image.pixels[7], 17);
    assert.equal(image.pixels[11], 0);
}

{
    // 4x1 DXT5: a0 > a1 8-level ramp; then a0 <= a1 with pixel 5 index 5 -> 204.
    let block = Buffer.alloc(16);
    block[0] = 255;
    block[1] = 0;
    let image = assets.decodeDds(withData(ddsHeader(4, 1, DDPF_FOURCC, 'DXT5'), block));
    assert.equal(image.pixels[3], 255);

    // Pixel 5 lives in the second 4x1 block, whose alpha header must carry
    // a0=0/a1=255 (a0 <= a1 -> 6 interpolants) and code 5 -> (0*1+255*4)/5=204.
    const secondBlock = Buffer.alloc(16);
    secondBlock[0] = 0;
    secondBlock[1] = 255;
    const bit = 1 * 3;
    const byte = 2 + Math.floor(bit / 8);
    const shift = bit % 8;
    const value = 5 << shift;
    secondBlock[byte] |= value & 0xff;
    secondBlock[byte + 1] |= value >>> 8;
    image = assets.decodeDds(withData(ddsHeader(8, 1, DDPF_FOURCC, 'DXT5'), Buffer.concat([Buffer.alloc(16), secondBlock])));
    assert.equal(image.pixels[5 * 4 + 3], 204);
}

// --- DDS: rejections ---------------------------------------------------------

{
    assert.throws(() => assets.decodeDds(new Uint8Array(0)), /missing DDS header/);
    assert.throws(() => assets.decodeDds(new Uint8Array(128)), /missing DDS header/);
    let bytes = ddsHeader(0, 1, 0x40, null);
    assert.throws(() => assets.decodeDds(bytes), /invalid texture dimensions/);
    bytes = ddsHeader(2, 2, DDPF_FOURCC, 'NOPE');
    assert.throws(() => assets.decodeDds(withData(bytes, Buffer.alloc(8))), /unsupported fourcc/);
    bytes = ddsHeader(2, 2, DDPF_FOURCC, 'DXT1');
    assert.throws(() => assets.decodeDds(bytes), /truncated pixel data/);
    bytes = ddsHeader(2, 1, 0x40, null);
    bytes.writeUInt32LE(16, 88); // unsupported depth
    assert.throws(() => assets.decodeDds(withData(bytes, Buffer.alloc(8))), /unsupported bit depth/);
}

// --- TGA ----------------------------------------------------------------------

function tgaHeader(width, height, bpp, descriptor) {
    const bytes = Buffer.alloc(18);
    bytes[2] = 2; // image type: uncompressed true-color
    bytes.writeUInt16LE(width, 12);
    bytes.writeUInt16LE(height, 14);
    bytes[16] = bpp;
    bytes[17] = descriptor;
    return bytes;
}

{
    // 1x2 32bpp bottom-left origin: rows are stored bottom-up and must flip.
    // TGA pixels are BGR: stored row 0 (bottom) = bytes (0,0,255) = red,
    // stored row 1 (top) = bytes (255,0,0) = blue.
    const image = assets.decodeTga(withData(tgaHeader(1, 2, 32, 0x08), [0, 0, 255, 255, 255, 0, 0, 255]));
    assert.deepEqual([...image.pixels.subarray(0, 4)], [0, 0, 255, 255]); // top row blue
    assert.deepEqual([...image.pixels.subarray(4, 8)], [255, 0, 0, 255]); // bottom row red

    // Same bytes with top-left origin stay in storage order.
    const flipped = assets.decodeTga(withData(tgaHeader(1, 2, 32, 0x28), [0, 0, 255, 255, 255, 0, 0, 255]));
    assert.deepEqual([...flipped.pixels.subarray(0, 4)], [255, 0, 0, 255]);

    // 24bpp gets opaque alpha; truncated data is rejected.
    const opaque = assets.decodeTga(withData(tgaHeader(1, 1, 24, 0), [10, 20, 30]));
    assert.deepEqual([...opaque.pixels], [30, 20, 10, 255]);
    assert.throws(() => assets.decodeTga(tgaHeader(2, 2, 32, 0)), /truncated pixel data/);
    assert.throws(() => assets.decodeTga(Buffer.alloc(4)), /missing TGA header/);

    const icon = assets.decodeTga(withData(tgaHeader(2, 1, 16, 1), [0x00, 0xfc, 0xe0, 0x03]));
    assert.deepEqual([...icon.pixels], [255, 0, 0, 255, 0, 255, 0, 0]);
    // Two red pixels in a run and one raw blue pixel, stored right to left.
    const rle = tgaHeader(3, 1, 24, 0x30);
    rle[2] = 10;
    const right = assets.decodeTga(withData(rle, [0x81, 0, 0, 255, 0, 255, 0, 0]));
    assert.deepEqual([...right.pixels], [0, 0, 255, 255, 255, 0, 0, 255, 255, 0, 0, 255]);
    assert.throws(() => assets.decodeTga(withData(rle, [0x83, 0, 0, 255])), /packet length/);
    assert.throws(() => assets.decodeTga(withData(rle, [0x02, 0, 0, 255])), /packet length/);
}

// --- decodeAtlasImage dispatch -------------------------------------------------

{
    const dds = withData(ddsHeader(2, 1, 0x40 | DDPF_ALPHAPIXELS, null), [0, 0, 255, 255, 0, 255, 0, 255]);
    assert.equal(assets.decodeAtlasImage(dds).width, 2);
    const tga = withData(tgaHeader(1, 1, 32, 0), [0, 0, 255, 255]);
    assert.equal(assets.decodeAtlasImage(tga).height, 1);
}

// --- PNG -----------------------------------------------------------------------

{
    const image = { width: 2, height: 2, pixels: Uint8Array.from([
        255, 0, 0, 255, 0, 255, 0, 255,
        0, 0, 255, 255, 0, 0, 0, 0,
    ]) };
    const png = assets.encodePng(image);
    assert.deepEqual([...png.subarray(0, 8)], [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    assert.equal(png.subarray(12, 16).toString('latin1'), 'IHDR');
    assert.equal(png.subarray(37, 41).toString('latin1'), 'IDAT');
    assert.equal(png.subarray(png.length - 8, png.length - 4).toString('latin1'), 'IEND');
    // IDAT inflates to filter-0 scanlines of the original pixels.
    const idatLength = png.readUInt32BE(33);
    const idat = png.subarray(41, 41 + idatLength);
    const raw = inflateSync(idat);
    assert.equal(raw.length, (2 * 4 + 1) * 2);
    assert.deepEqual([...raw.subarray(1, 9)], [...image.pixels.subarray(0, 8)]);
    assert.ok(assets.pngDataUrl(image).startsWith('data:image/png;base64,'));
}

// --- BMFont --------------------------------------------------------------------

{
    const fnt = [
        'info face="Preview Latin" size=18 bold=1 italic=0 charset="ANSI" stretchH=100 smooth=1 aa=4 padding=0,0,0,0 spacing=2,2',
        'common lineHeight=18 base=13 scaleW=256 scaleH=256 pages=1',
        'char id=65   x=1   y=2    width=12   height=14    xoffset=0   yoffset=1    xadvance=13   page=0',
        'char id=8   x=9   y=9    width=0   height=0    xoffset=0   yoffset=0    xadvance=6   page=0',
        'kerning first=65 second=65 amount=-1',
    ].join('\n');
    const font = assets.parseBmFont(fnt);
    assert.ok(font);
    assert.equal(font.lineHeight, 18);
    assert.equal(font.base, 13);
    const a = font.chars.get(65);
    assert.deepEqual([a.x, a.y, a.width, a.height, a.xOffset, a.yOffset, a.xAdvance], [1, 2, 12, 14, 0, 1, 13]);
    assert.equal(font.kerning(65, 65), -1);
    assert.equal(font.kerning(65, 66), 0);
    assert.deepEqual(font.kerningPairs, [[65, 65, -1]]);
    // A metrics-less file is not a font; malformed char lines are skipped.
    assert.equal(assets.parseBmFont('char id=1 x=2'), undefined);
    const tolerant = assets.parseBmFont('common lineHeight=16 base=12\nchar id=65 x=1 y=2\nchar id=66 x=1 y=2 width=3 height=4 xoffset=0 yoffset=0 xadvance=5');
    assert.ok(tolerant);
    assert.equal(tolerant.chars.size, 1); // only id=66 has full fields
}

// --- sprite index ----------------------------------------------------------------

{
    const nested = [
        'spriteTypes = {',
        '    spriteType = {',
        '        name = "GFX_mission_icons_frame"',
        '        texturefile = "gfx//interface//missions//mission_icons_frame.dds"',
        '    }',
        '}',
    ].join('\n');
    const entries = assets.parseGfxSprites(nested);
    assert.equal(entries.length, 1);
    assert.equal(entries[0].name, 'GFX_mission_icons_frame');
    assert.equal(entries[0].textureFile, 'gfx/interface/missions/mission_icons_frame.dds');

    const flat = 'spriteType = { name = mission_x texturefile = gfx/interface/missions/mission_x.dds }';
    assert.equal(assets.parseGfxSprites(flat)[0].name, 'mission_x');

    // noOfFrames is captured (quoted or bare value, case-insensitive key);
    // absent, zero, or non-positive values stay undefined.
    const framed = 'spriteType = { name = strip texturefile = "s.dds" noOfFrames = "8" }';
    assert.equal(assets.parseGfxSprites(framed)[0].frames, 8);
    const upper = 'spriteType = { name = strip texturefile = "s.dds" NOOFFRAMES = 4 }';
    assert.equal(assets.parseGfxSprites(upper)[0].frames, 4);
    assert.equal(assets.parseGfxSprites('spriteType = { name = s texturefile = "s.dds" }')[0].frames, undefined);
    assert.equal(assets.parseGfxSprites('spriteType = { name = s texturefile = "s.dds" noOfFrames = 0 }')[0].frames, undefined);

    assert.equal(assets.normalizeTexturePath('../evil.dds'), '');
    assert.equal(assets.normalizeTexturePath('gfx/sub/..'), '');
    const more = assets.parseGfxSprites([
        '# spriteType = { name = ignored texturefile = a.dds }',
        'textSpriteType = { name = button_type_4 textureFile = button.tga }',
        'progressBarType = { name = power texturefile1 = a.tga texturefile2 = b.dds size = { x = 80 y = 9 } horizontal = no }',
    ].join('\n'));
    assert.deepEqual(more.map(s => s.name), ['button_type_4', 'power']);
    assert.deepEqual(more[1].size, { width: 80, height: 9 });
    assert.equal(more[1].trackFile, 'b.dds');
    assert.equal(more[1].vertical, true);
    assert.equal(assets.normalizeTexturePath('C:\\evil.dds'), '');
    assert.equal(assets.normalizeTexturePath('C:/evil.dds'), '');
    assert.equal(assets.normalizeTexturePath('/absolute/evil.dds'), 'absolute/evil.dds');
    assert.equal(assets.normalizeTexturePath('gfx\\interface\\missions\\a.dds'), 'gfx/interface/missions/a.dds');
    assert.equal(assets.normalizeTexturePath('gfx//interface//missions//a.dds'), 'gfx/interface/missions/a.dds');

    const index = assets.buildSpriteIndex([
        'spriteTypes = { spriteType = { name = a texturefile = "one.dds" noOfFrames = 3 } }',
        'spriteTypes = { spriteType = { name = a texturefile = "two.dds" } }',
    ]);
    assert.equal(index.get('a')?.textureFile, 'one.dds');
    assert.equal(index.get('a')?.frames, 3);
}

// --- GameAssetStore (temp fixtures) ---------------------------------------------

{
    const root = mkdtempSync(join(tmpdir(), 'pdc-assets-'));
    const chineseRoot = mkdtempSync(join(tmpdir(), 'pdc-assets-zh-'));
    try {
        mkdirSync(join(root, 'interface'), { recursive: true });
        mkdirSync(join(root, 'gfx', 'interface', 'missions'), { recursive: true });
        writeFileSync(
            join(root, 'interface', 'test.gfx'),
            'spriteTypes = { spriteType = { name = "test_icon" texturefile = "gfx//interface//missions//t.dds" } }',
        );
        // A 2x1 BGRA32 DDS with one red pixel (Rust assets.rs fixture).
        const dds = withData(ddsHeader(2, 1, 0x40 | DDPF_ALPHAPIXELS, null), [0, 0, 255, 255, 0, 255, 0, 255]);
        writeFileSync(join(root, 'gfx', 'interface', 'missions', 't.dds'), dds);

        // vic_18 font: 2-glyph metrics + 1x1 32bpp TGA atlas.
        mkdirSync(join(root, 'gfx', 'fonts'), { recursive: true });
        writeFileSync(join(root, 'gfx', 'fonts', 'vic_18.fnt'), [
            'info face="Test" size=18 bold=1 italic=0 charset="" stretchH=100 smooth=1 aa=1 padding=0,0,0,0 spacing=1,1',
            'common lineHeight=18 base=13 scaleW=1 scaleH=1 pages=1',
            'char id=65 x=0 y=0 width=1 height=1 xoffset=0 yoffset=0 xadvance=1 page=0',
            'kerning first=65 second=65 amount=-1',
        ].join('\n'));
        writeFileSync(join(root, 'gfx', 'fonts', 'vic_18.tga'), withData(tgaHeader(1, 1, 32, 0), [255, 255, 255, 255]));

        // Chinese font: zh-hans-16.fnt + zh-hans-16.dds (4x1 DXT5 ramp).
        mkdirSync(join(chineseRoot, 'gfx', 'fonts'), { recursive: true });
        writeFileSync(join(chineseRoot, 'gfx', 'fonts', 'zh-hans-16.fnt'), [
            'common lineHeight=16 base=12 scaleW=4 scaleH=1 pages=1',
            'char id=25991 x=0 y=0 width=1 height=1 xoffset=0 yoffset=0 xadvance=2 page=0',
        ].join('\n'));
        writeFileSync(
            join(chineseRoot, 'gfx', 'fonts', 'zh-hans-16.dds'),
            withData(ddsHeader(4, 1, DDPF_FOURCC, 'DXT5'), Buffer.alloc(16)),
        );

        const store = new assets.GameAssetStore(root, chineseRoot);
        const urls = await store.spriteUrls(['test_icon', 'missing_icon']);
        assert.ok(urls.test_icon?.startsWith('data:image/png;base64,'));
        assert.equal(urls.missing_icon, undefined);
        // Cached second fetch ships nothing new; names in the force set (what
        // a rebuilt preview webview has not received) resend from the cache.
        assert.deepEqual(await store.spriteUrls(['test_icon']), {});
        const forced = await store.spriteUrls(['test_icon'], new Set(['test_icon']));
        assert.ok(forced.test_icon?.startsWith('data:image/png;base64,'));
        // Fonts decode with compact glyph rows and kerning pairs.
        const fonts = await store.loadFonts();
        assert.ok(fonts.english);
        assert.equal(fonts.english.lineHeight, 18);
        assert.deepEqual(fonts.english.chars, [[65, 0, 0, 1, 1, 0, 0, 1]]);
        assert.deepEqual(fonts.english.kernings, [[65, 65, -1]]);
        assert.ok(fonts.chinese);
        assert.equal(fonts.chinese.lineHeight, 16);
        assert.ok(fonts.chinese.chars.some(([id]) => id === 25991));
        // A store without directories degrades silently.
        const empty = new assets.GameAssetStore(undefined, undefined);
        assert.deepEqual(await empty.spriteUrls(['test_icon']), {});
        assert.deepEqual(await empty.loadFonts(), {});
    } finally {
        rmSync(root, { recursive: true, force: true });
        rmSync(chineseRoot, { recursive: true, force: true });
    }
}

// The server decides load order and descriptor masks. Neither array order nor the
// editor folder order should affect the pixels shown in hover, picker or previews.
{
    const { assetLayers } = require('../out/workspaceModel.js');
    const base = mkdtempSync(join(tmpdir(), 'pdc-asset-layers-'));
    const layer = (kind, order, replacePaths = []) => ({ path: join(base, String(order)), order, kind, replacePaths });
    const vanilla = layer('vanilla', 0);
    const a = layer('dependency', 1, ['gfx/flags']);
    const b = layer('dependency', 2, ['interface/removed']);
    const project = layer('project', 3);
    try {
        for (const root of [project, vanilla, a, b]) {
            mkdirSync(join(root.path, 'interface/removed'), { recursive: true });
            mkdirSync(join(root.path, 'gfx/flags'), { recursive: true });
        }
        const sprite = name => 'spriteType = { name = "' + name + '" texturefile = "gfx/' + name + '.dds" }';
        writeFileSync(join(vanilla.path, 'interface/shared.gfx'), sprite('obsolete'));
        writeFileSync(join(vanilla.path, 'gfx/flags/FRA.tga'), 'base');
        writeFileSync(join(a.path, 'interface/removed/lower.gfx'), sprite('hidden'));
        writeFileSync(join(a.path, 'gfx/flags/ESP.tga'), 'dependency');
        writeFileSync(join(a.path, 'gfx/icon.dds'), 'low');
        writeFileSync(join(b.path, 'gfx/icon.dds'), 'high');
        writeFileSync(join(b.path, 'interface/shared.gfx'), sprite('replacement'));
        writeFileSync(join(project.path, 'interface/removed/kept.gfx'), sprite('kept'));
        const layers = assetLayers([b, vanilla, project, a]);
        assert.deepEqual(layers.mods, [project.path, b.path, a.path]);
        const store = new assets.GameAssetStore(layers.game, undefined, layers.mods, layers.masks);
        assert.equal(store.resolveTexture('gfx/icon.dds'), join(b.path, 'gfx/icon.dds'));
        assert.equal(store.resolveTexture('gfx/flags/FRA.tga'), undefined);
        assert.equal(store.resolveTexture('gfx/flags/ESP.tga'), join(a.path, 'gfx/flags/ESP.tga'));
        assert.equal(store.spriteTexture('obsolete'), undefined);
        assert.equal(store.spriteTexture('hidden'), undefined);
        assert.ok(store.spriteTexture('kept'));
        assert.ok(store.spriteTexture('replacement'));
    } finally {
        rmSync(base, { recursive: true, force: true });
    }
}

// --- GameAssetStore with mod roots (hover texture lookup) ------------------------

{
    const gameRoot = mkdtempSync(join(tmpdir(), 'pdc-hover-game-'));
    const modRoot = mkdtempSync(join(tmpdir(), 'pdc-hover-mod-'));
    try {
        mkdirSync(join(gameRoot, 'interface'), { recursive: true });
        mkdirSync(join(gameRoot, 'gfx', 'interface'), { recursive: true });
        writeFileSync(
            join(gameRoot, 'interface', 'vanilla.gfx'),
            'spriteTypes = { spriteType = { name = "shared_icon" texturefile = "gfx/interface/shared.dds" } '
                + 'spriteType = { name = "game_only" texturefile = "gfx/interface/game.dds" } }',
        );
        const red = withData(ddsHeader(2, 1, 0x40 | DDPF_ALPHAPIXELS, null), [0, 0, 255, 255, 0, 255, 0, 255]);
        writeFileSync(join(gameRoot, 'gfx', 'interface', 'shared.dds'), red);
        writeFileSync(join(gameRoot, 'gfx', 'interface', 'game.dds'), red);

        // The mod redefines one sprite (from a nested interface/assets file)
        // and drop-in replaces a vanilla texture at the same relative path.
        mkdirSync(join(modRoot, 'interface', 'assets'), { recursive: true });
        mkdirSync(join(modRoot, 'gfx', 'interface'), { recursive: true });
        writeFileSync(
            join(modRoot, 'interface', 'assets', 'mod.gfx'),
            'spriteTypes = { spriteType = { name = "shared_icon" texturefile = "gfx/interface/mod.dds" } '
                + 'spriteType = { name = "mod_only" texturefile = "gfx/interface/mod.dds" noOfFrames = 2 } }',
        );
        const green = withData(
            ddsHeader(4, 1, 0x40 | DDPF_ALPHAPIXELS, null),
            [0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255],
        );
        writeFileSync(join(modRoot, 'gfx', 'interface', 'mod.dds'), green);
        writeFileSync(join(modRoot, 'gfx', 'interface', 'shared.dds'), green);
        // A sprite whose texturefile spelling drifts from the shipped file.
        writeFileSync(
            join(modRoot, 'interface', 'assets', 'drift.gfx'),
            'spriteTypes = { spriteType = { name = "drift_icon" texturefile = "gfx/interface/as_dds.tga" } }',
        );
        // Extension-drift fixtures: as_tga ships as .tga in the game root,
        // as_dds ships as .dds in the mod root; the exact/drifted pair under
        // exact_game exists in both spellings across the roots.
        writeFileSync(join(gameRoot, 'gfx', 'interface', 'as_tga.tga'), red);
        writeFileSync(join(modRoot, 'gfx', 'interface', 'as_dds.dds'), green);
        writeFileSync(join(gameRoot, 'gfx', 'interface', 'exact_game.dds'), red);
        writeFileSync(join(modRoot, 'gfx', 'interface', 'exact_game.tga'), green);

        const store = new assets.GameAssetStore(gameRoot, undefined, [modRoot]);
        // Mod definitions replace vanilla ones for the same sprite name; the
        // nested interface/assets directory is part of the index.
        assert.equal(store.spriteTexture('shared_icon')?.textureFile, 'gfx/interface/mod.dds');
        assert.equal(store.spriteTexture('Shared_ICON')?.textureFile, 'gfx/interface/mod.dds');
        const pngFile = join(modRoot, 'gfx', 'interface', 'png.dds');
        const png = assets.encodePng(assets.decodeAtlasImage(green));
        writeFileSync(pngFile, png);
        const passed = await store.textureFile(pngFile);
        assert.equal(passed.url, 'data:image/png;base64,' + png.toString('base64'));
        assert.deepEqual([passed.width, passed.height], [4, 1]);
        assert.equal(store.spriteTexture('mod_only')?.frames, 2);
        assert.equal(store.spriteTexture('game_only')?.textureFile, 'gfx/interface/game.dds');
        // Texture resolution prefers the mod root, then the game root.
        assert.equal(store.resolveTexture('gfx/interface/shared.dds'), join(modRoot, 'gfx', 'interface', 'shared.dds'));
        assert.equal(store.resolveTexture('gfx/interface/game.dds'), join(gameRoot, 'gfx', 'interface', 'game.dds'));
        assert.equal(store.resolveTexture('gfx/interface/missing.dds'), undefined);
        assert.equal(store.resolveTexture('../escape.dds'), undefined);
        // Only a unique sibling in the mod is eligible for GUI recovery.
        const sibling = join(modRoot, 'gfx', 'interface', 'mechanics');
        mkdirSync(sibling, { recursive: true });
        writeFileSync(join(sibling, 'unique.dds'), green);
        writeFileSync(join(sibling, 'ambiguous.dds'), red);
        const second = join(modRoot, 'gfx', 'interface', 'alternate');
        mkdirSync(second, { recursive: true });
        writeFileSync(join(second, 'ambiguous.dds'), green);
        assert.equal(store.alternateGuiTexture('gfx/interface/old/unique.dds'), join(sibling, 'unique.dds'));
        assert.equal(store.alternateGuiTexture('gfx/interface/old/ambiguous.dds'), undefined);
        assert.equal(store.alternateGuiTexture('gfx/interface/../unique.dds'), undefined);
        // Extension drift mirrors the server catalog: a `.dds` reference
        // whose file ships as `.tga` (and vice versa) resolves, and an exact
        // game-root hit beats a drifted mod-root hit.
        assert.equal(store.resolveTexture('gfx/interface/as_tga.dds'), join(gameRoot, 'gfx', 'interface', 'as_tga.tga'));
        assert.equal(store.resolveTexture('gfx/interface/as_dds.tga'), join(modRoot, 'gfx', 'interface', 'as_dds.dds'));
        assert.equal(store.resolveTexture('gfx/interface/exact_game.dds'), join(gameRoot, 'gfx', 'interface', 'exact_game.dds'));
        // Drift applies to .tga/.dds spellings only.
        writeFileSync(join(gameRoot, 'gfx', 'interface', 'bitmap.png'), red);
        assert.equal(store.resolveTexture('gfx/interface/bitmap.tga'), undefined);
        // Resolution is case-insensitive like the game's own file lookup: a
        // reference whose casing differs from the shipped file resolves, both
        // for the exact spelling and through extension drift.
        writeFileSync(join(gameRoot, 'gfx', 'interface', 'Mixed_Case.DDS'), red);
        const fold = (value) => value.replaceAll('\\', '/').toLowerCase();
        assert.equal(
            fold(store.resolveTexture('GFX/Interface/mixed_case.dds')),
            `${fold(gameRoot)}/gfx/interface/mixed_case.dds`,
        );
        assert.equal(
            fold(store.resolveTexture('GFX/Interface/mixed_case.tga')),
            `${fold(gameRoot)}/gfx/interface/mixed_case.dds`,
        );
        // By-path decode returns dimensions alongside the data URL; missing
        // files degrade to undefined.
        const image = await store.textureFile(join(modRoot, 'gfx', 'interface', 'mod.dds'));
        assert.ok(image?.url.startsWith('data:image/png;base64,'));
        assert.equal(image?.width, 4);
        assert.equal(image?.height, 1);
        assert.equal(await store.textureFile(join(modRoot, 'gfx', 'interface', 'absent.dds')), undefined);
        // The mission-preview path resolves mod textures through the same
        // roots, including the extension-drifted sprite.
        const urls = await store.spriteUrls(['mod_only', 'drift_icon']);
        assert.ok(urls.mod_only?.startsWith('data:image/png;base64,'));
        assert.ok(urls.drift_icon?.startsWith('data:image/png;base64,'));
    } finally {
        rmSync(gameRoot, { recursive: true, force: true });
        rmSync(modRoot, { recursive: true, force: true });
    }
}

await import('./hover.mjs');

// --- GameAssetStore raster surface (hover card inputs) -----------------------------

{
    const gameRoot = mkdtempSync(join(tmpdir(), 'pdc-raster-game-'));
    try {
        mkdirSync(join(gameRoot, 'gfx', 'fonts'), { recursive: true });
        writeFileSync(join(gameRoot, 'gfx', 'fonts', 'vic_18.fnt'), [
            'info face="Test" size=18 bold=1 italic=0 charset="" stretchH=100 smooth=1 aa=1 padding=0,0,0,0 spacing=1,1',
            'common lineHeight=18 base=13 scaleW=1 scaleH=1 pages=1',
            'char id=65 x=0 y=0 width=1 height=1 xoffset=0 yoffset=0 xadvance=1 page=0',
            'kerning first=65 second=65 amount=-1',
        ].join('\n'));
        writeFileSync(join(gameRoot, 'gfx', 'fonts', 'vic_18.tga'), withData(tgaHeader(1, 1, 32, 0), [255, 255, 255, 255]));
        const texture = withData(ddsHeader(2, 1, 0x40 | DDPF_ALPHAPIXELS, null), [0, 0, 255, 255, 0, 255, 0, 255]);
        writeFileSync(join(gameRoot, 'gfx', 'x.dds'), texture);

        const store = new assets.GameAssetStore(gameRoot, undefined);
        // textureRaster decodes raw RGBA (no PNG round-trip), cached by mtime.
        const raster = await store.textureRaster(join(gameRoot, 'gfx', 'x.dds'));
        assert.equal(raster.width, 2);
        assert.deepEqual([...raster.pixels.subarray(0, 4)], [255, 0, 0, 255]);
        assert.equal(await store.textureRaster(join(gameRoot, 'gfx', 'absent.dds')), undefined);
        // mtimeOf feeds the composed-card cache key.
        const mtime = store.mtimeOf(join(gameRoot, 'gfx', 'x.dds'));
        assert.ok(Number.isFinite(mtime));
        assert.equal(store.mtimeOf(join(gameRoot, 'gfx', 'absent.dds')), undefined);
        // loadFontRasters: same fixture as loadFonts, but as pixel atlases.
        const fonts = await store.loadFontRasters();
        assert.ok(fonts.english);
        assert.equal(fonts.english.lineHeight, 18);
        assert.equal(fonts.english.chars.get(65).xAdvance, 1);
        assert.equal(fonts.english.kernings.get('65:65'), -1);
        assert.equal(fonts.english.atlas.width, 1);
        assert.deepEqual([...fonts.english.atlas.pixels], [255, 255, 255, 255]);
        assert.equal(await store.loadFontRasters(), fonts); // mtime cache returns the same pair
        assert.deepEqual(await new assets.GameAssetStore(undefined, undefined).loadFontRasters(), {});
    } finally {
        rmSync(gameRoot, { recursive: true, force: true });
    }
}

// --- mission icon filter + first-frame crop ----------------------------------------

{
    // Both arms of the union: name prefix alone, texture directory alone
    // (base-game icons live outside missionicons_*.gfx), both, neither.
    assert.equal(assets.isMissionIconSprite({ name: 'mission_conquer_sindh', textureFile: 'gfx/interface/x.dds' }), true);
    assert.equal(assets.isMissionIconSprite({ name: 'gain_mana', textureFile: 'gfx/interface/missions/base.dds' }), true);
    assert.equal(assets.isMissionIconSprite({ name: 'Mission_Gain_Mana', textureFile: 'GFX/Interface/Missions/base.dds' }), true);
    assert.equal(assets.isMissionIconSprite({ name: 'GFX_mission_settings_button', textureFile: 'gfx/interface/mission_settings_button.dds' }), false);
    assert.equal(assets.isMissionIconSprite({ name: 'gain_mana', textureFile: 'gfx/interface/other.dds' }), false);

    const strip = { width: 4, height: 1, pixels: Uint8Array.from([1, 1, 1, 255, 2, 2, 2, 255, 3, 3, 3, 255, 4, 4, 4, 255]) };
    const first = assets.cropFirstFrame(strip, 2);
    assert.equal(first.width, 2);
    assert.deepEqual([...first.pixels], [1, 1, 1, 255, 2, 2, 2, 255]);
    // Degenerate declarations keep the image unchanged.
    assert.equal(assets.cropFirstFrame(strip, 1), strip);
    assert.equal(assets.cropFirstFrame(strip), strip);
    assert.equal(assets.cropFirstFrame(strip, 99), strip);
}

// --- GameAssetStore catalog + icon previews (picker grid) ---------------------------

{
    const gameRoot = mkdtempSync(join(tmpdir(), 'pdc-icon-game-'));
    const modRoot = mkdtempSync(join(tmpdir(), 'pdc-icon-mod-'));
    try {
        mkdirSync(join(gameRoot, 'interface'), { recursive: true });
        mkdirSync(join(gameRoot, 'gfx', 'interface', 'missions'), { recursive: true });
        mkdirSync(join(gameRoot, 'gfx', 'interface'), { recursive: true });
        writeFileSync(
            join(gameRoot, 'interface', 'missionicons_test.gfx'),
            'spriteTypes = {'
                + ' spriteType = { name = "mission_base" texturefile = "gfx//interface//missions//base.dds" }'
                + ' spriteType = { name = "gain_mana" texturefile = "gfx/interface/missions/mana.dds" }'
                + ' spriteType = { name = "ui_button" texturefile = "gfx/interface/button.dds" }'
                + ' }',
        );
        const red = withData(ddsHeader(2, 1, 0x40 | DDPF_ALPHAPIXELS, null), [0, 0, 255, 255, 0, 255, 0, 255]);
        writeFileSync(join(gameRoot, 'gfx', 'interface', 'missions', 'base.dds'), red);
        writeFileSync(join(gameRoot, 'gfx', 'interface', 'missions', 'mana.dds'), red);
        writeFileSync(join(gameRoot, 'gfx', 'interface', 'button.dds'), red);

        // The mod overrides one vanilla icon (declared with a frame strip) and
        // adds a mission icon of its own with a custom texture directory.
        mkdirSync(join(modRoot, 'interface'), { recursive: true });
        mkdirSync(join(modRoot, 'gfx', 'interface', 'missions'), { recursive: true });
        writeFileSync(
            join(modRoot, 'interface', 'mod.gfx'),
            'spriteTypes = {'
                + ' spriteType = { name = "mission_base" texturefile = "gfx/interface/missions/base.dds" noOfFrames = 2 }'
                + ' spriteType = { name = "mission_custom" texturefile = "gfx/interface/custom_icon.dds" }'
                + ' }',
        );
        const green = withData(
            ddsHeader(4, 1, 0x40 | DDPF_ALPHAPIXELS, null),
            [0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255],
        );
        writeFileSync(join(modRoot, 'gfx', 'interface', 'missions', 'base.dds'), green);

        const store = new assets.GameAssetStore(gameRoot, undefined, [modRoot]);
        const catalog = store.spriteCatalog();
        // Origins: mod definitions replace vanilla ones by name; untouched
        // vanilla sprites keep the vanilla badge.
        assert.equal(catalog.get('mission_base')?.origin, 'mod');
        assert.equal(catalog.get('mission_base')?.frames, 2);
        assert.equal(catalog.get('gain_mana')?.origin, 'vanilla');
        assert.equal(catalog.get('ui_button')?.origin, 'vanilla');
        assert.equal(catalog.get('mission_custom')?.origin, 'mod');
        // The mission filter selects the union: name prefix or missions
        // texture directory, vanilla or mod alike.
        const missions = [...catalog.values()].filter(assets.isMissionIconSprite).map((entry) => entry.name).sort();
        assert.deepEqual(missions, ['gain_mana', 'mission_base', 'mission_custom']);

        // Icon previews are first frames: the mod override is a 4x1 strip with
        // noOfFrames = 2, so its preview is the left 2x1 half.
        const previews = await store.spriteIconUrls(['mission_base', 'ui_button', 'absent']);
        assert.ok(previews.mission_base?.url.startsWith('data:image/png;base64,'));
        assert.equal(previews.mission_base?.width, 2);
        assert.equal(previews.mission_base?.height, 1);
        assert.equal(previews.ui_button?.width, 2);
        assert.equal(previews.absent, undefined);
        // Same caching contract as spriteUrls: warm fetches ship nothing new
        // unless forced (a rebuilt picker webview).
        assert.deepEqual(await store.spriteIconUrls(['mission_base']), {});
        const forced = await store.spriteIconUrls(['mission_base'], new Set(['mission_base']));
        assert.ok(forced.mission_base?.url.startsWith('data:image/png;base64,'));
        assert.deepEqual(await new assets.GameAssetStore(undefined, undefined).spriteIconUrls(['mission_base']), {});

        // Exercise the picker's actual image-request handler with the real
        // asset store. Searching/clearing the query, switching tabs, and
        // reopening the panel all create fresh <img>s for cached sprites.
        const messages = [];
        const picker = pickerHost(store, (message) => messages.push(message));
        const newPanel = () => ({ webview: { postMessage: (message) => messages.push(message) } });
        picker.panel = newPanel();

        for (let repeat = 0; repeat < 2; repeat += 1) {
            messages.length = 0;
            await picker.postImages(['mission_base']);
            assert.equal(messages.length, 1, 'rebuilt tiles must receive cached images');
            assert.equal(messages[0].type, 'images');
            assert.equal(messages[0].textures.mission_base, previews.mission_base.url);
        }

        // A batch can mix warm sprites, newly decoded sprites, and missing
        // textures; every decodable requested sprite must be returned.
        messages.length = 0;
        await picker.postImages(['mission_base', 'gain_mana', 'mission_custom', 'absent']);
        assert.equal(messages.length, 1);
        assert.deepEqual(Object.keys(messages[0].textures).sort(), ['gain_mana', 'mission_base']);
        assert.equal(messages[0].textures.mission_base, previews.mission_base.url);
        assert.ok(messages[0].textures.gain_mana.startsWith('data:image/png;base64,'));

        picker.panel = newPanel();
        messages.length = 0;
        await picker.postImages(['mission_base', 'ui_button']);
        assert.equal(messages.length, 1, 'a reopened panel must receive images from the shared cache');
        assert.equal(messages[0].textures.mission_base, previews.mission_base.url);
        assert.equal(messages[0].textures.ui_button, previews.ui_button.url);

        // Returning cached data must retain the existing request size bound.
        messages.length = 0;
        await picker.postImages([...Array(64).fill('mission_base'), 'ui_button']);
        assert.equal(messages.length, 1);
        assert.deepEqual(Object.keys(messages[0].textures), ['mission_base']);
        assert.equal(messages[0].names.length, 64);
        picker.panel = undefined;
    } finally {
        rmSync(gameRoot, { recursive: true, force: true });
        rmSync(modRoot, { recursive: true, force: true });
    }
}

// --- icon value location (picker insertion) -----------------------------------------

{
    const insert = require(join(scriptDir, '..', 'out', 'picker/insert.js'));
    // Bare value, cursor inside: the span covers exactly the token.
    assert.deepEqual(insert.iconValueSpanAt('\ticon = mission_x', 15, 3), { line: 3, start: 8, end: 17 });
    assert.deepEqual(insert.iconValueSpanAt('icon=mission_x', 8, 0), { line: 0, start: 5, end: 14 });
    // Quoted value: the span excludes the quotes, matching texturefileValueAt.
    assert.deepEqual(insert.iconValueSpanAt('icon = "mission_x"', 12, 1), { line: 1, start: 8, end: 17 });
    // Trailing comments are not part of a bare value.
    assert.deepEqual(insert.iconValueSpanAt('icon = mission_x # conquest', 12, 2), { line: 2, start: 7, end: 16 });
    for (const suffix of ['#conquest', '}', ']', '=', '<', '>', '!', '?', '"']) {
        assert.deepEqual(insert.iconValueSpanAt(`icon = mission_x${suffix}`, 12, 2), { line: 2, start: 7, end: 16 });
    }
    assert.equal(insert.iconValueSpanAt('icon = # comment', 9, 0), undefined);
    assert.equal(insert.iconValueSpanAt('icon = }', 7, 0), undefined);
    // Cursor one past the end still binds (the caret sits after the token).
    assert.deepEqual(insert.iconValueSpanAt('\ticon = mission_x', 17, 0), { line: 0, start: 8, end: 17 });
    // Cursor before the value, on another key, or on an empty assignment: no span.
    assert.equal(insert.iconValueSpanAt('icon = mission_x', 6, 0), undefined);
    assert.equal(insert.iconValueSpanAt('picture = mission_x', 12, 0), undefined);
    assert.equal(insert.iconValueSpanAt('icon =', 6, 0), undefined);
    assert.equal(insert.iconValueSpanAt('icons = mission_x', 12, 0), undefined);
    // Unclosed quote: no span (the value is not a well-formed token).
    assert.equal(insert.iconValueSpanAt('icon = "mission_x', 12, 0), undefined);
}

// --- completion documentation sprite previews ---------------------------------------

{
    const middleware = require(join(scriptDir, '..', 'out', 'completion.js'));
    const preview = { url: 'data:image/png;base64,AAA', width: 64, height: 64 };
    const wide = { url: 'data:image/png;base64,AAA', width: 512, height: 512 };
    // Server documentation is a plain string: the image is appended as markdown.
    assert.deepEqual(middleware.mergeSpritePreviewDocumentation('symbol type `sprite`', 'mission_x', preview), {
        kind: 'markdown',
        value: 'symbol type `sprite`\n\n![mission_x](data:image/png;base64,AAA)',
    });
    // Existing markdown documentation is preserved and extended.
    assert.equal(
        middleware.mergeSpritePreviewDocumentation({ kind: 'markdown', value: 'doc' }, 'mission_x', preview).value,
        'doc\n\n![mission_x](data:image/png;base64,AAA)',
    );
    // Plaintext is fenced so the switch to markdown cannot reformat it.
    assert.equal(
        middleware.mergeSpritePreviewDocumentation({ kind: 'plaintext', value: 'a *b* c' }, 'mission_x', preview).value,
        '```\na *b* c\n```\n\n![mission_x](data:image/png;base64,AAA)',
    );
    // Missing documentation yields the image alone; wide sprites scale down.
    assert.equal(
        middleware.mergeSpritePreviewDocumentation(undefined, 'mission_x', preview).value,
        '![mission_x](data:image/png;base64,AAA)',
    );
    assert.equal(
        middleware.mergeSpritePreviewDocumentation(undefined, 'mission_x', wide).value,
        '![mission_x](data:image/png;base64,AAA|width=128)',
    );

    // attachSpritePreviewDocumentation mutates only items whose label is a
    // sprite with a decodable texture; everything else is left untouched.
    const source = {
        spriteTexture: (name) => (name === 'mission_x' ? { name, textureFile: 'gfx/interface/missions/x.dds' } : undefined),
        spriteIconUrls: async (names) => (names.includes('mission_x') ? { mission_x: preview } : {}),
    };
    const hit = { label: 'mission_x', documentation: 'doc' };
    await middleware.attachSpritePreviewDocumentation(hit, source);
    assert.equal(hit.documentation.kind, 'markdown');
    const miss = { label: 'not_a_sprite', documentation: 'doc' };
    await middleware.attachSpritePreviewDocumentation(miss, source);
    assert.equal(miss.documentation, 'doc');
    const objectLabel = { label: { label: 'mission_x', description: 'x' } };
    await middleware.attachSpritePreviewDocumentation(objectLabel, source);
    assert.equal(objectLabel.documentation, undefined);
    const undecodable = { label: 'mission_x', documentation: 'doc' };
    const broken = {
        spriteTexture: () => ({ name: 'mission_x', textureFile: 'gfx/interface/x.dds' }),
        spriteIconUrls: async () => ({}),
    };
    await middleware.attachSpritePreviewDocumentation(undecodable, broken);
    assert.equal(undecodable.documentation, 'doc');
}

// --- bitmapfont index, named event font resolution, and subset packing --------------

{
    const coreGfx = [
        'bitmapfonts = {',
        '    ## bitmapfont = {',
        '    ##     name = "vic_29s"',
        '    ##     path = "gfx/fonts/commented_out"',
        '    ## }',
        '    bitmapfont = {',
        '        name = "vic_29s"',
        '        path = "gfx//fonts//vic_29s.fnt"',
        '        color = 0xffffffff',
        '        textcolors = {',
        '            G = { 44 171 50 }',
        '            name = "ignored_inside_nested_block"',
        '        }',
        '    }',
        '    bitmapfont = {',
        '        name = "vic_18_black"',
        '        path = "gfx/fonts/vic_18"',
        '        color = 0xff000000',
        '    }',
        '    bitmapfont = {',
        '        name = "vic_18"',
        '        path = "gfx/fonts/vic_18"',
        '        color = 0xffffffff',
        '    }',
        '}',
    ].join('\n');
    const parsed = assets.parseGfxBitmapFonts(coreGfx);
    assert.deepEqual(parsed, [
        { name: 'vic_29s', path: 'gfx/fonts/vic_29s' },
        { name: 'vic_18_black', path: 'gfx/fonts/vic_18' },
        { name: 'vic_18', path: 'gfx/fonts/vic_18' },
    ]);
    const fontIndex = assets.buildBitmapFontIndex([
        'bitmapfonts = { bitmapfont = { name = "Vic_29s" path = "gfx/fonts/first" } }',
        'bitmapfonts = { bitmapfont = { name = "vic_29s" path = "gfx/fonts/second" } }',
    ]);
    assert.equal(fontIndex.get('vic_29s')?.path, 'gfx/fonts/first');

    const gameRoot = mkdtempSync(join(tmpdir(), 'pdc-evfont-game-'));
    const chineseRoot = mkdtempSync(join(tmpdir(), 'pdc-evfont-zh-'));
    const customChineseRoot = mkdtempSync(join(tmpdir(), 'pdc-evfont-zh-custom-'));
    const modRoot = mkdtempSync(join(tmpdir(), 'pdc-evfont-mod-'));
    try {
        mkdirSync(join(gameRoot, 'interface'), { recursive: true });
        mkdirSync(join(gameRoot, 'gfx', 'fonts'), { recursive: true });
        writeFileSync(join(gameRoot, 'interface', 'core.gfx'), coreGfx);

        // Vanilla vic_29s: 2x1 DDS with one white glyph pixel + one black shadow pixel (shaded=true).
        writeFileSync(join(gameRoot, 'gfx', 'fonts', 'vic_29s.fnt'), [
            'common lineHeight=29 base=21 scaleW=2 scaleH=1 pages=1',
            'char id=32 x=0 y=0 width=0 height=0 xoffset=0 yoffset=0 xadvance=6 page=0',
            'char id=65 x=0 y=0 width=2 height=1 xoffset=-2 yoffset=-1 xadvance=14 page=0',
            'char id=66 x=0 y=0 width=1 height=1 xoffset=0 yoffset=0 xadvance=12 page=0',
            'kerning first=65 second=66 amount=-2',
            'kerning first=65 second=67 amount=-3',
        ].join('\n'));
        writeFileSync(
            join(gameRoot, 'gfx', 'fonts', 'vic_29s.dds'),
            withData(ddsHeader(2, 1, 0x40 | DDPF_ALPHAPIXELS, null), [255, 255, 255, 255, 0, 0, 0, 128]),
        );

        // Vanilla vic_18: 1x1 white TGA (shaded=false), shared by vic_18 and vic_18_black.
        writeFileSync(join(gameRoot, 'gfx', 'fonts', 'vic_18.fnt'), [
            'common lineHeight=18 base=13 scaleW=1 scaleH=1 pages=1',
            'char id=65 x=0 y=0 width=1 height=1 xoffset=0 yoffset=0 xadvance=9 page=0',
        ].join('\n'));
        writeFileSync(
            join(gameRoot, 'gfx', 'fonts', 'vic_18.tga'),
            withData(tgaHeader(1, 1, 32, 0), [255, 255, 255, 255]),
        );

        // Chinese font mod: core.gfx maps vic_29s -> zh-hans-24, vic_18 / vic_18_black -> zh-hans-16.
        mkdirSync(join(chineseRoot, 'interface'), { recursive: true });
        mkdirSync(join(chineseRoot, 'gfx', 'fonts'), { recursive: true });
        writeFileSync(join(chineseRoot, 'interface', 'core.gfx'), [
            'bitmapfonts = {',
            '    bitmapfont = { name = "vic_29s" path = "gfx/fonts/zh-hans-24" }',
            '    bitmapfont = { name = "vic_18_black" path = "gfx/fonts/zh-hans-16" }',
            '    bitmapfont = { name = "vic_18" path = "gfx/fonts/zh-hans-16" }',
            '}',
        ].join('\n'));
        writeFileSync(join(chineseRoot, 'gfx', 'fonts', 'zh-hans-24.fnt'), [
            'common lineHeight=24 base=19 scaleW=1 scaleH=1 pages=1',
            'char id=25991 x=0 y=0 width=1 height=1 xoffset=0 yoffset=1 xadvance=20 page=0',
        ].join('\n'));
        writeFileSync(
            join(chineseRoot, 'gfx', 'fonts', 'zh-hans-24.dds'),
            withData(ddsHeader(1, 1, 0x40 | DDPF_ALPHAPIXELS, null), [255, 255, 255, 255]),
        );
        writeFileSync(join(chineseRoot, 'gfx', 'fonts', 'zh-hans-16.fnt'), [
            'common lineHeight=16 base=12 scaleW=1 scaleH=1 pages=1',
            'char id=25991 x=0 y=0 width=1 height=1 xoffset=-1 yoffset=0 xadvance=14 page=0',
        ].join('\n'));
        writeFileSync(
            join(chineseRoot, 'gfx', 'fonts', 'zh-hans-16.dds'),
            withData(ddsHeader(1, 1, 0x40 | DDPF_ALPHAPIXELS, null), [255, 255, 255, 255]),
        );

        const store = new assets.GameAssetStore(gameRoot, chineseRoot);
        const [titleEn, titleZh, descEn, optEn, descZh, optZh] = await Promise.all([
            store.loadNamedFontRaster(assets.EVENT_TITLE_FONT, 'english'),
            store.loadNamedFontRaster(assets.EVENT_TITLE_FONT, 'chinese'),
            store.loadNamedFontRaster(assets.EVENT_DESC_FONT, 'english'),
            store.loadNamedFontRaster(assets.EVENT_OPTION_FONT, 'english'),
            store.loadNamedFontRaster(assets.EVENT_DESC_FONT, 'chinese'),
            store.loadNamedFontRaster(assets.EVENT_OPTION_FONT, 'chinese'),
        ]);
        assert.equal(titleEn?.lineHeight, 29);
        assert.equal(titleZh?.lineHeight, 24);
        assert.equal(descEn?.lineHeight, 18);
        assert.equal(descEn, optEn, 'vic_18_black and vic_18 share one cached raster');
        assert.equal(descZh?.lineHeight, 16);
        assert.equal(descZh, optZh, 'Chinese vic_18_black and vic_18 share one cached raster');

        // Subset atlas packing preserves kerning for used pairs and detects shaded glyphs.
        const shadedSubset = assets.buildSubsetFontPayload(titleEn, [32, 65, 66, 9999]);
        assert.ok(shadedSubset);
        assert.equal(shadedSubset.shaded, true, 'baked black shadow pixel marks subset as shaded');
        assert.equal(shadedSubset.chars.length, 3);
        assert.deepEqual(shadedSubset.kernings, [[65, 66, -2]], 'unused kerning pairs are dropped');
        assert.ok(shadedSubset.atlasUrl.startsWith('data:image/png;base64,'));

        const plainSubset = assets.buildSubsetFontPayload(descEn, [65]);
        assert.ok(plainSubset);
        assert.equal(plainSubset.shaded, false, 'white-only glyphs stay unshaded');
        assert.equal(assets.buildSubsetFontPayload(descEn, [9999]), undefined);

        // Explicitly configured custom Chinese font mod (without zh-hans-16.fnt) is accepted via core.gfx.
        mkdirSync(join(customChineseRoot, 'interface'), { recursive: true });
        mkdirSync(join(customChineseRoot, 'gfx', 'fonts'), { recursive: true });
        writeFileSync(
            join(customChineseRoot, 'interface', 'core.gfx'),
            'bitmapfonts = { bitmapfont = { name = "vic_18" path = "gfx/fonts/custom_cn_16" } }',
        );
        writeFileSync(join(customChineseRoot, 'gfx', 'fonts', 'custom_cn_16.fnt'), [
            'common lineHeight=16 base=12 scaleW=1 scaleH=1 pages=1',
            'char id=25991 x=0 y=0 width=1 height=1 xoffset=0 yoffset=0 xadvance=14 page=0',
        ].join('\n'));
        writeFileSync(
            join(customChineseRoot, 'gfx', 'fonts', 'custom_cn_16.tga'),
            withData(tgaHeader(1, 1, 32, 0), [255, 255, 255, 255]),
        );
        assert.equal(assets.findChineseFontMod(gameRoot, customChineseRoot), customChineseRoot);

        // Mod core.gfx override replaces vanilla vic_29s when the file exists, and falls back when missing.
        mkdirSync(join(modRoot, 'interface'), { recursive: true });
        mkdirSync(join(modRoot, 'gfx', 'fonts'), { recursive: true });
        writeFileSync(
            join(modRoot, 'interface', 'core.gfx'),
            'bitmapfonts = { bitmapfont = { name = "vic_29s" path = "gfx/fonts/mod_title" } bitmapfont = { name = "vic_18" path = "gfx/fonts/missing_font" } }',
        );
        writeFileSync(join(modRoot, 'gfx', 'fonts', 'mod_title.fnt'), [
            'common lineHeight=30 base=22 scaleW=1 scaleH=1 pages=1',
            'char id=65 x=0 y=0 width=1 height=1 xoffset=0 yoffset=0 xadvance=15 page=0',
        ].join('\n'));
        writeFileSync(
            join(modRoot, 'gfx', 'fonts', 'mod_title.tga'),
            withData(tgaHeader(1, 1, 32, 0), [255, 255, 255, 255]),
        );
        const modStore = new assets.GameAssetStore(gameRoot, undefined, [modRoot]);
        assert.equal((await modStore.loadNamedFontRaster(assets.EVENT_TITLE_FONT, 'english'))?.lineHeight, 30);
        assert.equal((await modStore.loadNamedFontRaster(assets.EVENT_OPTION_FONT, 'english'))?.lineHeight, 18);
    } finally {
        rmSync(gameRoot, { recursive: true, force: true });
        rmSync(chineseRoot, { recursive: true, force: true });
        rmSync(customChineseRoot, { recursive: true, force: true });
        rmSync(modRoot, { recursive: true, force: true });
    }
}

console.log('assets contract OK');
