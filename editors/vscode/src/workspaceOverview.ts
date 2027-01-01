import * as vscode from 'vscode';
import { randomUUID } from 'node:crypto';
import { phaseLabel, sourceLabel, type ServerSession, type ServerStatus } from './server/session';
import { defaultServerLabel, hasCustomServer, restoreServer } from './server/selection';
import { inPriorityOrder, type WorkspaceSummary, type ScanIssue } from './workspaceModel';
import { setPreference } from './settings';

const commands = {
    folder: 'workbench.action.files.openFolder', settings: 'paradoxcode.configuration.open',
    inspect: 'paradoxcode.configuration.inspect', language: 'paradoxcode.localisation.selectLanguage',
    install: 'paradoxcode.server.install', select: 'paradoxcode.server.select', restart: 'paradoxcode.server.restart',
    game: 'paradoxcode.game.selectDirectory', dependencies: 'paradoxcode.workspace.manageDependencies',
    log: 'paradoxcode.logging.open', level: 'paradoxcode.logging.setLevel',
    refresh: 'paradoxcode.indexing.refresh', rebuild: 'paradoxcode.indexing.rebuild',
    validate: 'paradoxcode.diagnostics.validateWorkspace', files: 'paradoxcode.loadedFiles.focus',
};
type Action = keyof typeof commands | 'report' | 'copy' | 'restore' | 'reload' | 'scope' | 'indexPath';
type View = {
    status: ServerStatus; summary?: WorkspaceSummary; error?: string;
    version: string; project?: string; custom?: string;
    language: string; scope: string; profile: string; vanillaMode: string;
};

function escape(value: unknown): string {
    return String(value).replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
        .replaceAll('"', '&quot;').replaceAll("'", '&#39;');
}

// Only locally known enum values and counters enter the clipboard. Paths, mod names,
// arbitrary settings, diagnostic text and server errors never enter this object.
function counter(value: unknown): number | undefined {
    return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

export function supportReport(view: View) {
    const { status, summary } = view;
    const version = (v?: string) => v && /^\d+\.\d+\.\d+$/.test(v) ? v : undefined;
    const choice = (v: string, values: string[]) => values.includes(v) ? v : undefined;
    return {
        extension: version(view.version), server: version(status.version), vscode: version(vscode.version),
        platform: process.platform, architecture: process.arch, phase: status.phase,
        source: status.resolution?.source,
        vanillaReady: typeof status.workspace?.vanillaReady === 'boolean' ? status.workspace.vanillaReady : undefined,
        vanillaMode: choice(view.vanillaMode, ['auto', 'cacheOnly', 'disabled']),
        profile: choice(view.profile, ['balanced', 'conservative', 'fast']),
        diagnostics: choice(view.scope, ['workspace', 'openFiles', 'off']),
        workers: counter(summary?.maxWorkers), files: counter(summary?.fileCounts.total),
        dependencies: summary?.roots.filter(root => root.kind === 'dependency').length,
        scanIssues: counter(status.workspace?.scanIssues), skippedEntries: counter(status.workspace?.skippedEntries),
        excluded: counter(summary?.scan.excludedFiles),
    };
}

function button(action: Action, label: string, primary = false): string {
    return `<button data-action="${action}" class="${primary ? 'primary' : ''}">${escape(label)}</button>`;
}

function issueList(label: string, entries: ScanIssue[], omitted: number): string {
    omitted = counter(omitted) ?? 0;
    if (!entries.length && !omitted) return '';
    return `<details><summary>${escape(label)} · ${entries.length + omitted}</summary><ul>${entries.map(issue =>
        `<li><code>${escape(issue.path)}</code><div>${escape(issue.reason)} · ${escape(issue.detail)}</div></li>`).join('')}
        ${omitted ? `<li>${escape(vscode.l10n.t('{0} more entries omitted by the scanner.', omitted))}</li>` : ''}</ul></details>`;
}

export function overviewMarkup(view: View): string {
    const { status, summary } = view;
    const roots = inPriorityOrder(summary?.roots ?? status.workspace?.roots ?? []);
    const issues = [...status.problems, ...(view.error ? [view.error] : [])];
    const active = !!status.workspace;
    const failed = status.phase === 'failed' || status.phase === 'stopped';
    const display = (value?: number) => counter(value)?.toLocaleString() ?? '—';
    const metric = (label: string, value?: number) => `<div><strong>${display(value)}</strong>${escape(label)}</div>`;
    const scan = summary?.scan;
    const recovered = scan?.details.some(issue => issue.reason === 'EncodingRecovered');
    const table = roots.map(root => {
        const name = root.kind === 'project' ? vscode.l10n.t('Current Mod') : root.kind === 'vanilla' ? vscode.l10n.t('Vanilla')
            : root.name ?? vscode.l10n.t('Dependency');
        const mode = root.source === 'cache' ? vscode.l10n.t('Index cache') : vscode.l10n.t('Live scan');
        const count = summary ? display(summary.filesByRoot[root.id] ?? 0) : '—';
        return `<div class="layer"><div><b>${escape(name)}</b>
            <code>${escape(root.path)}</code>${root.replacePaths.length
                ? `<code>replace_path · ${escape(root.replacePaths.join(', '))}</code>` : ''}</div>
            <span>${escape(mode)}</span><strong>${count}</strong></div>`;
    }).join('');
    const scope = view.scope === 'off' ? vscode.l10n.t('Off') : view.scope === 'workspace' ? vscode.l10n.t('Whole workspace') : vscode.l10n.t('Open files');
    const vanillaMissing = active && !status.workspace?.vanillaReady && view.vanillaMode !== 'disabled';
    const vanillaAction = view.vanillaMode === 'cacheOnly' ? button('indexPath', vscode.l10n.t('Check index path'), vanillaMissing)
        : view.vanillaMode === 'auto' ? button('game', vscode.l10n.t('Choose EU4 Installation'), vanillaMissing) : '';
    const attention = issues.length || failed || vanillaMissing || status.phase === 'idle' ? `<section class="notice">
        ${status.phase === 'idle' ? `<p>${escape(vscode.l10n.t('Open the folder containing the Mod’s common, events or localisation directories.'))}</p>` : ''}
        ${issues.map(issue => `<p>${escape(issue)}</p>`).join('')}
        <div class="actions">${status.phase === 'idle' ? button('folder', vscode.l10n.t('Open Folder'), true) : ''}
        ${failed && view.custom ? button('restore', view.custom, true) : ''}
        ${failed ? button('select', vscode.l10n.t('Select binary')) + button('install', vscode.l10n.t('Install server')) : ''}
        ${vanillaMissing ? vanillaAction : ''}
        ${issues.length ? button('log', vscode.l10n.t('Show Logs')) : ''}</div></section>` : '';
    return `<header><div><small>ParadoxCode · ${escape(view.version)}</small><h1>${escape(view.project ?? vscode.l10n.t('Workspace Status'))}</h1></div>
        <span role="status" class="status ${status.phase}">${escape(phaseLabel(status.phase))}</span></header>
        ${attention}
        <div class="metrics">${metric(vscode.l10n.t('Indexed files'), summary?.fileCounts.total ?? status.workspace?.sourceFiles)}
        ${metric(vscode.l10n.t('Excluded'), scan?.excludedFiles)}${metric(vscode.l10n.t('Skipped entries'), scan?.skippedEntries ?? status.workspace?.skippedEntries)}
        ${metric(vscode.l10n.t('Workers'), summary?.maxWorkers)}</div>
        <section><h2>${escape(vscode.l10n.t('Sources in priority order'))}</h2>
        ${table ? `<div class="layers">${table}</div>` : `<p>${escape(phaseLabel(status.phase))}</p>`}
        ${recovered ? `<p>${escape(vscode.l10n.t('Some files were indexed with unreadable text replaced by spaces. The files on disk are unchanged.'))}</p>` : ''}
        ${scan ? issueList(vscode.l10n.t('Scan issues'), scan.details, scan.omittedIssues) + issueList(vscode.l10n.t('Excluded entries'), scan.excludedEntries, scan.omittedExclusions) : ''}
        <div class="actions">
        ${active ? button('files', vscode.l10n.t('Browse Files'), true) + button('refresh', vscode.l10n.t('Refresh Indexes')) + button('rebuild', vscode.l10n.t('Rebuild Indexes')) : ''}
        ${view.project ? button('dependencies', vscode.l10n.t('Manage Dependencies')) : ''}
        ${!vanillaMissing && view.project ? vanillaAction : ''}</div></section>
        <section><h2>${escape(vscode.l10n.t('Workspace preferences'))}</h2>
        <div class="preferences"><span>${escape(vscode.l10n.t('Game text'))} ${button('language', summary?.language ?? view.language)}</span>
        <span>${escape(vscode.l10n.t('Diagnostics'))} ${button('scope', scope)}</span>
        <span>${escape(vscode.l10n.t('Indexing'))} <b>${escape(view.profile)}</b></span></div>
        <div class="actions">${active ? button('validate', vscode.l10n.t('Validate Workspace')) : ''}
        ${button('settings', vscode.l10n.t('Open Settings'))}${button('inspect', vscode.l10n.t('Inspect Effective Settings'))}</div></section>
        <section><h2>${escape(vscode.l10n.t('Language server'))}</h2>
        ${status.resolution ? `<b>${escape(sourceLabel(status.resolution.source))} ${escape(status.version ?? '')}</b>
            <code>${escape(status.resolution.command)}</code>` : ''}
        <div class="actions">${view.project ? button('restart', vscode.l10n.t('Restart Language Server')) : ''}
        ${!failed ? button('select', vscode.l10n.t('Select binary')) : ''}${!failed && view.custom ? button('restore', view.custom) : ''}
        ${button('log', vscode.l10n.t('Show Logs'))}${button('level', vscode.l10n.t('Set Log Level'))}</div></section>
        <footer class="actions">${button('reload', vscode.l10n.t('Refresh Status'))}${button('report', vscode.l10n.t('View JSON'))}
        ${button('copy', vscode.l10n.t('Copy Sanitized Report'))}</footer>`;
}

export class WorkspaceOverview implements vscode.Disposable {
    private panel?: vscode.WebviewPanel;
    private generation = 0;
    private timer?: ReturnType<typeof setTimeout>;
    private last?: View;
    private request?: vscode.CancellationTokenSource;

    constructor(private readonly context: vscode.ExtensionContext, private readonly server: ServerSession,
        private readonly report: () => Promise<void>) {
        context.subscriptions.push(this, server.onDidChange(() => this.refresh()),
            vscode.workspace.onDidChangeConfiguration(event => {
                if (event.affectsConfiguration('paradoxcode')) this.refresh();
            }));
    }

    async show(): Promise<void> {
        if (this.panel) this.panel.reveal();
        else {
            const panel = vscode.window.createWebviewPanel('paradoxcode.workspace', vscode.l10n.t('Workspace Status'),
                vscode.ViewColumn.Active, { enableScripts: true, localResourceRoots: [vscode.Uri.joinPath(this.context.extensionUri, 'media')] });
            this.panel = panel;
            panel.onDidDispose(() => {
                this.panel = undefined;
                this.last = undefined;
                this.cancel();
            });
            panel.webview.onDidReceiveMessage(action => {
                if (this.panel === panel && typeof action === 'string') {
                    void this.act(action).catch(error => vscode.window.showErrorMessage(String(error)));
                }
            });
        }
        await this.render();
    }

    private async act(action: string): Promise<void> {
        if (Object.hasOwn(commands, action)) {
            await vscode.commands.executeCommand(commands[action as keyof typeof commands]);
        } else if (action === 'reload') await this.render();
        else if (action === 'report') await this.report();
        else if (action === 'restore' && hasCustomServer()) await restoreServer();
        else if (action === 'indexPath') await vscode.commands.executeCommand('workbench.action.openSettings', '@id:paradoxcode.vanilla.indexPath');
        else if (action === 'scope') {
            const choice = await vscode.window.showQuickPick([
                { label: vscode.l10n.t('Open files'), value: 'openFiles' }, { label: vscode.l10n.t('Whole workspace'), value: 'workspace' },
                { label: vscode.l10n.t('Off'), value: 'off' },
            ], { title: vscode.l10n.t('Automatic Diagnostics') });
            if (choice) await setPreference('diagnostics.scope', choice.value);
        } else if (action === 'copy' && this.last) {
            await vscode.env.clipboard.writeText(JSON.stringify(supportReport(this.last), null, 2));
            vscode.window.setStatusBarMessage(vscode.l10n.t('Sanitized workspace report copied.'), 3000);
        }
    }

    refresh(): void {
        if (!this.panel) return;
        clearTimeout(this.timer);
        this.timer = setTimeout(() => void this.render(), 150);
    }

    private cancel(): void {
        ++this.generation;
        clearTimeout(this.timer);
        this.request?.cancel();
        this.request?.dispose();
        this.request = undefined;
    }

    private async render(): Promise<void> {
        const panel = this.panel;
        if (!panel) return;
        this.cancel();
        const generation = this.generation;
        const status = this.server.status;
        const config = vscode.workspace.getConfiguration('paradoxcode');
        const view: View = {
            status, version: this.server.extensionVersion, project: vscode.workspace.workspaceFolders?.[0]?.name,
            language: config.get('localisation.language', 'english'), scope: config.get('diagnostics.scope', 'openFiles'),
            profile: config.get('indexing.profile', 'balanced'), vanillaMode: config.get('vanilla.mode', 'auto'),
            custom: hasCustomServer() ? defaultServerLabel(this.context) : undefined,
        };
        if (this.server.ready) {
            this.request = new vscode.CancellationTokenSource();
            try { view.summary = await this.server.ready.sendRequest<WorkspaceSummary>('pdc/workspaceSummary', this.request.token); }
            catch (error) { view.error = String(error); }
        }
        if (generation !== this.generation || this.server.status !== status) return;
        this.last = view;
        const nonce = randomUUID();
        const css = panel.webview.asWebviewUri(vscode.Uri.joinPath(this.context.extensionUri, 'media', 'workspace.css'));
        panel.webview.html = `<!doctype html><html lang="${escape(vscode.env.language)}"><head>
            <meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
            <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${panel.webview.cspSource}; script-src 'nonce-${nonce}'">
            <link rel="stylesheet" href="${css}"></head><body><main>${overviewMarkup(view)}</main>
            <script nonce="${nonce}">
            const vscode = acquireVsCodeApi();
            const saved = vscode.getState();
            const details = [...document.querySelectorAll('details')];
            details.forEach((item,i) => item.open = !!saved?.open?.[i]);
            if (saved?.focus) [...document.querySelectorAll('button')].find(b => b.dataset.action === saved.focus)?.focus({preventScroll:true});
            window.scrollTo(0, saved?.y || 0);
            const save = () => vscode.setState({ y: scrollY, open: details.map(d => d.open), focus: document.activeElement?.dataset.action });
            document.addEventListener('click', e => { const action = e.target.closest('button')?.dataset.action; if (action) { save(); vscode.postMessage(action); } });
            details.forEach(d => d.addEventListener('toggle', save));
            document.addEventListener('scroll', save, { passive:true });
            </script></body></html>`;
    }

    dispose(): void {
        this.cancel();
        this.panel?.dispose();
    }
}
