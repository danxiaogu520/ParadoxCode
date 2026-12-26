/** Editor-only foregrounds. Keep the original UTF-16 offsets of escapes and nested codes,
 * unlike preview rendering, which removes markup and turns \n into a line break. */
import type * as Code from 'vscode';

const { GLOBAL_COLORS } = require('../media/loc-format') as { GLOBAL_COLORS: Record<string, string> };

export interface ColourRun { start: number; end: number; code: string }

// EU4 allows quotes inside a value. Stop at the last unescaped quote
// before an explicit trailing comment, matching the localisation parser.
function valueEnd(line: string, start: number, quoted: boolean): number {
    if (!quoted) {
        const hash = line.indexOf('#', start);
        return hash < 0 ? line.length : hash;
    }
    let end = line.length;
    for (let i = start; i < line.length; i++) {
        if (line[i] === '\\') i++;
        else if (line[i] === '"') {
            end = i;
            let next = i + 1;
            while (line[next] === ' ' || line[next] === '\t') next++;
            if (line[next] === '#') break;
        }
    }
    return end;
}

export function colourRuns(line: string): ColourRun[] {
    if (!line.includes('§')) return [];
    const prefix = /^\uFEFF?[ \t]*[A-Za-z0-9_.$-]+(?:[ \t]*:[ \t]*\d*[ \t]*|[ \t]+(?="))/.exec(line);
    if (!prefix) return [];
    let i = prefix[0].length;
    const quoted = line[i] === '"';
    if (quoted) i++;
    const end = valueEnd(line, i, quoted);
    let start = i;
    const colours: string[] = [];
    const runs: ColourRun[] = [];
    const flush = () => {
        const code = colours.at(-1);
        if (code && start < i) runs.push({ start, end: i, code });
    };
    for (; i < end; i++) {
        if (quoted && line[i] === '\\') {
            if (i + 1 < end) i++;
            continue;
        }
        if (line[i] !== '§') continue;
        const code = line[i + 1];
        if (code !== '!' && !Object.hasOwn(GLOBAL_COLORS, code)) continue;
        flush();
        if (code === '!') colours.pop();
        else colours.push(code);
        start = i + 2;
        i++;
    }
    flush();
    return runs;
}

type Mode = 'adaptive' | 'game' | 'off';

// VS Code exposes a theme kind, not its actual background RGB. Use the default light/dark
// backgrounds as references and preserve the original colour when it is already legible.
export function foreground(hex: string, light: boolean): string {
    const rgb = [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16));
    const linear = (c: number) => c <= 10 ? c / 3294.6 : ((c / 255 + 0.055) / 1.055) ** 2.4;
    for (let step = 0; step <= 20; step++) {
        const [r, g, b] = rgb.map(linear);
        const luminance = r * 0.2126 + g * 0.7152 + b * 0.0722;
        const contrast = light ? 1.05 / (luminance + 0.05) : (luminance + 0.05) / (linear(30) + 0.05);
        if (contrast >= 4.5) break;
        for (let k = 0; k < 3; k++) rgb[k] = Math.round(rgb[k] * 0.88 + (light ? 0 : 255) * 0.12);
    }
    return '#' + rgb.map(c => c.toString(16).padStart(2, '0')).join('');
}

/** Only rescan visible lines. Split editors have separate decorations and viewports. */
export function localisationColours(vscode: typeof Code): Code.Disposable {
    const { window, workspace } = vscode;
    const styles = new Map<string, Code.TextEditorDecorationType>();
    const applied = new WeakMap<Code.TextEditor, Set<string>>();
    const timers = new Map<Code.TextEditor, ReturnType<typeof setTimeout>>();
    function render(editor: Code.TextEditor): void {
        const doc = editor.document;
        const mode = workspace.getConfiguration('paradoxcode.localisation', doc.uri).get<Mode>('gameColours', 'adaptive');
        const theme = window.activeColorTheme.kind;
        const accessible = theme === vscode.ColorThemeKind.HighContrast || theme === vscode.ColorThemeKind.HighContrastLight;
        const groups = new Map<string, Code.Range[]>();
        if (doc.languageId === 'localisation' && mode !== 'off' && !(accessible && mode === 'adaptive')) {
            let last = -1;
            for (const visible of editor.visibleRanges) {
                const end = Math.min(doc.lineCount - 1, visible.end.line + 10);
                for (let line = Math.max(0, last + 1, visible.start.line - 10); line <= end; line++) {
                    for (const run of colourRuns(doc.lineAt(line).text)) {
                        const key = mode + run.code;
                        let ranges = groups.get(key);
                        if (!ranges) {
                            ranges = [];
                            groups.set(key, ranges);
                        }
                        ranges.push(new vscode.Range(line, run.start, line, run.end));
                        if (!styles.has(key)) {
                            const color = GLOBAL_COLORS[run.code];
                            styles.set(key, window.createTextEditorDecorationType({
                                rangeBehavior: vscode.DecorationRangeBehavior.ClosedClosed,
                                color,
                                ...(mode === 'adaptive' ? {
                                    dark: { color: foreground(color, false) },
                                    light: { color: foreground(color, true) },
                                } : {}),
                            }));
                        }
                    }
                }
                last = end;
            }
        }
        for (const key of applied.get(editor) ?? []) {
            if (!groups.has(key)) editor.setDecorations(styles.get(key)!, []);
        }
        for (const [key, ranges] of groups) editor.setDecorations(styles.get(key)!, ranges);
        applied.set(editor, new Set(groups.keys()));
    }
    function schedule(editor: Code.TextEditor): void {
        if (editor.document.languageId !== 'localisation' && !applied.has(editor)) return;
        clearTimeout(timers.get(editor));
        timers.set(editor, setTimeout(() => {
            timers.delete(editor);
            if (window.visibleTextEditors.includes(editor)) render(editor);
        }, 45));
    }
    const refresh = () => window.visibleTextEditors.forEach(schedule);
    refresh();
    return vscode.Disposable.from(
        window.onDidChangeVisibleTextEditors(refresh),
        window.onDidChangeActiveColorTheme(refresh),
        window.onDidChangeTextEditorVisibleRanges(e => schedule(e.textEditor)),
        workspace.onDidOpenTextDocument(refresh),
        workspace.onDidChangeTextDocument(e => {
            for (const editor of window.visibleTextEditors) if (editor.document === e.document) schedule(editor);
        }),
        workspace.onDidChangeConfiguration(e => {
            if (e.affectsConfiguration('paradoxcode.localisation.gameColours')) refresh();
        }),
        new vscode.Disposable(() => {
            for (const handle of timers.values()) clearTimeout(handle);
            for (const style of styles.values()) style.dispose();
        }),
    );
}
