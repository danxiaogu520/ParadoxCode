import * as vscode from 'vscode';
import type { SourceRange } from './previewPanel';

export const previewKinds = ['gui', 'mission', 'event'] as const;
export type PreviewKind = typeof previewKinds[number];
export interface PreviewFrame {
    render(html: string, nonce?: string): string;
    listen<T>(receive: (message: T) => void): vscode.Disposable;
}

export function contains({ start, end }: SourceRange, pos: vscode.Position): boolean {
    return (pos.line > start.line || (pos.line === start.line && pos.character >= start.character))
        && (pos.line < end.line || (pos.line === end.line && pos.character < end.character));
}

export function escapeHtml(text: string): string {
    return text.replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!);
}

interface FrameState {
    kind: PreviewKind;
    page: number;
    pinned: boolean;
    file?: string;
    events: readonly { id: string }[];
    eventId?: string;
}

/** A single toolbar for all documents, including empty and error pages.
 * Keep the renderer's CSP. Event pages grant the shared script their nonce. */
export function previewShell(webview: vscode.Webview, root: vscode.Uri, state: FrameState,
    content: string, nonce?: string): string {
    const resource = (name: string) => escapeHtml(webview.asWebviewUri(vscode.Uri.joinPath(root, 'media', name)).toString());
    const labels = {
        gui: vscode.l10n.t('GUI Preview'),
        mission: vscode.l10n.t('Mission Tree Preview'),
        event: vscode.l10n.t('Event Preview'),
    };
    const tabs = previewKinds.map(kind =>
        `<button type="button" data-kind="${kind}" aria-pressed="${state.kind === kind}" title="${escapeHtml(labels[kind])}"><span>${escapeHtml(labels[kind])}</span></button>`
    ).join('');
    const icon = (name: string, label: string, path: string, attributes = '') =>
        `<button type="button" id="preview-${name}" aria-label="${escapeHtml(label)}" title="${escapeHtml(label)}" ${attributes}>
            <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3"
                 stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${path}"/></svg></button>`;
    const pin = vscode.l10n.t('Pin preview');
    const follow = vscode.l10n.t('Follow active editor');
    const select = state.kind === 'event' && state.events.length
        ? `<div id="event-tools">
            <select id="preview-events" aria-label="${escapeHtml(vscode.l10n.t('Select event'))}">
                ${state.eventId && !state.events.some(e => e.id === state.eventId)
                    ? `<option selected disabled>${escapeHtml(state.eventId)}</option>` : ''}
                ${state.events.map((e, i) => `<option value="${i}"${e.id === state.eventId ? ' selected' : ''}>${escapeHtml(e.id)}</option>`).join('')}
            </select>
            ${icon('source', vscode.l10n.t('Go to source'), 'M6 3 1 8l5 5m4-10 5 5-5 5')}
            <span>${escapeHtml(state.file ?? '')}</span>
        </div>` : '';
    const toolbar = `<nav id="preview-nav" aria-label="${escapeHtml(vscode.l10n.t('ParadoxCode Preview'))}">
        ${tabs}
        <span class="preview-spacer"></span>
        ${icon('open', vscode.l10n.t('Open source file…'), 'M1 12V3h5l2 2h6v2M1 13l2-6h12l-2 6Z')}
        ${icon('pin', state.pinned ? follow : pin, 'M7 2h7v7l-2-2-3 3v3l-6-6h3l3-3ZM2 14l4-4',
            `aria-pressed="${state.pinned}" data-pin="${escapeHtml(pin)}" data-follow="${escapeHtml(follow)}"`)}
        ${icon('refresh', vscode.l10n.t('Refresh preview'), 'M14 2v5h-5M14 7a6 6 0 1 0-.8 4')}
    </nav>${select}`;
    const assets = `<link rel="stylesheet" href="${resource('preview-shell.css')}">
        <script data-page="${state.page}"${nonce ? ` nonce="${nonce}"` : ''} src="${resource('preview-shell.js')}"></script>`;
    // Non-page content is an escaped status string. Use callbacks for replacement
    // so dollar sequences in mod names and localisation never become patterns.
    const page = /^<!doctype html>/i.test(content) ? content : `<!doctype html><html><head>
        <meta charset="UTF-8"><meta http-equiv="Content-Security-Policy"
        content="default-src 'none'; style-src ${webview.cspSource}; script-src ${webview.cspSource};">
        </head><body><p id="preview-notice" role="status">${content}</p></body></html>`;
    return page.replace('</head>', () => assets + '</head>')
        .replace(/<body([^>]*)>/, (_, attrs) => `<body${attrs} data-preview="${state.kind}">${toolbar}`);
}
