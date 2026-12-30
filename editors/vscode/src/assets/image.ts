import { deflateSync } from 'zlib';

/** Maximum texture dimension accepted by the decoders (guards hostile files). */
export const MAX_TEXTURE_DIMENSION = 4096;

/** Failure to decode an image asset. The message mirrors the former Rust errors. */
export class AssetDecodeError extends Error {
    public constructor(message: string) {
        super(message);
        this.name = 'AssetDecodeError';
    }
}

/** One decoded image: RGBA8 pixels, row-major, tightly packed. */
export interface DecodedImage {
    width: number;
    height: number;
    pixels: Uint8Array;
}

// --- DDS ------------------------------------------------------------------

const DDPF_ALPHAPIXELS = 0x0000_0001;
const DDPF_FOURCC = 0x0000_0004;
const DDPF_PITCH = 0x0000_0008;

/**
 * Decodes one DDS file to RGBA8 (mip level 0 only). Covers the formats EU4
 * ships: uncompressed 24/32-bit masked bitmaps and DXT1/3/5 compression.
 */
export function decodeDds(bytes: Uint8Array): DecodedImage {
    if (bytes.length < 128 || String.fromCharCode(...bytes.subarray(0, 4)) !== 'DDS ') {
        throw new AssetDecodeError('missing DDS header');
    }
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const height = view.getUint32(12, true);
    const width = view.getUint32(16, true);
    const pitch = view.getUint32(20, true);
    if (width === 0 || height === 0 || width > MAX_TEXTURE_DIMENSION || height > MAX_TEXTURE_DIMENSION) {
        throw new AssetDecodeError('invalid texture dimensions');
    }
    const formatFlags = view.getUint32(80, true);
    if ((formatFlags & DDPF_FOURCC) !== 0) {
        const fourcc = String.fromCharCode(...bytes.subarray(84, 88));
        if (fourcc === 'DX10') {
            if (bytes.length < 148) throw new AssetDecodeError('truncated DX10 header');
            const format = view.getUint32(128, true);
            // R8G8B8A8 and B8G8R8A8, including their sRGB variants. The
            // image starts after the extra 20-byte DDS_HEADER_DXT10.
            if (![28, 29, 87, 91].includes(format)) throw new AssetDecodeError('unsupported DX10 format');
            return decodeUncompressedDds(view, bytes, width, height, pitch, formatFlags, format);
        }
        const blockBytes = fourcc === 'DXT1' ? 8 : fourcc === 'DXT3' || fourcc === 'DXT5' ? 16 : 0;
        if (blockBytes === 0) {
            throw new AssetDecodeError('unsupported fourcc (only DXT1/3/5)');
        }
        const blocksW = Math.ceil(width / 4);
        const blocksH = Math.ceil(height / 4);
        const levelBytes = blocksW * blocksH * blockBytes;
        if (bytes.length - 128 < levelBytes) {
            throw new AssetDecodeError('truncated pixel data');
        }
        const pixels = new Uint8Array(width * height * 4);
        decodeCompressed(fourcc, width, height, bytes.subarray(128, 128 + levelBytes), pixels);
        return { width, height, pixels };
    }
    return decodeUncompressedDds(view, bytes, width, height, pitch, formatFlags);
}

function decodeUncompressedDds(
    view: DataView,
    bytes: Uint8Array,
    width: number,
    height: number,
    pitch: number,
    formatFlags: number,
    dxgi?: number,
): DecodedImage {
    const bitCount = dxgi ? 32 : view.getUint32(88, true);
    const offset = dxgi ? 148 : 128;
    const rMask = view.getUint32(92, true);
    const gMask = view.getUint32(96, true);
    const bMask = view.getUint32(100, true);
    const aMask = view.getUint32(104, true);
    const bytesPerPixel = bitCount === 32 ? 4 : bitCount === 24 ? 3 : 0;
    if (bytesPerPixel === 0) {
        throw new AssetDecodeError('unsupported bit depth (only 24/32-bit)');
    }
    const stride = (formatFlags & DDPF_PITCH) !== 0 ? pitch : width * bytesPerPixel;
    if (stride < width * bytesPerPixel) {
        throw new AssetDecodeError('invalid stride');
    }
    if (bytes.length - offset < stride * height) {
        throw new AssetDecodeError('truncated pixel data');
    }
    // An 8-bit contiguous mask maps directly to a byte offset within the pixel.
    const channel = (mask: number): number => {
        if (mask === 0 || popcount(mask) !== 8) {
            return -1;
        }
        return Math.log2(mask & -mask) / 8;
    };
    const bgra = dxgi === 87 || dxgi === 91;
    const r = dxgi ? (bgra ? 2 : 0) : channel(rMask);
    const g = dxgi ? 1 : channel(gMask);
    const b = dxgi ? (bgra ? 0 : 2) : channel(bMask);
    const a = dxgi ? 3 : channel(aMask) !== -1
        ? channel(aMask)
        : (formatFlags & DDPF_ALPHAPIXELS) !== 0 && bitCount === 32
            ? 3
            : -1;
    if (r === -1 || g === -1 || b === -1) {
        throw new AssetDecodeError('missing or non-8-bit color masks');
    }
    const pixels = new Uint8Array(width * height * 4);
    const data = bytes.subarray(offset);
    for (let y = 0; y < height; y += 1) {
        for (let x = 0; x < width; x += 1) {
            const source = y * stride + x * bytesPerPixel;
            const target = (y * width + x) * 4;
            pixels[target] = data[source + r];
            pixels[target + 1] = data[source + g];
            pixels[target + 2] = data[source + b];
            pixels[target + 3] = a === -1 ? 255 : data[source + a];
        }
    }
    return { width, height, pixels };
}

function popcount(value: number): number {
    let count = 0;
    while (value !== 0) {
        value &= value - 1;
        count += 1;
    }
    return count;
}

function decodeCompressed(
    fourcc: string,
    width: number,
    height: number,
    blocks: Uint8Array,
    pixels: Uint8Array,
): void {
    const blocksW = Math.ceil(width / 4);
    const blocksH = Math.ceil(height / 4);
    const blockBytes = blocks.length / (blocksW * blocksH);
    let blockIndex = 0;
    for (let by = 0; by < blocksH; by += 1) {
        for (let bx = 0; bx < blocksW; bx += 1) {
            const block = blocks.subarray(blockIndex, blockIndex + blockBytes);
            blockIndex += blockBytes;
            const rgba = fourcc === 'DXT1'
                ? decodeDxt1Block(block)
                : fourcc === 'DXT3'
                    ? decodeDxt3Block(block)
                    : decodeDxt5Block(block);
            for (let py = 0; py < 4; py += 1) {
                for (let px = 0; px < 4; px += 1) {
                    const x = bx * 4 + px;
                    const y = by * 4 + py;
                    if (x >= width || y >= height) {
                        continue;
                    }
                    const target = (y * width + x) * 4;
                    const source = (py * 4 + px) * 4;
                    pixels[target] = rgba[source];
                    pixels[target + 1] = rgba[source + 1];
                    pixels[target + 2] = rgba[source + 2];
                    pixels[target + 3] = rgba[source + 3];
                }
            }
        }
    }
}

function rgb565(value: number): [number, number, number] {
    const r = (value >> 11) & 0x1f;
    const g = (value >> 5) & 0x3f;
    const b = value & 0x1f;
    return [(r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2)];
}

function mix(a: number, b: number, aWeight: number, denom: number): number {
    return Math.trunc((a * aWeight + b * (denom - aWeight)) / denom);
}

/** DXT1 color palette: 4 colors, or 3 colors plus transparent black. */
function dxt1Palette(c0Value: number, c1Value: number): number[][] {
    const c0 = rgb565(c0Value);
    const c1 = rgb565(c1Value);
    if (c0Value > c1Value) {
        return [
            [c0[0], c0[1], c0[2], 255],
            [c1[0], c1[1], c1[2], 255],
            [mix(c0[0], c1[0], 2, 3), mix(c0[1], c1[1], 2, 3), mix(c0[2], c1[2], 2, 3), 255],
            [mix(c0[0], c1[0], 1, 3), mix(c0[1], c1[1], 1, 3), mix(c0[2], c1[2], 1, 3), 255],
        ];
    }
    return [
        [c0[0], c0[1], c0[2], 255],
        [c1[0], c1[1], c1[2], 255],
        [mix(c0[0], c1[0], 1, 2), mix(c0[1], c1[1], 1, 2), mix(c0[2], c1[2], 1, 2), 255],
        [0, 0, 0, 0],
    ];
}

function decodeDxt1Block(block: Uint8Array): number[] {
    if (block.length < 8) {
        throw new AssetDecodeError('truncated DXT1 block');
    }
    const palette = dxt1Palette(block[0] | (block[1] << 8), block[2] | (block[3] << 8));
    const indices = (block[4] | (block[5] << 8) | (block[6] << 16) | (block[7] << 24)) >>> 0;
    const out = new Array<number>(64).fill(0);
    for (let i = 0; i < 16; i += 1) {
        const code = (indices >>> (i * 2)) & 3;
        out[i * 4] = palette[code][0];
        out[i * 4 + 1] = palette[code][1];
        out[i * 4 + 2] = palette[code][2];
        out[i * 4 + 3] = palette[code][3];
    }
    return out;
}

function decodeDxt3Block(block: Uint8Array): number[] {
    if (block.length < 16) {
        throw new AssetDecodeError('truncated DXT3 block');
    }
    const out = decodeDxt1Block(block.subarray(8));
    // Explicit 4-bit alpha: two pixels per byte, low nibble first.
    for (let i = 0; i < 16; i += 1) {
        const nibble = i % 2 === 0 ? block[i >> 1] & 0x0f : block[i >> 1] >> 4;
        out[i * 4 + 3] = nibble * 17;
    }
    return out;
}

function decodeDxt5Block(block: Uint8Array): number[] {
    if (block.length < 16) {
        throw new AssetDecodeError('truncated DXT5 block');
    }
    const a0 = block[0];
    const a1 = block[1];
    const alphas = a0 > a1
        ? [
            a0,
            a1,
            mix(a0, a1, 6, 7),
            mix(a0, a1, 5, 7),
            mix(a0, a1, 4, 7),
            mix(a0, a1, 3, 7),
            mix(a0, a1, 2, 7),
            mix(a0, a1, 1, 7),
        ]
        : [a0, a1, mix(a0, a1, 4, 5), mix(a0, a1, 3, 5), mix(a0, a1, 2, 5), mix(a0, a1, 1, 5), 0, 255];
    const out = decodeDxt1Block(block.subarray(8));
    for (let i = 0; i < 16; i += 1) {
        const bit = i * 3;
        const word = block[2 + (bit >> 3)] | (block[3 + (bit >> 3)] << 8);
        out[i * 4 + 3] = alphas[(word >> (bit & 7)) & 0x07];
    }
    return out;
}

// --- TGA ------------------------------------------------------------------

/**
 * Decodes true-color TGA to RGBA8. Font atlases typically use type 2,
 * while building icons also use RLE packets (type 10).
 */
export function decodeTga(bytes: Uint8Array): DecodedImage {
    if (bytes.length < 18) {
        throw new AssetDecodeError('missing TGA header');
    }
    const idLength = bytes[0];
    const cmapType = bytes[1];
    const imageType = bytes[2];
    const width = bytes[12] | (bytes[13] << 8);
    const height = bytes[14] | (bytes[15] << 8);
    const bpp = bytes[16];
    const descriptor = bytes[17];
    if (cmapType !== 0 || (imageType !== 2 && imageType !== 10)) {
        throw new AssetDecodeError('unsupported TGA variant (only true-color)');
    }
    if (width === 0 || height === 0 || width > MAX_TEXTURE_DIMENSION || height > MAX_TEXTURE_DIMENSION) {
        throw new AssetDecodeError('invalid texture dimensions');
    }
    const bytesPerPixel = bpp === 32 ? 4 : bpp === 24 ? 3 : bpp === 16 ? 2 : 0;
    if (bytesPerPixel === 0) {
        throw new AssetDecodeError('unsupported TGA bit depth (only 16/24/32-bit)');
    }
    const data = bytes.subarray(18 + idLength);
    const count = width * height;
    if (imageType === 2 && data.length < count * bytesPerPixel) {
        throw new AssetDecodeError('truncated pixel data');
    }
    const topDown = (descriptor & 0x20) !== 0;
    const rightToLeft = (descriptor & 0x10) !== 0;
    const pixels = new Uint8Array(count * 4);
    let offset = 0;
    let pixel = 0;
    while (pixel < count) {
        const header = imageType === 10 ? data[offset++] : 0;
        const repeat = (header & 0x80) !== 0;
        const length = imageType === 10 ? (header & 0x7f) + 1 : count;
        const end = offset + (repeat ? 1 : length) * bytesPerPixel;
        if (end > data.length || pixel + length > count) {
            throw new AssetDecodeError('invalid TGA packet length');
        }
        for (let i = 0; i < length; i++, pixel++) {
            const x = pixel % width;
            const y = Math.floor(pixel / width);
            const source = offset + (repeat ? 0 : i * bytesPerPixel);
            const target = ((topDown ? y : height - 1 - y) * width + (rightToLeft ? width - 1 - x : x)) * 4;
            if (bpp === 16) {
                // Vanilla building icons use little-endian A1R5G5B5.
                const word = data[source] | (data[source + 1] << 8);
                for (let c = 0; c < 3; c++) {
                    const channel = (word >> (10 - c * 5)) & 31;
                    pixels[target + c] = (channel << 3) | (channel >> 2);
                }
                pixels[target + 3] = !(descriptor & 15) || (word & 0x8000) ? 255 : 0;
                continue;
            }
            pixels[target] = data[source + 2];
            pixels[target + 1] = data[source + 1];
            pixels[target + 2] = data[source];
            pixels[target + 3] = bpp === 32 ? data[source + 3] : 255;
        }
        offset = end;
    }
    return { width, height, pixels };
}

/** Decodes a DDS or TGA file by magic. */
export function decodeAtlasImage(bytes: Uint8Array): DecodedImage {
    if (bytes.length >= 4 && bytes[0] === 0x44 && bytes[1] === 0x44 && bytes[2] === 0x53 && bytes[3] === 0x20) {
        return decodeDds(bytes);
    }
    return decodeTga(bytes);
}

// --- PNG ------------------------------------------------------------------

const CRC_TABLE = (() => {
    const table = new Uint32Array(256);
    for (let n = 0; n < 256; n += 1) {
        let c = n;
        for (let k = 0; k < 8; k += 1) {
            c = (c & 1) !== 0 ? 0xedb8_8320 ^ (c >>> 1) : c >>> 1;
        }
        table[n] = c >>> 0;
    }
    return table;
})();

function crc32(data: Uint8Array): number {
    let crc = 0xffff_ffff;
    for (const byte of data) {
        crc = CRC_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
    }
    return (crc ^ 0xffff_ffff) >>> 0;
}

function pngChunk(kind: string, payload: Uint8Array): Buffer {
    const out = Buffer.alloc(payload.length + 12);
    out.writeUInt32BE(payload.length, 0);
    out.write(kind, 4, 'latin1');
    Buffer.from(payload.buffer, payload.byteOffset, payload.byteLength).copy(out, 8);
    out.writeUInt32BE(crc32(out.subarray(4, 8 + payload.length)), 8 + payload.length);
    return out;
}

/** Encodes an RGBA8 image as a PNG (8-bit truecolor with alpha, filter 0). */
export function encodePng(image: DecodedImage): Buffer {
    const { width, height } = image;
    const raw = Buffer.alloc((width * 4 + 1) * height);
    for (let y = 0; y < height; y += 1) {
        const rowStart = y * (width * 4 + 1);
        raw[rowStart] = 0; // filter type: none
        Buffer.from(
            image.pixels.buffer,
            image.pixels.byteOffset + y * width * 4,
            width * 4,
        ).copy(raw, rowStart + 1);
    }
    const ihdr = Buffer.alloc(13);
    ihdr.writeUInt32BE(width, 0);
    ihdr.writeUInt32BE(height, 4);
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type: RGBA
    // deflateSync emits a full zlib stream (header + adler32), exactly what a
    // PNG IDAT chunk requires.
    const idat = deflateSync(raw, { level: 6 });
    return Buffer.concat([
        Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
        pngChunk('IHDR', ihdr),
        pngChunk('IDAT', idat),
        pngChunk('IEND', new Uint8Array(0)),
    ]);
}

/** Encodes a decoded image as a `data:image/png;base64,...` URL. */
export function pngDataUrl(image: DecodedImage): string {
    return `data:image/png;base64,${encodePng(image).toString('base64')}`;
}

/** Crops a horizontal frame strip to its leftmost frame; anything without a
 * multi-frame declaration returns the image unchanged. */
export function cropFirstFrame(image: DecodedImage, frames?: number): DecodedImage {
    if (frames === undefined || frames <= 1 || frames > image.width) {
        return image;
    }
    const width = Math.floor(image.width / frames);
    const pixels = new Uint8Array(width * image.height * 4);
    for (let y = 0; y < image.height; y += 1) {
        const source = y * image.width * 4;
        pixels.set(image.pixels.subarray(source, source + width * 4), y * width * 4);
    }
    return { width, height: image.height, pixels };
}
