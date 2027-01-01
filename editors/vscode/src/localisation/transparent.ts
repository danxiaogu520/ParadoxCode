import * as fs from 'node:fs/promises';
import * as vscode from 'vscode';
import { convertBytes, convertChunks } from './codec';
import { pathRelative, globToRegExp } from '../paths';
import { replaceFile } from './replace';

export const PDCLOC_SCHEME = 'pdcloc';

/** The `pdcloc://` twin of a real `file://` URI. */
export function decodedUriOf(real: vscode.Uri): vscode.Uri {
    return real.with({ scheme: PDCLOC_SCHEME });
}

/** The real `file://` URI behind a `pdcloc://` view, if any. */
export function realUriOf(uri: vscode.Uri): vscode.Uri | undefined {
    if (uri.scheme !== PDCLOC_SCHEME) {
        return undefined;
    }
    return uri.with({ scheme: 'file' });
}

/** Whole-file management applies only to EU4 localisation YML. */
function isLocalisationFile(path: string): boolean {
    return /(?:^|\/)localisation\/.*\.yml$/i.test(path.replace(/\\/g, '/'));
}

const utf8Bom = Buffer.from([0xef, 0xbb, 0xbf]);

async function encodeLocalisation(input: Uint8Array): Promise<Buffer> {
    const encoded = await convertBytes('localisation', 'encode', input);
    return withBom(encoded);
}

function withBom(encoded: Buffer): Buffer {
    return encoded.subarray(0, 3).equals(utf8Bom) ? encoded : Buffer.concat([utf8Bom, encoded]);
}

// A recovered view contains only readable scalars and any literal exceptions.
// JS indices and TextDocument.positionAt both count UTF-16 code units.
// Include lone surrogates when scanning. They have no diagnostic of their
// own, but joining two halves on a later edit can form a new exception.
const viewCandidate = /[\x10-\x13\u0100-\u0fff\ud800-\udfff]/;

// Scan complete UTF-8 scalars in bounded windows. Only the current
// window is decoded into a JS string. A valid scalar can have up to
// three continuation bytes following the end of a window.
function hasViewExceptions(content: Uint8Array): boolean {
    const bytes = Buffer.from(content.buffer, content.byteOffset, content.byteLength);
    if (bytes.length <= 4 * 1024 * 1024) return viewCandidate.test(bytes.toString('utf8'));
    const windowSize = 128 * 1024;
    for (let start = 0; start < bytes.length;) {
        let end = Math.min(start + windowSize, bytes.length);
        const limit = Math.min(end + 3, bytes.length);
        while (end < limit && (bytes[end] & 0xc0) === 0x80) end++;
        if (viewCandidate.test(bytes.toString('utf8', start, end))) return true;
        start = end;
    }
    return false;
}

interface ViewPoint { start: number; point: number }
interface ViewScan { version: number; points: ViewPoint[] }

function* viewPoints(text: string, offset = 0): Iterable<ViewPoint> {
    const candidates = new RegExp(viewCandidate.source, 'g');
    for (let match; (match = candidates.exec(text));) {
        const point = text.codePointAt(match.index)!;
        if (point > 0xffff) candidates.lastIndex++; // consume the trailing surrogate
        yield { start: offset + match.index, point };
    }
}

function* changedPoints(points: ViewPoint[], change: vscode.TextDocumentContentChangeEvent): Iterable<ViewPoint> {
    const { rangeOffset, rangeLength, text } = change;
    const end = rangeOffset + rangeLength;
    for (const entry of points) if (entry.start < rangeOffset) yield entry;
    yield* viewPoints(text, rangeOffset);
    for (const { start, point } of points) {
        if (start >= end) yield { start: start + text.length - rangeLength, point };
    }
}

function diagnoseView(document: vscode.TextDocument, diagnostics: vscode.DiagnosticCollection,
    scans: WeakMap<vscode.TextDocument, ViewScan>, changes?: readonly vscode.TextDocumentContentChangeEvent[]): void {
    if (document.uri.scheme !== PDCLOC_SCHEME) return;
    const config = vscode.workspace.getConfiguration('paradoxcode');
    const real = realUriOf(document.uri)!;
    const root = vscode.workspace.getWorkspaceFolder(real)?.uri.fsPath;
    const relative = root ? pathRelative(root, real.fsPath) : real.fsPath;
    if (config.get('diagnostics.scope') === 'off'
        || config.get<string[]>('diagnostics.excludeFiles', []).some(pattern => globToRegExp(pattern).test(relative))) {
        scans.delete(document);
        diagnostics.delete(document.uri);
        return;
    }
    const previous = scans.get(document);
    if (previous && changes?.length === 0 && previous.version === document.version) return;
    let candidates: Iterable<ViewPoint> | undefined;
    if (previous && changes?.length && previous.version + 1 === document.version) {
        if (!previous.points.length && changes.every(c => !viewCandidate.test(c.text))) {
            previous.version = document.version;
            return;
        }
        if (changes.length === 1) {
            const change = changes[0];
            const splitsPair = previous.points.some(({ start, point }) => point > 0xffff
                && (start + 1 === change.rangeOffset || start + 1 === change.rangeOffset + change.rangeLength));
            if (!splitsPair) candidates = changedPoints(previous.points, change);
        }
    }
    const issues: vscode.Diagnostic[] = [];
    // This decoded buffer also has client-only issues. There is just one
    // category for them and an exact rule takes precedence over encoding.*.
    const rules = vscode.workspace.getConfiguration('paradoxcode').get<Record<string, string>>('diagnostics.rules', {});
    const levels: Record<string, vscode.DiagnosticSeverity> = {
        error: vscode.DiagnosticSeverity.Error, warning: vscode.DiagnosticSeverity.Warning,
        info: vscode.DiagnosticSeverity.Information, hint: vscode.DiagnosticSeverity.Hint,
    };
    // Keep offsets only for sparse, well-formed buffers. Recompute positions
    // from the current document because even a same-length edit can add lines.
    let points: ViewPoint[] | undefined = [];
    for (const { start, point } of candidates ?? viewPoints(document.getText())) {
        if (point >= 0xd800 && point <= 0xdfff) {
            points = undefined;
            continue;
        }
        if (points && points.length < 2048) points.push({ start, point });
        else points = undefined;
        const broken = point < 0x100;
        const code = broken ? 'encoding.mixed' : 'encoding.unencodable';
        const level = rules[code] ?? rules['encoding.*'];
        if (level === 'off') continue;
        const range = new vscode.Range(document.positionAt(start), document.positionAt(start + (point > 0xffff ? 2 : 1)));
        const message = broken
            ? vscode.l10n.t('Damaged escape marker. Check the original bytes before replacing it.')
            : vscode.l10n.t('U+{0} cannot be encoded for EU4. Only existing occurrences can be preserved.',
                point.toString(16).toUpperCase().padStart(4, '0'));
        const diagnostic = new vscode.Diagnostic(range, message,
            levels[level] ?? (broken ? vscode.DiagnosticSeverity.Error : vscode.DiagnosticSeverity.Warning));
        diagnostic.source = 'paradoxcode';
        diagnostic.code = code;
        issues.push(diagnostic);
    }
    if (points) scans.set(document, { version: document.version, points });
    else scans.delete(document);
    diagnostics.set(document.uri, issues);
}

/**
 * Whether `uri` is currently rendered inside a diff editor (git changes,
 * "Compare with…", `vscode.diff`). The decoded twin must never yank a tab out
 * from under a diff: `takeoverShow` cannot replace a diff tab (it only tracks
 * plain text tabs), so redirecting there pops duplicate tabs and re-fires on
 * every focus change. Diff viewers get the raw `file://` form; the
 * auto-redirect resumes once the diff closes.
 */
function isShownInDiff(uri: vscode.Uri): boolean {
    const target = uri.toString();
    for (const group of vscode.window.tabGroups.all) {
        for (const tab of group.tabs) {
            if (
                tab.input instanceof vscode.TabInputTextDiff
                && (tab.input.original.toString() === target || tab.input.modified.toString() === target)
            ) {
                return true;
            }
        }
    }
    return false;
}

class PdclocFileSystemProvider implements vscode.FileSystemProvider {
    private readonly emitter = new vscode.EventEmitter<vscode.FileChangeEvent[]>();
    private readonly watchers = new Set<vscode.FileSystemWatcher>();

    readonly onDidChangeFile = this.emitter.event;

    dispose(): void {
        this.emitter.dispose();
        for (const watcher of this.watchers) {
            watcher.dispose();
        }
        this.watchers.clear();
    }

    watch(uri: vscode.Uri): vscode.Disposable {
        const real = realUriOf(uri);
        if (!real || !isLocalisationFile(real.fsPath)) {
            return new vscode.Disposable(() => undefined);
        }
        // External disk changes must re-enter through readFile so the decoded
        // view picks up fresh transcodes without a manual reload.
        const watcher = vscode.workspace.createFileSystemWatcher(real.fsPath);
        this.watchers.add(watcher);
        watcher.onDidChange(() =>
            this.emitter.fire([{ uri, type: vscode.FileChangeType.Changed }]),
        );
        watcher.onDidDelete(() =>
            this.emitter.fire([{ uri, type: vscode.FileChangeType.Deleted }]),
        );
        return new vscode.Disposable(() => {
            watcher.dispose();
            this.watchers.delete(watcher);
        });
    }

    async stat(uri: vscode.Uri): Promise<vscode.FileStat> {
        const real = this.requireReal(uri);
        this.requireLocalisation(real);
        const stats = await fs.stat(real.fsPath);
        return {
            type: stats.isDirectory() ? vscode.FileType.Directory : vscode.FileType.File,
            ctime: stats.ctimeMs,
            mtime: stats.mtimeMs,
            size: stats.size,
        };
    }

    async readFile(uri: vscode.Uri): Promise<Uint8Array> {
        const real = this.requireReal(uri);
        this.requireLocalisation(real);
        const original = await fs.readFile(real.fsPath);
        // The transparent view preserves damaged markers for diagnostics.
        // Valid escapes decode identically and invalid UTF-8 is still refused.
        return convertBytes('localisation', 'recover', original);
    }

    async writeFile(uri: vscode.Uri, content: Uint8Array): Promise<void> {
        const real = this.requireReal(uri);
        this.requireLocalisation(real);
        const before = await fs.stat(real.fsPath);
        let bytes: Buffer[];
        if (hasViewExceptions(content)) {
            const original = await fs.readFile(real.fsPath);
            const size = Buffer.alloc(4);
            size.writeUInt32BE(original.length);
            bytes = await convertChunks('localisation', 'save', [size, original, content]);
        } else {
            bytes = await convertChunks('localisation', 'encode', content);
        }
        // stdout can split even the signature between chunks.
        if (!Buffer.concat(bytes, utf8Bom.length).equals(utf8Bom)) bytes.unshift(utf8Bom);
        await replaceFile(real.fsPath, bytes, async () => {
            const current = await fs.stat(real.fsPath);
            if (current.mtimeMs !== before.mtimeMs || current.ctimeMs !== before.ctimeMs || current.size !== before.size) {
                throw vscode.FileSystemError.NoPermissions(vscode.l10n.t('The file changed during conversion. Retry the save.'));
            }
        });
    }

    async readDirectory(): Promise<[string, vscode.FileType][]> {
        throw vscode.FileSystemError.NoPermissions(vscode.l10n.t('pdcloc:// exposes individual files only'));
    }

    async createDirectory(): Promise<void> {
        throw vscode.FileSystemError.NoPermissions(vscode.l10n.t('pdcloc:// exposes individual files only'));
    }

    async delete(uri: vscode.Uri): Promise<void> {
        throw vscode.FileSystemError.NoPermissions(
            vscode.l10n.t(
                'delete is not supported for pdcloc:// views ({0})',
                realUriOf(uri)?.fsPath ?? uri.toString(),
            ),
        );
    }

    async rename(): Promise<void> {
        throw vscode.FileSystemError.NoPermissions(vscode.l10n.t('rename is not supported for pdcloc:// views'));
    }

    async copy(): Promise<void> {
        throw vscode.FileSystemError.NoPermissions(vscode.l10n.t('copy is not supported for pdcloc:// views'));
    }

    private requireReal(uri: vscode.Uri): vscode.Uri {
        const real = realUriOf(uri);
        if (!real) {
            throw vscode.FileSystemError.FileNotFound(
                vscode.l10n.t('{0}:// requires a real backing path', PDCLOC_SCHEME),
            );
        }
        return real;
    }

    private requireLocalisation(uri: vscode.Uri): void {
        if (!isLocalisationFile(uri.fsPath)) {
            throw vscode.FileSystemError.NoPermissions(vscode.l10n.t('Select a YML file under localisation.'));
        }
    }
}

/** Command argument resolution: palette → active editor, menus → resource. */
function commandResource(uri: vscode.Uri | undefined): vscode.Uri | undefined {
    if (uri instanceof vscode.Uri) {
        return uri;
    }
    const active = vscode.window.activeTextEditor?.document.uri;
    if (!active) {
        return undefined;
    }
    return realUriOf(active) ?? active;
}

/**
 * Raw URIs intentionally kept on their `file://` view — pinned by
 * revealOriginal or an active peek. The automatic redirect skips them until
 * their tab closes (pruned from the tab-change listener below).
 */
const manualRawViews = new Set<string>();

/** Navigation follows the chosen YML mode and preserves existing dirty buffers. */
export function navigationUri(uri: vscode.Uri): vscode.Uri {
    if (uri.scheme === 'file' && isLocalisationFile(uri.fsPath) && automaticMode()
        && !manualRawViews.has(uri.toString()) && !hasDirtyDocument(uri)) {
        return decodedUriOf(uri);
    }
    return uri;
}

export async function openTextDocumentForNavigation(
    uri: vscode.Uri, options?: vscode.TextDocumentShowOptions,
): Promise<vscode.TextDocument> {
    const target = navigationUri(uri);
    if (options && target.scheme === 'file') {
        // openTextDocument pins each preview in the extension host long after
        // its tab is reused. Let the editor own the lifetime of ordinary files.
        const find = () => vscode.workspace.textDocuments.find(doc => doc.uri.toString() === target.toString());
        const existing = find();
        if (existing) return existing;
        await vscode.commands.executeCommand('vscode.open', target, options);
        const opened = find();
        if (opened) return opened;
    }
    return vscode.workspace.openTextDocument(target);
}

interface TextTabSlot {
    tab: vscode.Tab;
    group: vscode.TabGroup;
}

/** Plain text tabs showing `uri` — diff, custom, and notebook inputs are excluded on purpose. */
function textTabsFor(uri: vscode.Uri): TextTabSlot[] {
    const slots: TextTabSlot[] = [];
    for (const group of vscode.window.tabGroups.all) {
        for (const tab of group.tabs) {
            if (tab.input instanceof vscode.TabInputText && tab.input.uri.toString() === uri.toString()) {
                slots.push({ tab, group });
            }
        }
    }
    return slots;
}

async function closeTextTabs(uri: vscode.Uri): Promise<void> {
    const tabs = textTabsFor(uri).map((slot) => slot.tab);
    if (tabs.length > 0) {
        await vscode.window.tabGroups.close(tabs);
    }
}

/**
 * Shows `target` in `source`'s tab slot — same group, same preview state —
 * then closes whatever plain text tabs still show `source`. A preview slot is
 * reused in place; a pinned tab is replaced beside itself, so the swap never
 * leaves a second tab behind. When `source` has no tab yet the target simply
 * opens in the active group as a persistent tab.
 */
async function takeoverShow(source: vscode.Uri, target: vscode.Uri): Promise<vscode.TextEditor> {
    const slot = textTabsFor(source)[0];
    const editor = await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(target), {
        viewColumn: slot?.group.viewColumn,
        preview: slot?.tab.isPreview ?? false,
    });
    await closeTextTabs(source);
    return editor;
}

function currentLine(editor: vscode.TextEditor | undefined): number | undefined {
    return editor?.selection.active.line;
}

/**
 * Restores the cursor to `line` (column 0) after a flip: escape triples never
 * contain newline bytes, so line numbers map one-to-one between the raw and
 * decoded forms — only the column has to reset.
 */
function restoreLine(editor: vscode.TextEditor | undefined, line: number | undefined): void {
    if (!editor || line === undefined) {
        return;
    }
    const clamped = Math.min(Math.max(line, 0), editor.document.lineCount - 1);
    const position = new vscode.Position(clamped, 0);
    editor.selection = new vscode.Selection(position, position);
    editor.revealRange(editor.document.lineAt(clamped).range, vscode.TextEditorRevealType.InCenterIfOutsideViewport);
}

/**
 * Restores a full selection after a raw→decoded flip, keeping search-result
 * jumps and other programmatic opens on the row and column they targeted —
 * VS Code's built-in search indexes `file://` bytes only, so a jump always
 * lands on the raw file first and the flip must carry the cursor over. Lines
 * map one-to-one between the two forms (escape triples never contain newline
 * bytes); columns clamp where a collapsed triple shortened the line, since
 * raw and decoded columns diverge inside escaped spans.
 */
function restoreSelection(editor: vscode.TextEditor, selection: vscode.Selection): void {
    const clamp = (position: vscode.Position): vscode.Position => {
        const line = Math.min(Math.max(position.line, 0), editor.document.lineCount - 1);
        return new vscode.Position(
            line,
            Math.min(position.character, editor.document.lineAt(line).text.length),
        );
    };
    const restored = new vscode.Selection(clamp(selection.anchor), clamp(selection.active));
    editor.selection = restored;
    editor.revealRange(
        new vscode.Range(restored.active, restored.active),
        vscode.TextEditorRevealType.InCenterIfOutsideViewport,
    );
}

async function openDecodedView(uri: vscode.Uri | undefined, automatic = false): Promise<void> {
    const real = commandResource(uri);
    if (!automaticMode() || !real || real.scheme !== 'file' || !isLocalisationFile(real.fsPath)) {
        void vscode.window.showErrorMessage(
            vscode.l10n.t('Select a YML file under localisation.'),
        );
        return;
    }
    // Eligibility is the only gate for this explicit command: readFile
    // dispatches on the actual form — plain files pass through byte-identical,
    // escaped and mixed files decode, damaged markers remain visible in the decoded text.
    const active = vscode.window.activeTextEditor;
    const target = await vscode.workspace.openTextDocument(decodedUriOf(real));
    const current = vscode.window.activeTextEditor;
    if (!automaticMode() || (active && current !== active)
        || vscode.workspace.textDocuments.some(doc => doc.uri.toString() === real.toString() && doc.isDirty)) return;
    // Search can set its match during decoding. Read it just before switching.
    const selection = current?.document.uri.toString() === real.toString() ? current.selection : undefined;
    const slot = textTabsFor(real)[0];
    const editor = await vscode.window.showTextDocument(target, { viewColumn: slot?.group.viewColumn, preview: slot?.tab.isPreview ?? false });
    if (!vscode.workspace.textDocuments.some(doc => doc.uri.toString() === real.toString() && doc.isDirty)) await closeTextTabs(real);
    supersedePeek(real);
    // A fresh raw editor starts at (0, 0). Let VS Code restore the decoded
    // tab's own cursor and scroll position on ordinary automatic opens.
    if (selection && (!automatic || !selection.isEmpty || selection.active.line !== 0 || selection.active.character !== 0)) {
        restoreSelection(editor, selection);
    }
}

/** Pins the raw on-disk form: flips the decoded tab in place and keeps the raw view immune to the auto-redirect. */
async function revealOriginal(): Promise<void> {
    const active = vscode.window.activeTextEditor;
    const real = active ? realUriOf(active.document.uri) : undefined;
    if (!active || !real) {
        return;
    }
    const line = currentLine(active);
    manualRawViews.add(real.toString());
    const editor = await takeoverShow(active.document.uri, real);
    restoreLine(editor, line);
}

/** The active momentary raw view, if any. */
interface PeekState {
    real: vscode.Uri;
    decoded: vscode.Uri;
    column: vscode.ViewColumn | undefined;
}

const PEEKING_RAW_CONTEXT = 'paradoxcode.peekingRaw';

let peek: PeekState | undefined;

/** Drops the peek bookkeeping after its file got the decoded view back another way (e.g. the eye command). */
function supersedePeek(real: vscode.Uri): void {
    if (!peek || peek.real.toString() !== real.toString()) {
        return;
    }
    peek = undefined;
    manualRawViews.delete(real.toString());
    void vscode.commands.executeCommand('setContext', PEEKING_RAW_CONTEXT, false);
}

/**
 * Momentary look at the on-disk escaped form: the decoded tab flips in place
 * and Esc (or the eye command on the raw view) flips it back. Moving focus to
 * another editor group ends the peek in the background; a tab switch inside
 * the peek's own group cannot (VS Code has no API to rewrite a background
 * tab), so the peek simply survives there until Esc. Unsaved raw edits also
 * keep it open — refusing to yank the view is safer than losing the user's
 * place, and it degrades to the pinned revealOriginal mode.
 */
async function peekOriginal(): Promise<void> {
    const active = vscode.window.activeTextEditor;
    const decoded = active?.document.uri;
    const real = decoded ? realUriOf(decoded) : undefined;
    if (!active || !decoded || !real) {
        return;
    }
    if (peek) {
        await endPeek();
    }
    const line = currentLine(active);
    manualRawViews.add(real.toString());
    const editor = await takeoverShow(decoded, real);
    restoreLine(editor, line);
    peek = { real, decoded, column: editor.viewColumn };
    await vscode.commands.executeCommand('setContext', PEEKING_RAW_CONTEXT, true);
}

async function endPeek(foreground = true): Promise<void> {
    const state = peek;
    if (!state) {
        return;
    }
    const rawEditor = vscode.window.visibleTextEditors.find(
        (editor) => editor.document.uri.toString() === state.real.toString(),
    );
    if (rawEditor?.document.isDirty) {
        void vscode.window.setStatusBarMessage(
            vscode.l10n.t(
                'ParadoxCode: raw view kept open — it has unsaved edits (Esc again after saving or discarding them).',
            ),
            6000,
        );
        return;
    }
    peek = undefined;
    manualRawViews.delete(state.real.toString());
    void vscode.commands.executeCommand('setContext', PEEKING_RAW_CONTEXT, false);
    if (!rawEditor) {
        // The raw tab was closed outright (middle-click): nothing to flip back.
        return;
    }
    const slot = textTabsFor(state.real)[0];
    const line = currentLine(rawEditor);
    const editor = await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(state.decoded), {
        viewColumn: slot?.group.viewColumn,
        preview: slot?.tab.isPreview ?? false,
        preserveFocus: !foreground,
    });
    await closeTextTabs(state.real);
    restoreLine(editor, line);
}

function automaticMode(): boolean {
    return vscode.workspace.getConfiguration('paradoxcode.localisation').get<string>('encodingMode', 'automatic') === 'automatic';
}

/** Whether an open editor — raw or decoded view — holds unsaved changes for `real`. */
function hasDirtyDocument(real: vscode.Uri): boolean {
    const raw = real.toString();
    const twin = decodedUriOf(real).toString();
    return vscode.workspace.textDocuments.some(
        (document) =>
            document.isDirty && (document.uri.toString() === raw || document.uri.toString() === twin),
    );
}

/** VS Code stores a UTF-8 signature outside getText(). Older hosts do not expose
 * TextDocument.encoding, so inspect just the on-disk signature on those hosts. */
async function manualBufferEncoding(document: vscode.TextDocument): Promise<string> {
    const encoding = (document as vscode.TextDocument & { encoding?: string }).encoding;
    if (encoding) return encoding;
    const configured = vscode.workspace.getConfiguration('files', document.uri).get<string>('encoding', 'utf8');
    if (configured !== 'utf8') return configured;
    const header = Buffer.alloc(utf8Bom.length);
    const file = await fs.open(document.uri.fsPath, 'r');
    try {
        await file.read(header, 0, header.length, 0);
        return header.equals(utf8Bom) ? 'utf8bom' : 'utf8';
    } finally {
        await file.close();
    }
}

/** Replace only the affected lines. A small edit in a mostly encoded file should not resend
 * the whole document to the editor, its undo stack and the language server. Line boundaries
 * keep CRLF and UTF-16 surrogate pairs intact. The codec has already validated the full input. */
function replaceConvertedLines(editor: vscode.TextEditor, before: string, after: string): Thenable<boolean> {
    let common = 0;
    const shorter = Math.min(before.length, after.length);
    while (common < shorter && before.charCodeAt(common) === after.charCodeAt(common)) common++;
    const start = common === 0 ? 0 : before.lastIndexOf('\n', common - 1) + 1;
    let end = before.length;
    let newEnd = after.length;
    while (end > common && newEnd > common && before.charCodeAt(end - 1) === after.charCodeAt(newEnd - 1)) {
        end--;
        newEnd--;
    }
    const newline = before.indexOf('\n', end);
    const lineEnd = newline < 0 ? before.length : newline + 1;
    const range = new vscode.Range(editor.document.positionAt(start), editor.document.positionAt(lineEnd));
    return editor.edit(edit => edit.replace(range, after.slice(start, newEnd + (lineEnd - end))));
}

async function convertFileManually(
    direction: 'encode' | 'decode',
    uri: vscode.Uri | undefined,
): Promise<void> {
    const real = commandResource(uri);
    const verb = direction === 'encode' ? vscode.l10n.t('encode') : vscode.l10n.t('decode');
    if (!real || real.scheme !== 'file' || !isLocalisationFile(real.fsPath)) {
        void vscode.window.showErrorMessage(vscode.l10n.t('Select a YML file under localisation.'));
        return;
    }
    if (automaticMode()) {
        void vscode.window.showInformationMessage(vscode.l10n.t(
            'ParadoxCode: transparent encoding is on — saves already encode automatically. '
            + 'Choose Manual encoding management to transcode by hand.',
        ));
        return;
    }
    const twin = decodedUriOf(real).toString();
    const dirtyTwin = () => vscode.workspace.textDocuments.some(doc => doc.isDirty && doc.uri.toString() === twin);
    try {
        if (dirtyTwin()) throw new Error(vscode.l10n.t('Finish editing the decoded view before converting the original buffer.'));
        const document = await vscode.workspace.openTextDocument(real);
        const editor = vscode.window.activeTextEditor?.document === document
            ? vscode.window.activeTextEditor : await vscode.window.showTextDocument(document);
        const version = document.version;
        const source = document.getText();
        const encoding = await manualBufferEncoding(document);
        if (encoding !== 'utf8' && encoding !== 'utf8bom') {
            throw new Error(vscode.l10n.t('Use UTF-8 or UTF-8 with BOM for this localisation buffer.'));
        }
        if (direction === 'decode' && !/[\x10-\x13]/.test(source)) return;
        const input = Buffer.from(source, 'utf8');
        // A plain UTF-8 editor needs the signature in its buffer. A BOM editor supplies
        // its own when saved. Decoding preserves whichever signature the editor uses.
        const output = direction === 'encode' && encoding === 'utf8'
            ? await encodeLocalisation(input)
            : await convertBytes('localisation', direction, input);
        if (document.version !== version || document.isClosed || automaticMode() || dirtyTwin()) {
            throw new Error(vscode.l10n.t('The document or encoding mode changed during conversion. Retry the command.'));
        }
        if (input.equals(output)) return;
        if (!await replaceConvertedLines(editor, source, output.toString('utf8'))) {
            throw new Error(vscode.l10n.t('The document or encoding mode changed during conversion. Retry the command.'));
        }
    } catch (error) {
        void vscode.window.showErrorMessage(vscode.l10n.t(
            'ParadoxCode: could not {0} this file: {1}.', verb, error instanceof Error ? error.message : String(error),
        ));
    }
}

const TRANSCODE_ELIGIBLE_CONTEXT = 'paradoxcode.transcodeEligible';

/** Path-only eligibility for whole-file YML commands. */
async function updateTranscodeEntryContext(
    document: vscode.TextDocument | undefined,
): Promise<void> {
    const eligible =
        document !== undefined &&
        document.uri.scheme === 'file' &&
        isLocalisationFile(document.uri.fsPath);
    await vscode.commands.executeCommand('setContext', TRANSCODE_ELIGIBLE_CONTEXT, eligible);
}

async function maybeAutoOpenDecodedView(
    document: vscode.TextDocument,
    opening: Set<string>,
): Promise<void> {
    if (document.uri.scheme !== 'file' || document.isDirty) {
        return;
    }
    const key = document.uri.toString();
    if (opening.has(key) || manualRawViews.has(key)) {
        return;
    }
    if (!isLocalisationFile(document.uri.fsPath)) {
        return;
    }
    // Only take over the editor the user is actually looking at: invisible
    // programmatic opens and quick tab switches must not pop a decoded tab.
    if (vscode.window.activeTextEditor?.document.uri.toString() !== key) {
        return;
    }
    // A document rendered inside a diff keeps its raw `file://` form — see
    // `isShownInDiff`. Focusing it after the diff closes re-runs this gate.
    if (isShownInDiff(document.uri)) {
        return;
    }
    opening.add(key);
    try {
        await openDecodedView(document.uri, true);
    } finally {
        opening.delete(key);
    }
}

/** Register manual localisation commands and lazily enable the managed YML view. */
export async function activateTransparentLocalisation(
    context: vscode.ExtensionContext,
    log: vscode.OutputChannel,
): Promise<vscode.Disposable> {
    const diagnostics = vscode.languages.createDiagnosticCollection('paradoxcode.transparent');
    const scans = new WeakMap<vscode.TextDocument, ViewScan>();
    const provider = new PdclocFileSystemProvider();

    const statusItem = vscode.window.createStatusBarItem(
        'paradoxcode.transparentLoc',
        vscode.StatusBarAlignment.Left,
        99,
    );
    statusItem.name = 'ParadoxCode Decoded View';
    statusItem.text = `$(eye) ${vscode.l10n.t('EU4dll')}`;
    statusItem.command = 'paradoxcode.localisation.openOriginal';

    const updateStatus = (): void => {
        const active = vscode.window.activeTextEditor?.document.uri;
        if (active?.scheme === PDCLOC_SCHEME) {
            const real = realUriOf(active);
            statusItem.tooltip = new vscode.MarkdownString(
                vscode.l10n.t(
                    'Save format: EU4dll. Click to view the raw file: {0}',
                    real?.fsPath ?? 'unknown',
                ),
            );
            statusItem.show();
        } else {
            statusItem.hide();
        }
    };

    const openingDecodedViews = new Set<string>();
    const disposables: vscode.Disposable[] = [provider, statusItem, diagnostics];
    // Manual button eligibility is independent of the experimental pipeline.
    // Always derive it from the active editor, including when no editor remains.
    const updateEntryContext = (): void => {
        void updateTranscodeEntryContext(vscode.window.activeTextEditor?.document).catch((error) => {
            const message = error instanceof Error ? error.message : String(error);
            log.appendLine(`transparentLoc: transcode button context update failed: ${message}`);
        });
    };
    // Manual one-shot transcoding works with the transparent pipeline off;
    // with it on, the handlers answer with a pointer to the setting instead.
    disposables.push(
        vscode.commands.registerCommand('paradoxcode.localisation.encode', (uri) =>
            convertFileManually('encode', uri),
        ),
        vscode.commands.registerCommand('paradoxcode.localisation.decode', (uri) =>
            convertFileManually('decode', uri),
        ),
        vscode.window.onDidChangeActiveTextEditor(updateEntryContext),
        vscode.workspace.onDidChangeWorkspaceFolders(updateEntryContext),
    );
    updateEntryContext();
    let registered = false;
    const updateMode = (): void => {
        const enabled = automaticMode();
        void vscode.commands.executeCommand('setContext', 'paradoxcode.automaticLocalisation', enabled);
        if (!enabled) {
            const active = vscode.window.activeTextEditor?.document;
            if (active?.uri.scheme === PDCLOC_SCHEME && !active.isDirty) {
                void revealOriginal().catch(error => log.appendLine(String(error)));
            }
            return;
        }
        manualRawViews.clear();
        if (registered) {
            const active = vscode.window.activeTextEditor?.document;
            if (active) void maybeAutoOpenDecodedView(active, openingDecodedViews).catch(error => log.appendLine(String(error)));
            return;
        }
        registered = true;
        const autoOpenDocument = (document: vscode.TextDocument | undefined): void => {
            if (!document || !automaticMode()) {
                return;
            }
            void maybeAutoOpenDecodedView(document, openingDecodedViews).catch((error) => {
                const message = error instanceof Error ? error.message : String(error);
                log.appendLine(`transparentLoc: automatic decoded view failed: ${message}`);
            });
        };
        disposables.push(
            vscode.workspace.registerFileSystemProvider(PDCLOC_SCHEME, provider, {
                // URIs under this scheme are byte-identical twins of their
                // `file://` counterparts (only the scheme differs), so the
                // provider must never fold case itself; case-insensitive
                // game-rule matching happens in the profile selectors above.
                isCaseSensitive: true,
            }),
            vscode.commands.registerCommand('paradoxcode.localisation.openDecoded', (uri) =>
                void openDecodedView(uri),
            ),
            vscode.commands.registerCommand('paradoxcode.localisation.openOriginal', () =>
                void revealOriginal(),
            ),
            vscode.commands.registerCommand('paradoxcode.localisation.toggleOriginal', () =>
                peek ? endPeek() : peekOriginal(),
            ),
            vscode.commands.registerCommand('paradoxcode.localisation.endPeek', () =>
                void endPeek(),
            ),
            vscode.window.onDidChangeActiveTextEditor((editor) => {
                updateStatus();
                if (peek) {
                    const peekStillActive =
                        editor !== undefined && editor.document.uri.toString() === peek.real.toString();
                    if (!peekStillActive && editor?.viewColumn !== peek.column) {
                        // Focus moved to another group or out of the editors:
                        // flip back without stealing focus. A switch inside the
                        // peek's own group cannot rewrite a background tab, so
                        // the peek survives there until Esc.
                        void endPeek(false);
                    }
                }
                autoOpenDocument(editor?.document);
            }),
            vscode.window.tabGroups.onDidChangeTabs(() => {
                for (const key of manualRawViews) {
                    if (textTabsFor(vscode.Uri.parse(key)).length === 0) {
                        manualRawViews.delete(key);
                    }
                }
                if (peek && textTabsFor(peek.real).length === 0) {
                    // The peeked tab was closed outright — nothing to flip back to.
                    peek = undefined;
                    void vscode.commands.executeCommand('setContext', PEEKING_RAW_CONTEXT, false);
                }
            }),
            vscode.workspace.onDidOpenTextDocument(document => {
                diagnoseView(document, diagnostics, scans);
                autoOpenDocument(document);
            }),
            vscode.workspace.onDidChangeTextDocument(({ document, contentChanges }) =>
                diagnoseView(document, diagnostics, scans, contentChanges)),
            vscode.workspace.onDidCloseTextDocument(document => {
                scans.delete(document);
                if (document.uri.scheme === PDCLOC_SCHEME) diagnostics.delete(document.uri);
            }),
        );
        updateStatus();
        // `onLanguage` activation can happen after VS Code has already opened
        // the triggering document, so inspect the active editor as well as
        // relying on the document-open event.
        autoOpenDocument(vscode.window.activeTextEditor?.document);
    };
    disposables.push(vscode.workspace.onDidChangeConfiguration(change => {
        if (change.affectsConfiguration('paradoxcode.diagnostics') || change.affectsConfiguration('paradoxcode.diagnostics.rules')) {
            for (const doc of vscode.workspace.textDocuments) diagnoseView(doc, diagnostics, scans);
        }
        if (change.affectsConfiguration('paradoxcode.localisation.encodingMode')) updateMode();
    }));
    updateMode();

    const controller = vscode.Disposable.from(...disposables);
    context.subscriptions.push(controller);
    return controller;
}
