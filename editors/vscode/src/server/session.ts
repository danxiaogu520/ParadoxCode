import * as vscode from 'vscode';
import { LogMessageNotification, ShowMessageNotification, MessageType, State, type LanguageClient } from 'vscode-languageclient/node';
import { applyLogging, debugModeEnabled, log } from '../debug';
import { readLiveSettings, requiresRestart } from '../settings';
import type { WorkspaceReady } from '../workspaceModel';
import { setServerClient } from './client';
import { createClient } from './launch';
import { resolveServerCommand, type ServerResolution } from './resolution';
import { defaultServerLabel, hasCustomServer, installServer, restoreServer } from './selection';

export type Phase = 'idle' | 'installing' | 'starting' | 'indexing' | 'ready' | 'partial' | 'failed' | 'stopped';

export interface ServerStatus {
    phase: Phase;
    resolution?: ServerResolution;
    version?: string;
    workspace?: WorkspaceReady;
    problems: string[];
}

export function phaseLabel(phase: Phase): string {
    switch (phase) {
        case 'idle': return vscode.l10n.t('Open a Mod folder');
        case 'installing': return vscode.l10n.t('Installing server');
        case 'starting': return vscode.l10n.t('Starting server');
        case 'indexing': return vscode.l10n.t('Loading indexes');
        case 'ready': return vscode.l10n.t('Ready');
        case 'partial': return vscode.l10n.t('Needs attention');
        case 'failed': return vscode.l10n.t('Startup failed');
        case 'stopped': return vscode.l10n.t('Server stopped');
    }
}

export function sourceLabel(source: ServerResolution['source']): string {
    switch (source) {
        case 'custom': return vscode.l10n.t('Custom path');
        case 'bundled': return vscode.l10n.t('Bundled server');
        case 'cache': return vscode.l10n.t('Verified download');
        case 'path': return 'PATH';
    }
}

export function workspaceProblems(workspace: WorkspaceReady, config: vscode.WorkspaceConfiguration): string[] {
    const problems: string[] = [];
    if (config.get('vanilla.mode') !== 'disabled' && !workspace.vanillaReady) {
        problems.push(config.get('vanilla.mode') === 'cacheOnly'
            ? vscode.l10n.t('No usable Vanilla index. Check the read-only index path.')
            : vscode.l10n.t('Vanilla data is unavailable. Select your EU4 installation or check the index path.'));
    }
    const loaded = new Set(workspace.roots.filter(r => r.kind === 'dependency').map(r => r.name));
    for (const dependency of config.get<{ id: string }[]>('workspace.dependencies', [])) {
        if (!loaded.has(dependency.id)) problems.push(vscode.l10n.t('Dependency not loaded: {0}', dependency.id));
    }
    const skipped = workspace.skippedEntries ?? workspace.scanIssues;
    if (skipped) {
        problems.push(vscode.l10n.t('The scanner skipped {0} entries. See the workspace details.', skipped));
    }
    if (!workspace.projectScanned) {
        problems.push(vscode.l10n.t('The project was not scanned. Check the Mod directory and retry.'));
    }
    return problems;
}

const icons: Record<Phase, string> = {
    idle: 'folder-opened', installing: 'cloud-download~spin', starting: 'sync~spin', indexing: 'sync~spin',
    ready: 'check', partial: 'warning', failed: 'error', stopped: 'debug-disconnect',
};

/** Owns the single client. A replacement supersedes all late notifications and start results. */
export class ServerSession {
    private readonly changed = new vscode.EventEmitter<ServerStatus>();
    readonly onDidChange = this.changed.event;
    private readonly bar = vscode.window.createStatusBarItem('paradoxcode.status', vscode.StatusBarAlignment.Left, 100);
    private state: ServerStatus = { phase: 'stopped', problems: [] };
    private active?: LanguageClient;
    private serial = Promise.resolve();
    private generation = 0;
    private supersedeStart?: () => void;
    private closing = false;
    private installation?: Promise<ServerResolution>;
    private readonly subscriptions: vscode.Disposable[] = [];

    constructor(private readonly context: vscode.ExtensionContext) {
        this.bar.name = 'ParadoxCode Language Server';
        this.bar.command = 'paradoxcode.workspace.showStatus';
        this.publish(this.state);
        this.bar.show();
        context.subscriptions.push(this.changed, this.bar,
            vscode.workspace.onDidChangeWorkspaceFolders(() => this.restart()),
            vscode.workspace.onDidChangeConfiguration(event => this.configure(event)));
    }

    get status(): ServerStatus { return this.state; }
    get client(): LanguageClient | undefined { return this.active; }
    get ready(): LanguageClient | undefined { return this.state.workspace ? this.active : undefined; }
    get extensionVersion(): string { return this.context.extension.packageJSON.version; }

    private publish(status: ServerStatus): void {
        if (this.closing) return;
        this.state = status;
        const { phase, workspace } = status;
        const label = phaseLabel(phase);
        const busy = ['installing', 'starting', 'indexing'].includes(phase);
        this.bar.text = ['ParadoxCode', `$(${icons[phase]})`, busy && label].filter(Boolean).join(' ');
        this.bar.tooltip = [label, ...status.problems.slice(0, 2), vscode.l10n.t('Click to view workspace status')].join('\n');
        this.bar.backgroundColor = phase === 'failed' ? new vscode.ThemeColor('statusBarItem.errorBackground') : undefined;
        void vscode.commands.executeCommand('setContext', 'paradoxcodeServerRunning', phase === 'indexing' || !!workspace);
        void vscode.commands.executeCommand('setContext', 'paradoxcodeServerReady', !!workspace);
        void vscode.commands.executeCommand('setContext', 'paradoxcodeVanillaReady', !!workspace?.vanillaReady);
        this.changed.fire(status);
    }

    restart(): Promise<void> {
        const generation = ++this.generation;
        this.supersedeStart?.();
        this.serial = this.serial.then(async () => {
            if (this.closing || generation !== this.generation) return;
            await this.detach();
            if (!this.closing && generation === this.generation) await this.start(generation);
        }).catch(error => log.error(String(error)));
        return this.serial;
    }

    private download(automatic: boolean): Promise<ServerResolution> {
        return this.installation ??= installServer(this.context, automatic).finally(() => { this.installation = undefined; });
    }

    async install(): Promise<void> {
        try {
            const installed = await this.download(false);
            log.info('Installed verified pdc: ' + installed.command);
            if (hasCustomServer()) {
                const useDefault = defaultServerLabel(this.context);
                const action = await vscode.window.showInformationMessage(
                    vscode.l10n.t('Server installed. A custom executable still takes priority.'), useDefault);
                if (action === useDefault) await restoreServer();
            } else {
                await this.restart();
            }
        } catch (error) {
            log.error(String(error));
            const open = vscode.l10n.t('Open Output');
            if (await vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode could not install pdc: {0}', String(error)), open) === open) log.show(true);
        }
    }

    private async start(generation: number): Promise<void> {
        if (!vscode.workspace.workspaceFolders?.length) {
            this.publish({ phase: 'idle', problems: [] });
            return;
        }
        const current = () => !this.closing && generation === this.generation;
        let resolution: ServerResolution | undefined;
        try {
            resolution = resolveServerCommand(this.context);
            if (resolution.missingOnPath) {
                const policy = vscode.workspace.getConfiguration('paradoxcode').get('server.installPolicy');
                if (this.context.extensionMode !== vscode.ExtensionMode.Production || policy !== 'auto') {
                    throw new Error(vscode.l10n.t('No server found. Select an executable or install the matching release.'));
                }
                this.publish({ phase: 'installing', resolution, problems: [] });
                resolution = await this.download(true);
                if (!current()) return;
            }
            const selected = resolution;
            this.publish({ phase: 'starting', resolution, problems: [] });
            const client = createClient(selected, () => this.active, log);
            this.active = client;
            setServerClient(client, selected.command);
            let handshake = false;
            const startupWarnings = new Set<string>();
            let pending: WorkspaceReady | undefined;
            const online = () => current() && this.active === client;
            const accept = (workspace: WorkspaceReady) => {
                if (!online()) return;
                if (!handshake) { pending = workspace; return; }
                const problems = workspaceProblems(workspace, vscode.workspace.getConfiguration('paradoxcode'));
                const version = client.initializeResult?.serverInfo?.version;
                if (version && version !== this.extensionVersion) {
                    problems.push(vscode.l10n.t('Server {0} differs from extension {1}. The required capabilities are available.', version, this.extensionVersion));
                }
                if (!this.ready) {
                    log.info('pdc ready');
                    problems.push(...startupWarnings);
                    startupWarnings.clear();
                }
                this.publish({ phase: problems.length ? 'partial' : 'ready', resolution: selected, version, workspace, problems });
            };
            this.subscriptions.push(
                client.onDidChangeState(({ newState }) => {
                    if (!online()) return;
                    if (newState === State.Running) {
                        const version = client.initializeResult?.serverInfo?.version;
                        this.publish({ phase: 'indexing', resolution: selected, version, problems: [] });
                    } else if (newState === State.Starting) {
                        pending = undefined;
                        startupWarnings.clear();
                        this.publish({ phase: 'starting', resolution: selected, problems: [] });
                    } else {
                        this.publish({ phase: 'stopped', resolution: selected, problems: [] });
                    }
                }),
                client.onNotification(LogMessageNotification.type, params => {
                    if (!online()) return;
                    const message = '[pdc] ' + params.message;
                    if (params.type === MessageType.Error) log.error(message);
                    else if (params.type === MessageType.Warning) log.warn(message);
                    else if (debugModeEnabled()) log.info(message);
                }),
                client.onNotification(ShowMessageNotification.type, ({ type, message }) => {
                    if (!online()) return;
                    // Setup can report once per cache. Keep those messages together
                    // in the log and show actionable warnings on the overview.
                    if (type === MessageType.Error) {
                        log.error('[pdc] ' + message);
                        void vscode.window.showErrorMessage(message);
                    } else if (type === MessageType.Warning) {
                        log.warn('[pdc] ' + message);
                        if (this.ready) void vscode.window.showWarningMessage(message);
                        else if (startupWarnings.size < 4) startupWarnings.add(message);
                    } else {
                        log.info('[pdc] ' + message);
                        if (this.ready && type === MessageType.Info) void vscode.window.showInformationMessage(message);
                    }
                }),
                client.onNotification('pdc/trace', (params: { message?: string }) => {
                    if (online() && debugModeEnabled() && typeof params?.message === 'string') log.info('[trace] ' + params.message);
                }),
                client.onNotification('pdc/ready', accept),
                client.onNotification('pdc/workspaceChanged', accept),
            );
            // A custom executable may never reply to initialize. A restart must
            // be able to detach it even while the original start is pending.
            const superseded = new Promise<void>(resolve => { this.supersedeStart = resolve; });
            try { await Promise.race([client.start(), superseded]); }
            finally { this.supersedeStart = undefined; }
            if (!online()) return;
            const capabilities = client.initializeResult?.capabilities;
            if (capabilities?.experimental?.pdcWorkspaceView !== 1
                || !capabilities.executeCommandProvider?.commands.includes('pdc/reloadLocalisation')) {
                throw new Error(vscode.l10n.t('This server lacks the required workspace capabilities. Use the server supplied with ParadoxCode {0}.', this.extensionVersion));
            }
            handshake = true;
            if (pending) accept(pending);
            log.markSession('binary ' + selected.command);
        } catch (error) {
            if (!current()) return;
            const version = this.active?.initializeResult?.serverInfo?.version;
            await this.detach();
            if (!current()) return;
            const detail = error instanceof Error ? error.message : String(error);
            log.error('Server startup failed: ' + detail);
            this.publish({ phase: 'failed', resolution, version, problems: [detail] });
            const overview = vscode.l10n.t('Workspace Status');
            const allowPrompt = vscode.workspace.getConfiguration('paradoxcode').get('server.installPolicy') !== 'never';
            const fix = hasCustomServer() ? defaultServerLabel(this.context) : allowPrompt ? vscode.l10n.t('Install server') : undefined;
            const select = vscode.l10n.t('Select binary');
            const actions = fix ? [fix, select, overview] : [select, overview];
            void vscode.window.showWarningMessage(vscode.l10n.t('ParadoxCode could not start: {0}', detail), ...actions)
                .then(action => {
                    if (!current() || !action) return;
                    if (action === fix) { void (hasCustomServer() ? restoreServer() : this.install()); }
                    else void vscode.commands.executeCommand(action === select ? 'paradoxcode.server.select' : 'paradoxcode.workspace.showStatus');
                });
        }
    }

    private async configure(event: vscode.ConfigurationChangeEvent): Promise<void> {
        if (event.affectsConfiguration('paradoxcode.logging')) applyLogging(this.active);
        if (requiresRestart(event)) return this.restart();
        const client = this.active;
        if (!client) return;
        const settings = readLiveSettings(event);
        try {
            if (Object.keys(settings).length) await client.sendNotification('workspace/didChangeConfiguration', { settings });
            if (event.affectsConfiguration('paradoxcode.localisation.language') && this.active === client) {
                if (!this.ready) return this.restart();
                const language = vscode.workspace.getConfiguration('paradoxcode').get('localisation.language');
                await client.sendRequest('workspace/executeCommand', { command: 'pdc/reloadLocalisation', arguments: [language] });
                if (this.ready === client) this.changed.fire(this.state);
            }
        } catch (error) {
            log.warn(String(error));
            if (client === this.active) await this.restart();
        }
    }

    private async detach(): Promise<void> {
        const client = this.active;
        this.active = undefined;
        setServerClient(undefined);
        for (const item of this.subscriptions.splice(0)) item.dispose();
        if (!client) return;
        this.publish({ phase: 'stopped', problems: [] });
        try { await client.dispose(); }
        catch (error) { log.warn('Stopping pdc: ' + String(error)); }
    }

    async stop(): Promise<void> {
        this.closing = true;
        ++this.generation;
        this.supersedeStart?.();
        await this.detach();
    }
}
