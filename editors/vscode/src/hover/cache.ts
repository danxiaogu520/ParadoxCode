import { join } from 'path';
import { tmpdir } from 'os';
import { readdirSync, statSync, rmSync, mkdirSync, writeFileSync } from 'fs';
import { createHash } from 'crypto';
import { pathToFileURL } from 'url';

// --- hover image URLs ------------------------------------------------------------
// VS Code's markdown renderer hard-truncates hover strings at 100k characters
// (src/vs/base/browser/markdownRenderer.ts: "values that are too long will
// freeze the UI"). An inline `data:` URL for a composed card is 400k-700k
// characters, so the truncation beheads it mid-base64, the closing paren is
// gone, the image markdown no longer parses, and the hover shows the markdown
// source as plain text. Oversized images are therefore written to a temp-file
// cache and referenced via `file:///` URIs (an allowed hover image protocol);
// small images stay inline as data URLs.

const MAX_INLINE_IMAGE_CHARS = 90_000;
const IMAGE_FILE_CACHE_LIMIT = 64;
const IMAGE_FILE_MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000;

const imageFileCache = new Map<string, string>();
let imageCachePruned = false;

function imageCacheDirectory(): string {
    return join(tmpdir(), 'paradoxcode-hover-images');
}

/** Drops stale cache files left by previous sessions (best effort, once). */
function pruneImageCache(directory: string): void {
    if (imageCachePruned) {
        return;
    }
    imageCachePruned = true;
    try {
        const deadline = Date.now() - IMAGE_FILE_MAX_AGE_MS;
        for (const entry of readdirSync(directory)) {
            const file = join(directory, entry);
            try {
                if (statSync(file).mtimeMs < deadline) {
                    rmSync(file, { force: true });
                }
            } catch {
                // racing deletion or unreadable entry: ignore
            }
        }
    } catch {
        // no directory yet or unreadable: nothing to prune
    }
}

/**
 * Keeps small images inline and spills oversized ones into the temp-file
 * cache as `file:///` URIs so the 100k markdown truncation cannot behead
 * them. Any filesystem failure degrades to the inline URL (truncation shows
 * markdown source, but the hover itself still works).
 */
export function toHoverImageUrl(dataUrl: string): string {
    if (dataUrl.length <= MAX_INLINE_IMAGE_CHARS) {
        return dataUrl;
    }
    const comma = dataUrl.indexOf(',');
    if (!dataUrl.startsWith('data:') || comma < 0) {
        return dataUrl;
    }
    const key = createHash('sha256').update(dataUrl).digest('hex');
    const hit = imageFileCache.get(key);
    if (hit !== undefined) {
        imageFileCache.delete(key);
        imageFileCache.set(key, hit);
        return pathToFileURL(hit).toString();
    }
    const directory = imageCacheDirectory();
    const file = join(directory, `${key}.png`);
    try {
        mkdirSync(directory, { recursive: true });
        writeFileSync(file, Buffer.from(dataUrl.slice(comma + 1), 'base64'));
        pruneImageCache(directory);
    } catch {
        return dataUrl;
    }
    imageFileCache.set(key, file);
    if (imageFileCache.size > IMAGE_FILE_CACHE_LIMIT) {
        const oldest = imageFileCache.keys().next().value;
        if (oldest !== undefined) {
            const evicted = imageFileCache.get(oldest);
            imageFileCache.delete(oldest);
            if (evicted !== undefined) {
                try {
                    rmSync(evicted, { force: true });
                } catch {
                    // best effort: the OS eventually cleans its temp dir
                }
            }
        }
    }
    return pathToFileURL(file).toString();
}

// --- composed-card cache --------------------------------------------------------

const CARD_CACHE_LIMIT = 32;
const cardCache = new Map<string, string>();

/**
 * LRU for composed-card data URLs (compositing and PNG encoding are the
 * expensive step of a hover). `key` must fold in whatever can change the
 * output: mission id, title value, and the mtimes of every input asset.
 */
export function cachedCardDataUrl(key: string, produce: () => string): string {
    const hit = cardCache.get(key);
    if (hit !== undefined) {
        cardCache.delete(key);
        cardCache.set(key, hit);
        return hit;
    }
    const value = produce();
    cardCache.set(key, value);
    if (cardCache.size > CARD_CACHE_LIMIT) {
        const oldest = cardCache.keys().next().value;
        if (oldest !== undefined) {
            cardCache.delete(oldest);
        }
    }
    return value;
}

/** Test/inspection hook: drops every cached card. */
export function clearCardCache(): void {
    cardCache.clear();
}
