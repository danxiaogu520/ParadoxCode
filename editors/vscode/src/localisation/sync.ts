import * as vscode from 'vscode';
import { LSPErrorCodes, ResponseError, type LanguageClient, type LanguageClientOptions } from 'vscode-languageclient/node';

// Match pdc's MAX_DOCUMENT_BYTES and MAX_LSP_MESSAGE_BYTES. The binary codec
// is independent of these analysis limits.
const documentLimit = 16 * 1024 * 1024;
const frameLimit = 32 * 1024 * 1024;

interface SizeCheck { version: number; fits: boolean; margin: number }
type SizeCache = WeakMap<vscode.TextDocument, SizeCheck>;

function cachedSize(doc: vscode.TextDocument, cache: SizeCache, event?: vscode.TextDocumentChangeEvent): boolean | undefined {
    const previous = cache.get(doc);
    if (previous && event && previous.version + 1 === doc.version) {
        // Six bytes bound one JSON-escaped UTF-16 unit and also bound its raw UTF-8.
        // Allow for surrogate pairs on both sides of each edit and version digits.
        const delta = event.contentChanges.reduce((n, c) => n + 6 * (c.rangeLength + c.text.length) + 24, 16);
        if (delta < previous.margin) {
            cache.set(doc, { ...previous, version: doc.version, margin: previous.margin - delta });
            return previous.fits;
        }
    }
    return undefined;
}

function checkSize(doc: vscode.TextDocument, cache: SizeCache, bytes: number, limit: number): boolean {
    const fits = bytes <= limit;
    cache.set(doc, { version: doc.version, fits, margin: Math.abs(limit - bytes) });
    return fits;
}

function documentBound(doc: vscode.TextDocument, units: number, cache: SizeCache,
    event?: vscode.TextDocumentChangeEvent): boolean | undefined {
    if (units > documentLimit || units * 3 <= documentLimit) return units <= documentLimit;
    return cachedSize(doc, cache, event);
}

// Extra bytes relative to raw UTF-8, excluding the surrounding JSON quotes.
function escapeBytes(text: string): number {
    let extra = 0;
    for (let i = 0; i < text.length; i++) {
        const c = text.charCodeAt(i);
        if (c === 34 || c === 92) extra++;
        else if (c < 32) extra += c === 8 || c === 9 || c === 10 || c === 12 || c === 13 ? 1 : 5;
        else if (c >= 0xd800 && c <= 0xdfff) {
            if (text.codePointAt(i)! > 0xffff) i++;
            else extra += 3; // JSON writes \uXXXX, UTF-8 writes U+FFFD.
        }
    }
    return extra;
}

// Serialize just the protocol metadata and small fragments. A large string
// contributes its UTF-8 bytes plus escapes, with no second JSON-sized buffer.
function frameBytes(method: string, params: unknown, knownTextBytes?: number): number {
    const strings: string[] = [];
    const envelope = JSON.stringify({ jsonrpc: '2.0', method, params }, (key, value) => {
        if (key !== 'text' || typeof value !== 'string' || value.length < 4096) return value;
        strings.push(value);
        return '';
    });
    const raw = knownTextBytes !== undefined && strings.length === 1 ? knownTextBytes
        : strings.reduce((n, text) => n + Buffer.byteLength(text), 0);
    const base = Buffer.byteLength(envelope) + raw;
    // Ordinary punctuation and line endings cost at most one extra byte per
    // unit. Only use the bound when it proves a fit, including its margin.
    const upper = strings.reduce((n, text) => n + text.length, base);
    if (upper <= frameLimit && strings.every(text => !/[\x00-\x07\x0b\x0e-\x1f\ud800-\udfff]/.test(text))) return upper;
    return strings.reduce((n, text) => n + escapeBytes(text), base);
}

function fitsOpen(doc: vscode.TextDocument, client: LanguageClient, sizes: SizeCache, frames: SizeCache,
    event?: vscode.TextDocumentChangeEvent): boolean {
    const units = doc.offsetAt(new vscode.Position(doc.lineCount, 0));
    const fits = documentBound(doc, units, sizes, event);
    if (fits === false) return false;
    const frame = 6 * (doc.uri.toString().length + units) + 672 <= frameLimit
        || cachedSize(doc, frames, event);
    if (frame === false) return false;
    if (fits && frame) return true;
    const params = client.code2ProtocolConverter.asOpenTextDocumentParams(doc);
    const bytes = Buffer.byteLength(params.textDocument.text);
    if (!checkSize(doc, sizes, bytes, documentLimit)) return false;
    return frame || checkSize(doc, frames, frameBytes('textDocument/didOpen', params, bytes), frameLimit);
}

function fitsChange(event: vscode.TextDocumentChangeEvent, client: LanguageClient, sizes: SizeCache): boolean {
    const { document: doc, contentChanges: changes } = event;
    const length = doc.offsetAt(new vscode.Position(doc.lineCount, 0));
    const fits = documentBound(doc, length, sizes, event) ?? checkSize(doc, sizes, Buffer.byteLength(doc.getText()), documentLimit);
    if (!fits) return false;
    // Small edits need neither a document copy nor a second JSON serialization.
    const units = changes.reduce((n, change) => n + change.text.length, 0);
    if (6 * (doc.uri.toString().length + units) + 160 * changes.length + 512 <= frameLimit) return true;
    const params = client.code2ProtocolConverter.asChangeTextDocumentParams(event, doc.uri, doc.version);
    return frameBytes('textDocument/didChange', params) <= frameLimit;
}

/** An unsupported overlay must not take down the server or leave a stale open
 * document. A later edit that fits starts a fresh overlay at its current version. */
export function localisationSync(getClient: () => LanguageClient, log: vscode.OutputChannel):
    Pick<NonNullable<LanguageClientOptions['middleware']>, 'didOpen' | 'didChange' | 'sendNotification' | 'sendRequest'> {
    const suspended = new Set<string>();
    const closingForSize = new WeakSet<object>();
    const sizes = new WeakMap<vscode.TextDocument, SizeCheck>();
    const openSizes = new WeakMap<vscode.TextDocument, SizeCheck>();
    function suspend(key: string): void {
        suspended.add(key);
        log.appendLine(`Localisation buffer exceeds language-server sync limits; editing and transcoding are available: ${key}`);
    }
    return {
        async sendNotification(type, next, params) {
            const method = typeof type === 'string' ? type : type.method;
            if (suspended.size && method === 'textDocument/didClose' && params && typeof params === 'object'
                && !closingForSize.has(params)) {
                const uri = (params as { textDocument?: { uri?: string } }).textDocument?.uri;
                // Filter at the transport so the language client still releases its document on close.
                if (uri && suspended.delete(uri)) return;
            }
            return next(type, params);
        },
        async sendRequest(type, params, token, next) {
            const method = typeof type === 'string' ? type : type.method;
            if (suspended.size && method.startsWith('textDocument/')) {
                const uri = (params as { textDocument?: { uri?: string } } | undefined)?.textDocument?.uri;
                if (uri && suspended.has(uri)) throw new ResponseError(LSPErrorCodes.RequestCancelled, 'Document exceeds the analysis sync limits.');
            }
            return next(type, params, token);
        },
        async didOpen(doc, next) {
            if (doc.languageId !== 'localisation') return next(doc);
            const key = doc.uri.toString();
            if (!fitsOpen(doc, getClient(), sizes, openSizes)) {
                suspend(key);
                return;
            }
            suspended.delete(key);
            return next(doc);
        },
        async didChange(event, next) {
            const doc = event.document;
            if (doc.languageId !== 'localisation') return next(event);
            const key = doc.uri.toString();
            const client = getClient();
            if (suspended.has(key)) {
                if (fitsOpen(doc, client, sizes, openSizes, event)) {
                    suspended.delete(key);
                    await client.sendNotification('textDocument/didOpen', client.code2ProtocolConverter.asOpenTextDocumentParams(doc));
                }
            } else if (fitsChange(event, client, sizes)) {
                await next(event);
            } else {
                suspend(key);
                const close = client.code2ProtocolConverter.asCloseTextDocumentParams(doc);
                closingForSize.add(close);
                await client.sendNotification('textDocument/didClose', close);
            }
        },
    };
}
