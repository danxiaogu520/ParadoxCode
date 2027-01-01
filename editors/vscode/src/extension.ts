import * as vscode from 'vscode';
import { FileTeeDebugChannel } from './debug';
import * as path from 'path';
import {
    Trace,
    LanguageClient,
    State,
    ServerOptions,
    LanguageClientOptions,
    RevealOutputChannelOn,
    LogMessageNotification,
} from 'vscode-languageclient/node';
import { previewKind, PreviewManager } from './preview/manager';
import { LoadedFilesProvider } from './explorer';
import { type ServerResolution, resolveServerCommand, installOptions } from './server/resolution';
import {
    EU4_LANGUAGE_ID,
    LOCALISATION_LANGUAGE_ID,
    readInitializationOptions,
    SERVER_SETTING_KEYS,
} from './settings';
import {
    PDCLOC_SCHEME,
    activateTransparentLocalisation,
    openTextDocumentForNavigation,
} from './localisation/transparent';
import { clientMiddleware, OPEN_HOVER_LOCALISATION, openHoverLocalisation } from './middleware';
import { installServerRelease } from './server/installer';
import { setServerClient } from './server/client';
import { SearchPanel } from './search';
import { activateScriptEncodingWarning } from './encoding';
import { registerModdingGuide } from './guide';
import { promptDiagnosticFix } from './diagnostics';
import { localisationColours } from './localisation/colours';
import { parsePreviewTarget } from './preview/event';
import { FOLLOWUP_COMPLETION_TRIGGER_COMMAND } from './completion';
import { addDependency, removeDependency, openDependencySettings, updateIndexCaches } from './dependencies';
import { MissionPreviewPanel } from './preview/panel';
import { MissionIconPickerPanel } from './picker/panel';

export { relativeDiagnosticPath } from './middleware';

/** Visible diagnostic trail: activation, binary resolution, server start. */
const log = vscode.window.createOutputChannel('ParadoxCode', { log: true });

/**
 * Debug trail: the server's INFO chatter, `pdc/trace` scheduling decisions, and
 * the verbose LSP protocol trace. Stays empty unless debug mode is on; the file
 * mirror behind `paradoxcode.debug.logFile` is part of the same wrapper.
 */
const debugLog = new FileTeeDebugChannel(
    vscode.window.createOutputChannel('ParadoxCode Debug', { log: true }),
    (message) => log.appendLine(message),
);

/** LSP MessageType: 1 = Error, 2 = Warning. Everything below is debug detail. */
const MESSAGE_TYPE_WARNING = 2;

/** Reads the live debug-mode switch; applies without a server restart. */
function debugModeEnabled(): boolean {
    return vscode.workspace.getConfiguration('paradoxcode')
        .get<boolean>('debug.enable', false);
}

/**
 * Resolves `paradoxcode.debug.logFile` to an absolute path. Relative paths are
 * anchored at the first workspace folder; a relative path without a workspace
 * is invalid and disables the mirror (with a one-line notice).
 */
function debugLogFilePath(): string | undefined {
    const configured = vscode.workspace.getConfiguration('paradoxcode')
        .get<string>('debug.logFile', '')
        .trim();
    if (!configured) {
        return undefined;
    }
    if (path.isAbsolute(configured)) {
        return configured;
    }
    const root = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
    if (!root) {
        log.appendLine(
            `WARNING: paradoxcode.debug.logFile "${configured}" is relative but no workspace folder is open; the debug log file mirror stays off.`,
        );
        return undefined;
    }
    return path.join(root, configured);
}

/** Last announced debug state; suppresses a startup log line when debug is off. */
let debugModeAnnounced: boolean | undefined;

/**
 * Applies the current debug settings live: the file-mirror target and the
 * protocol trace level of the running client. Never restarts the server —
 * debug mode exists to observe a live repro.
 */
function applyDebugConfiguration(): void {
    const enabled = debugModeEnabled();
    if (enabled !== debugModeAnnounced) {
        debugModeAnnounced = enabled;
        log.appendLine(`debug mode ${enabled ? 'enabled' : 'disabled'}`);
    }
    debugLog.updateTarget(enabled ? debugLogFilePath() : undefined);
    if (client) {
        client.setTrace(enabled ? Trace.Verbose : Trace.Off).catch(() => undefined);
        // vscode-languageclient never forwards $/setTrace itself, and the
        // server only sees the initialize-time `trace` parameter — so the
        // extension notifies it explicitly to gate the pdc/trace trail live.
        client
            .sendNotification('$/setTrace', { value: enabled ? 'verbose' : 'off' })
            .catch(() => undefined);
    }
}

/** Server state is deliberately compact so it works in narrow status bars. */
const statusBar = vscode.window.createStatusBarItem(
    'paradoxcode.status',
    vscode.StatusBarAlignment.Left,
    100,
);
statusBar.name = 'ParadoxCode Language Server';
statusBar.command = 'paradoxcode.openOutput';
statusBar.text = 'ParadoxCode $(debug-disconnect)';
statusBar.tooltip = vscode.l10n.t('ParadoxCode: server not running');

let client: LanguageClient | undefined;
let missingServerWarningShown = false;
let clientStartSequence = 0;
let serverReady = false;

function updatePreviewContext(document: vscode.TextDocument | undefined): void {
    const kind = previewKind(document);
    void vscode.commands.executeCommand('setContext', 'paradoxcodeMissionFile', kind === 'mission');
    void vscode.commands.executeCommand('setContext', 'paradoxcodePreviewFile', !!kind);
}

function setVanillaContext(ready: boolean): void {
    void vscode.commands.executeCommand('setContext', 'paradoxcodeVanillaReady', ready);
}

function setServerReady(ready: boolean): void {
    serverReady = ready;
    void vscode.commands.executeCommand('setContext', 'paradoxcodeServerReady', ready);
}

function handleServerReady(
    readyClient: LanguageClient,
    loadedFiles?: LoadedFilesProvider,
): void {
    const wasReady = serverReady;
    setServerReady(true);
    updateStatus(readyClient.state);
    searchPanel?.refresh();
    if (!wasReady) {
        // The main channel deliberately shows only basic output; readiness is
        // the one milestone users wait for during the first index load.
        log.appendLine('pdc ready');
    }
    if (!wasReady && readyClient.state === State.Running) {
        loadedFiles?.setClient(readyClient);
    }
}

/** Compatibility for older servers that omit vanillaReady from pdc/ready. */
function updateVanillaContext(message: string): void {
    if (/Vanilla symbols (?:are now enabled|loaded from)/i.test(message)
        || /Vanilla cache was regenerated .* loaded from/i.test(message)
        || /rebuilt from the discovered installation/i.test(message)) {
        setVanillaContext(true);
        return;
    }
    if (/continuing without Vanilla symbols/i.test(message)
        || /not a valid installation/i.test(message)
        || /(?:was|were) not found in common installation locations/i.test(message)
        || /multiple .* installations were found/i.test(message)
        || /discovery was skipped because it was already attempted/i.test(message)) {
        setVanillaContext(false);
    }
}

function showMissingServerActions(automaticInstallError?: string): void {
    if (missingServerWarningShown) {
        return;
    }
    missingServerWarningShown = true;
    const message = automaticInstallError
        ? vscode.l10n.t('The automatic ParadoxCode server installation failed: {0}', automaticInstallError)
        : vscode.l10n.t(
            'The ParadoxCode server was not found. Install it from the release cache, select a '
            + 'binary, set paradoxcode.serverPath, or add paradoxcode to PATH.',
        );
    log.appendLine(`WARNING: ${message}`);
    const installButton = vscode.l10n.t('Install server');
    const selectBinaryButton = vscode.l10n.t('Select binary');
    const openOutputButton = vscode.l10n.t('Open Output');
    void vscode.window.showWarningMessage(
        vscode.l10n.t('ParadoxCode: {0}', message),
        installButton,
        selectBinaryButton,
        openOutputButton,
    ).then((choice) => {
        if (choice === installButton) {
            void vscode.commands.executeCommand('paradoxcode.installServer');
        } else if (choice === selectBinaryButton) {
            void vscode.commands.executeCommand('paradoxcode.selectServer');
        } else if (choice === openOutputButton) {
            log.show(true);
        }
    });
}

function createClient({ command, source }: ServerResolution): LanguageClient {
    log.appendLine(`ParadoxCode server binary: ${command} (from ${source})`);
    missingServerWarningShown = false;
    const serverOptions: ServerOptions = { command };
    const clientOptions: LanguageClientOptions = {
        documentSelector: [
            { language: EU4_LANGUAGE_ID },
            { language: LOCALISATION_LANGUAGE_ID },
            // Decoded views over transcoded files: the provider syncs decoded
            // text under the pdcloc:// scheme; the server resolves these URIs
            // to the backing path (see crates/pdc/src/uri.rs).
            { scheme: PDCLOC_SCHEME, language: LOCALISATION_LANGUAGE_ID },
            { pattern: '**/common/achievements.txt' },
            { pattern: '**/common/alerts.txt' },
            { pattern: '**/common/graphicalculturetype.txt' },
            { pattern: '**/common/historial_lucky.txt' },
            { pattern: '**/common/technology.txt' },
            { pattern: '**/descriptor.mod' },
            { pattern: '**/common/advisortypes/*.txt' },
            { pattern: '**/common/ages/*.txt' },
            { pattern: '**/common/ai_army/*.txt' },
            { pattern: '**/common/ai_attitudes/*.txt' },
            { pattern: '**/common/ai_personalities/*.txt' },
            { pattern: '**/common/ancestor_personalities/*.txt' },
            { pattern: '**/common/bookmarks/*.txt' },
            { pattern: '**/common/buildings/*.txt' },
            { pattern: '**/common/cb_types/*.txt' },
            { pattern: '**/common/centers_of_trade/*.txt' },
            { pattern: '**/common/church_aspects/*.txt' },
            { pattern: '**/common/client_states/*.txt' },
            { pattern: '**/common/colonial_regions/*.txt' },
            { pattern: '**/common/countries/*.txt' },
            { pattern: '**/common/country_colors/*.txt' },
            { pattern: '**/common/country_tags/*.txt' },
            { pattern: '**/common/cultures/*.txt' },
            { pattern: '**/common/custom_country_colors/*.txt' },
            { pattern: '**/common/custom_gui/*.txt' },
            { pattern: '**/common/custom_ideas/*.txt' },
            { pattern: '**/common/decrees/*.txt' },
            { pattern: '**/common/defender_of_faith/*.txt' },
            { pattern: '**/common/defines/*.txt' },
            { pattern: '**/common/defines.lua' },
            { pattern: '**/common/defines/*.lua' },
            { pattern: '**/common/diplomatic_actions/*.txt' },
            { pattern: '**/common/disasters/*.txt' },
            { pattern: '**/common/dynasty_colors/*.txt' },
            { pattern: '**/common/estate_agendas/*.txt' },
            { pattern: '**/common/estate_crown_land/*.txt' },
            { pattern: '**/common/estate_privileges/*.txt' },
            { pattern: '**/common/estates/*.txt' },
            { pattern: '**/common/estates_preload/*.txt' },
            { pattern: '**/common/event_modifiers/*.txt' },
            { pattern: '**/common/factions/*.txt' },
            { pattern: '**/common/federation_advancements/*.txt' },
            { pattern: '**/common/fervor/*.txt' },
            { pattern: '**/common/fetishist_cults/*.txt' },
            { pattern: '**/common/flagship_modifications/*.txt' },
            { pattern: '**/common/golden_bulls/*.txt' },
            { pattern: '**/common/government_mechanics/*.txt' },
            { pattern: '**/common/government_names/*.txt' },
            { pattern: '**/common/government_ranks/*.txt' },
            { pattern: '**/common/government_reforms/*.txt' },
            { pattern: '**/common/governments/*.txt' },
            { pattern: '**/common/great_projects/*.txt' },
            { pattern: '**/common/hegemons/*.txt' },
            { pattern: '**/common/holy_orders/*.txt' },
            { pattern: '**/common/ideas/*.txt' },
            { pattern: '**/common/imperial_incidents/*.txt' },
            { pattern: '**/common/imperial_reforms/*.txt' },
            { pattern: '**/common/incidents/*.txt' },
            { pattern: '**/common/institutions/*.txt' },
            { pattern: '**/common/insults/*.txt' },
            { pattern: '**/common/isolationism/*.txt' },
            { pattern: '**/common/leader_personalities/*.txt' },
            { pattern: '**/common/mercenary_companies/*.txt' },
            { pattern: '**/common/natives/*.txt' },
            { pattern: '**/common/naval_doctrines/*.txt' },
            { pattern: '**/common/new_diplomatic_actions/*.txt' },
            { pattern: '**/common/on_actions/*.txt' },
            { pattern: '**/common/opinion_modifiers/*.txt' },
            { pattern: '**/common/parliament_bribes/*.txt' },
            { pattern: '**/common/parliament_issues/*.txt' },
            { pattern: '**/common/peace_treaties/*.txt' },
            { pattern: '**/common/personal_deities/*.txt' },
            { pattern: '**/common/policies/*.txt' },
            { pattern: '**/common/powerprojection/*.txt' },
            { pattern: '**/common/prices/*.txt' },
            { pattern: '**/common/professionalism/*.txt' },
            { pattern: '**/common/province_names/*.txt' },
            { pattern: '**/common/province_triggered_modifiers/*.txt' },
            { pattern: '**/common/rebel_types/*.txt' },
            { pattern: '**/common/region_colors/*.txt' },
            { pattern: '**/common/religions/*.txt' },
            { pattern: '**/common/religious_conversions/*.txt' },
            { pattern: '**/common/religious_reforms/*.txt' },
            { pattern: '**/common/revolt_triggers/*.txt' },
            { pattern: '**/common/revolution/*.txt' },
            { pattern: '**/common/ruler_personalities/*.txt' },
            { pattern: '**/common/scripted_effects/*.txt' },
            { pattern: '**/common/scripted_functions/*.txt' },
            { pattern: '**/common/scripted_triggers/*.txt' },
            { pattern: '**/common/state_edicts/*.txt' },
            { pattern: '**/common/static_modifiers/*.txt' },
            { pattern: '**/common/subject_type_upgrades/*.txt' },
            { pattern: '**/common/subject_types/*.txt' },
            { pattern: '**/common/technologies/*.txt' },
            { pattern: '**/common/timed_modifiers/*.txt' },
            { pattern: '**/common/trade_companies/*.txt' },
            { pattern: '**/common/tradecompany_investments/*.txt' },
            { pattern: '**/common/tradegoods/*.txt' },
            { pattern: '**/common/tradenodes/*.txt' },
            { pattern: '**/common/trading_policies/*.txt' },
            { pattern: '**/common/triggered_modifiers/*.txt' },
            { pattern: '**/common/units/*.txt' },
            { pattern: '**/common/units_display/*.txt' },
            { pattern: '**/common/wargoal_types/*.txt' },
            { pattern: '**/customizable_localization/*.txt' },
            { pattern: '**/decisions/*.txt' },
            { pattern: '**/events/**/*.txt' },
            { pattern: '**/hints/*.txt' },
            { pattern: '**/history/advisors/*.txt' },
            { pattern: '**/history/countries/*.txt' },
            { pattern: '**/history/diplomacy/*.txt' },
            { pattern: '**/history/provinces/*.txt' },
            { pattern: '**/history/wars/*.txt' },
            { pattern: '**/map/ambient_object.txt' },
            { pattern: '**/map/area.txt' },
            { pattern: '**/map/climate.txt' },
            { pattern: '**/map/continent.txt' },
            { pattern: '**/map/default.map' },
            { pattern: '**/map/lakes/00_lakes.txt' },
            { pattern: '**/map/positions.txt' },
            { pattern: '**/map/provincegroup.txt' },
            { pattern: '**/map/random/RNWScenarios.txt' },
            { pattern: '**/map/random/RandomLakeNames.txt' },
            { pattern: '**/map/random/RandomLandNames.txt' },
            { pattern: '**/map/random/RandomSeaNames.txt' },
            { pattern: '**/map/random/tweaks.lua' },
            { pattern: '**/map/region.txt' },
            { pattern: '**/map/seasons.txt' },
            { pattern: '**/map/superregion.txt' },
            { pattern: '**/map/terrain.txt' },
            { pattern: '**/map/trade_winds.txt' },
            { pattern: '**/music/**/*.asset' },
            { pattern: '**/music/*.txt' },
            { pattern: '**/missions/*.txt' },
            { pattern: '**/sound/**/*.asset' },
            { pattern: '**/sound/*.txt' },
            { pattern: '**/sound/amb/*.txt' },
            { pattern: '**/sound/battle/*.txt' },
            { pattern: '**/sound/battle/naval/*.txt' },
            { pattern: '**/tutorial/*.txt' },
            { pattern: '**/gfx/**/*.asset' },
            { pattern: '**/gfx/*.txt' },
            { pattern: '**/gfx/combat_result/*.txt' },
            { pattern: '**/gfx/sprite_packs/*.txt' },
            { pattern: '**/gfx/sprite_packs_order/*.txt' },
            { pattern: '**/interface/*.txt' },
            { pattern: '**/interface/**/*.gui' },
            { pattern: '**/interface/**/*.gfx' },
            { pattern: '**/interface/government_mechanics/*.txt' },
            { pattern: '**/interface/state_view/*.txt' },
            { pattern: '**/localisation/**/*' },
        ],
        // Only diagnostic rules use a live, flat-key notification. A namespaced
        // synchronize.configurationSection would not match the server settings.
        initializationOptions: readInitializationOptions(),
        // The client writes server stderr and its own diagnostics into the main
        // channel so users have exactly one basic-output channel to watch.
        outputChannel: log,
        traceOutputChannel: debugLog,
        revealOutputChannelOn: RevealOutputChannelOn.Error,
        middleware: clientMiddleware(() => languageClient, () => client, log),
    };
    const languageClient = new LanguageClient(
        'paradoxcode',
        'ParadoxCode Language Server',
        serverOptions,
        clientOptions,
    );
    if (debugModeEnabled()) {
        // Setting the trace before start makes the initialize request itself
        // carry `trace: "verbose"` and attaches the protocol tracer from the
        // first frame; a later enable goes through `applyDebugConfiguration`.
        languageClient.setTrace(Trace.Verbose).catch(() => undefined);
    }
    return languageClient;
}

function updateStatus(state: State): void {
    switch (state) {
        case State.Running:
            statusBar.text = serverReady
                ? 'ParadoxCode $(check)'
                : 'ParadoxCode $(sync~spin)';
            statusBar.tooltip = serverReady
                ? vscode.l10n.t('ParadoxCode: pdc ready (click to open output)')
                : vscode.l10n.t('ParadoxCode: pdc running; indexes are loading…');
            void vscode.commands.executeCommand('setContext', 'paradoxcodeServerRunning', true);
            break;
        case State.Starting:
            statusBar.text = 'ParadoxCode $(sync~spin)';
            statusBar.tooltip = vscode.l10n.t('ParadoxCode: pdc starting…');
            void vscode.commands.executeCommand('setContext', 'paradoxcodeServerRunning', false);
            break;
        default:
            statusBar.text = 'ParadoxCode $(debug-disconnect)';
            statusBar.tooltip = vscode.l10n.t('ParadoxCode: pdc not running (click to open output)');
            void vscode.commands.executeCommand('setContext', 'paradoxcodeServerRunning', false);
    }
}

async function resolveOrInstallServer(context: vscode.ExtensionContext): Promise<ServerResolution | undefined> {
    const resolution = resolveServerCommand(context);
    if (!resolution.missingOnPath) {
        return resolution;
    }

    // Marketplace installs should work without asking users to understand or install a language
    // server. Development/Test extension hosts keep the old explicit behavior so local tests do
    // not unexpectedly download release binaries.
    if (context.extensionMode !== vscode.ExtensionMode.Production) {
        showMissingServerActions();
        return undefined;
    }

    const installPolicy = vscode.workspace
        .getConfiguration('paradoxcode')
        .get<'auto' | 'prompt' | 'never'>('server.installPolicy', 'auto');
    if (installPolicy !== 'auto') {
        showMissingServerActions();
        return undefined;
    }

    const options = installOptions(context);
    log.appendLine(`pdc was not found; installing the matching ${options.version} release automatically`);
    statusBar.text = 'ParadoxCode $(cloud-download~spin)';
    statusBar.tooltip = vscode.l10n.t('ParadoxCode: installing the language server…');
    try {
        const binary = await vscode.window.withProgress(
            {
                location: vscode.ProgressLocation.Window,
                title: vscode.l10n.t('ParadoxCode: preparing language support'),
                cancellable: false,
            },
            (progress) => installServerRelease(context, options, progress),
        );
        log.appendLine(`pdc ${options.version} installed and verified: ${binary}`);
        return {
            command: binary,
            source: 'automatic checksum-verified ParadoxCode installation',
            missingOnPath: false,
        };
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        log.appendLine(`ERROR installing pdc automatically: ${message}`);
        updateStatus(State.Stopped);
        showMissingServerActions(message);
        return undefined;
    }
}

function completionDocumentUri(argument: unknown): string | undefined {
    if (!argument || typeof argument !== 'object' || !('uri' in argument)) {
        return undefined;
    }
    const uri = (argument as { uri?: unknown }).uri;
    return typeof uri === 'string' ? uri : undefined;
}

/**
 * Requests a follow-up list after an assignment or block inserted by a completion has reached the
 * editor document. The timer yields once so the language client's didChange notification is sent
 * before the follow-up completion request observes the new text.
 */
function triggerFollowupCompletion(argument?: unknown): void {
    const expectedUri = completionDocumentUri(argument);
    setTimeout(() => {
        const editor = vscode.window.activeTextEditor;
        if (!editor || (expectedUri && editor.document.uri.toString() !== expectedUri)) {
            return;
        }
        void vscode.commands.executeCommand('editor.action.triggerSuggest');
    }, 0);
}

async function startClient(context: vscode.ExtensionContext, loadedFiles?: LoadedFilesProvider, previews?: PreviewManager): Promise<void> {
    const sequence = ++clientStartSequence;
    setServerReady(false);
    setVanillaContext(false);
    try {
        const resolution = await resolveOrInstallServer(context);
        if (!resolution || sequence !== clientStartSequence) {
            return;
        }
        client = createClient(resolution);
        const currentClient = client;
        // Publish the fresh instance before start() resolves so editor requests can wait
        // for a Running client without capturing an instance from before a restart.
        setServerClient(currentClient, resolution.command);
        currentClient.onDidChangeState((event) => {
            if (client !== currentClient) {
                return;
            }
            updateStatus(event.newState);
            if (event.newState !== State.Running) {
                setServerReady(false);
                loadedFiles?.setClient(undefined);
            } else if (serverReady) {
                loadedFiles?.setClient(currentClient);
            }
        });
        currentClient.onNotification(LogMessageNotification.type, (params) => {
            if (client !== currentClient) {
                return;
            }
            // Errors and warnings are basic output; the INFO/LOG trail (index
            // phases, quiet scans, worker reports) belongs to the debug
            // channel. The Vanilla walkthrough also reacts to INFO messages.
            if (params.type <= MESSAGE_TYPE_WARNING) {
                log.appendLine(`[pdc] ${params.message}`);
            } else if (debugModeEnabled()) {
                // Leveled (not appendLine) so every debug line carries a
                // timestamp, aligning with the timestamped protocol trace.
                debugLog.info(`[pdc] ${params.message}`);
            }
            updateVanillaContext(params.message);
        });
        currentClient.onNotification('pdc/trace', (params: unknown) => {
            if (client !== currentClient) {
                return;
            }
            const message = (params as { message?: unknown } | undefined)?.message;
            if (debugModeEnabled() && typeof message === 'string') {
                debugLog.info(`[trace] ${message}`);
            }
        });
        currentClient.onNotification('pdc/ready', (params: unknown) => {
            if (client !== currentClient) {
                return;
            }
            const vanillaReady = (params as { vanillaReady?: unknown } | undefined)?.vanillaReady;
            if (typeof vanillaReady === 'boolean') {
                setVanillaContext(vanillaReady);
            }
            handleServerReady(currentClient, loadedFiles);
            void previews?.refresh();
        });
        updateStatus(currentClient.state);
        currentClient.start();
        log.appendLine('language server client started');
        debugLog.markSession(`binary ${resolution.command}`);
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        log.appendLine(`ERROR: ${message}`);
        void vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode: {0}', message));
    }
}

async function stopClient(loadedFiles?: LoadedFilesProvider): Promise<void> {
    clientStartSequence += 1;
    setServerReady(false);
    loadedFiles?.setClient(undefined);
    if (client) {
        const previous = client;
        client = undefined;
        setServerClient(undefined);
        updateStatus(State.Stopped);
        log.appendLine('language server client stopped');
        try {
            await previous.stop();
        } catch (error) {
            const message = error instanceof Error ? error.message : String(error);
            log.appendLine(`WARNING stopping pdc: ${message}`);
        }
    }
}

/**
 * Flips `paradoxcode.debug.enable` in user- or workspace scope. The resulting
 * configuration change drives `applyDebugConfiguration`; no restart happens.
 */
async function toggleDebugMode(): Promise<void> {
    const config = vscode.workspace.getConfiguration('paradoxcode');
    const enabled = config.get<boolean>('debug.enable', false);
    const target = vscode.workspace.workspaceFolders
        ? vscode.ConfigurationTarget.Workspace
        : vscode.ConfigurationTarget.Global;
    await config.update('debug.enable', !enabled, target);
    if (!enabled) {
        const openDebugButton = vscode.l10n.t('Open Debug Output');
        void vscode.window.showInformationMessage(
            vscode.l10n.t(
                'ParadoxCode: debug mode enabled. Reproduce the issue, then share the "ParadoxCode Debug" output.',
            ),
            openDebugButton,
        ).then((choice) => {
            if (choice === openDebugButton) {
                debugLog.show(true);
            }
        });
    }
}

async function chooseServerPath(): Promise<void> {
    const selected = await vscode.window.showOpenDialog({
        canSelectFiles: true,
        canSelectFolders: false,
        canSelectMany: false,
        openLabel: vscode.l10n.t('Use pdc'),
        filters: process.platform === 'win32'
            ? { [vscode.l10n.t('Executable')]: ['exe', 'com', 'cmd', 'bat'] }
            : undefined,
    });
    if (!selected?.[0]) {
        return;
    }
    const target = vscode.workspace.workspaceFolders
        ? vscode.ConfigurationTarget.Workspace
        : vscode.ConfigurationTarget.Global;
    await vscode.workspace.getConfiguration('paradoxcode').update(
        'serverPath',
        selected[0].fsPath,
        target,
    );
    void vscode.window.showInformationMessage(vscode.l10n.t('ParadoxCode: using {0}', selected[0].fsPath));
}

async function chooseGameDirectory(): Promise<void> {
    const selected = await vscode.window.showOpenDialog({
        canSelectFiles: false,
        canSelectFolders: true,
        canSelectMany: false,
        openLabel: vscode.l10n.t('Use EU4 installation for Vanilla data'),
    });
    if (!selected?.[0]) {
        return;
    }
    const target = vscode.workspace.workspaceFolders
        ? vscode.ConfigurationTarget.Workspace
        : vscode.ConfigurationTarget.Global;
    await vscode.workspace.getConfiguration('paradoxcode').update(
        'gameDirectory',
        selected[0].fsPath,
        target,
    );
    setVanillaContext(false);
    void vscode.window.showInformationMessage(
        vscode.l10n.t(
            'ParadoxCode: EU4 installation selected. The language server will validate it and build Vanilla data in the background.',
        ),
    );
}

async function exportDiagnostics(): Promise<void> {
    if (!client) {
        void vscode.window.showWarningMessage(vscode.l10n.t('ParadoxCode: the language server is not running.'));
        return;
    }
    try {
        const report = await client.sendRequest<unknown>('pdc/workspaceDiagnostics', {
            offset: 0,
            limit: 128,
        });
        const target = await vscode.window.showSaveDialog({
            saveLabel: vscode.l10n.t('Export Diagnostics'),
            filters: { JSON: ['json'] },
            defaultUri: vscode.Uri.file('paradoxcode-diagnostics.json'),
        });
        if (target) {
            await vscode.workspace.fs.writeFile(target, Buffer.from(JSON.stringify(report, null, 2), 'utf8'));
        }
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        void vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode: could not export diagnostics: {0}', message));
    }
}

interface WorkspaceFormatSummary {
    totalFiles: number;
    formattedFiles: number;
    unchangedFiles: number;
    skippedUnsafeFiles: number;
    skippedLegacyEncodingFiles: number;
    failedFiles: number;
}

async function formatWorkspace(): Promise<void> {
    if (!client) {
        void vscode.window.showWarningMessage(vscode.l10n.t('ParadoxCode: the language server is not running.'));
        return;
    }
    // Saving first closes the gap between dirty editor buffers and disk: the
    // server rewrites the files on disk, and VSCode reloads clean open
    // documents from disk once those files change.
    await vscode.commands.executeCommand('workbench.action.files.saveAll', false);
    try {
        const summary = await client.sendRequest<WorkspaceFormatSummary>('workspace/executeCommand', {
            command: 'pdc/formatWorkspace',
            arguments: [],
        });
        const skipped = summary.skippedUnsafeFiles + summary.skippedLegacyEncodingFiles;
        const parts = [
            vscode.l10n.t('{0} formatted', summary.formattedFiles),
            vscode.l10n.t('{0} already canonical', summary.unchangedFiles),
        ];
        if (skipped > 0) {
            parts.push(vscode.l10n.t('{0} skipped', skipped));
        }
        if (summary.failedFiles > 0) {
            parts.push(vscode.l10n.t('{0} failed', summary.failedFiles));
        }
        void vscode.window.showInformationMessage(
            vscode.l10n.t(
                'ParadoxCode: workspace formatting finished ({0} script files): {1}.',
                summary.totalFiles,
                parts.join(', '),
            ),
        );
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        void vscode.window.showErrorMessage(vscode.l10n.t('ParadoxCode: workspace formatting failed: {0}', message));
    }
}

async function installServer(context: vscode.ExtensionContext): Promise<boolean> {
    const options = installOptions(context);
    try {
        const binary = await vscode.window.withProgress(
            {
                location: vscode.ProgressLocation.Notification,
                title: vscode.l10n.t('ParadoxCode: installing pdc'),
                cancellable: false,
            },
            (progress) => installServerRelease(context, options, progress),
        );
        log.appendLine(`pdc ${options.version} installed and verified: ${binary}`);
        void vscode.window.showInformationMessage(vscode.l10n.t('ParadoxCode: pdc {0} is ready.', options.version));
        return true;
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        log.appendLine(`ERROR installing pdc: ${message}`);
        const releasesButton = vscode.l10n.t('Open Releases');
        const openOutputButton = vscode.l10n.t('Open Output');
        const choice = await vscode.window.showErrorMessage(
            vscode.l10n.t('ParadoxCode could not install pdc: {0}', message),
            releasesButton,
            openOutputButton,
        );
        if (choice === releasesButton) {
            await vscode.env.openExternal(vscode.Uri.parse(`https://github.com/${options.repository}/releases`));
        } else if (choice === openOutputButton) {
            log.show(true);
        }
        return false;
    }
}

let loadedFilesProvider: LoadedFilesProvider;
let searchPanel: SearchPanel | undefined;

export function activate(context: vscode.ExtensionContext): void {
    const root = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? 'none';
    log.appendLine(`ParadoxCode extension activated (workspace root: ${root})`);
    setVanillaContext(false);
    // `debugLog.dispose` also disposes the wrapped raw channel.
    context.subscriptions.push(log, statusBar, debugLog);
    statusBar.show();
    applyDebugConfiguration();

    loadedFilesProvider = new LoadedFilesProvider();
    context.subscriptions.push(loadedFilesProvider);

    // Transparent localisation (pdcloc:// decoded views) is independent of the
    // language server lifecycle: register it up front so a pdcloc editor can
    // be restored from a previous session even while pdc is still starting.
    void activateTransparentLocalisation(context, log);
    activateScriptEncodingWarning(context);
    registerModdingGuide(context);
    context.subscriptions.push(localisationColours(vscode));

    const previews = new PreviewManager(context.extensionUri, () => client);
    let restartTask = Promise.resolve();
    const restart = () => {
        restartTask = restartTask
            .catch((error: unknown) => {
                const message = error instanceof Error ? error.message : String(error);
                log.appendLine(`WARNING previous pdc restart failed: ${message}`);
            })
            .then(async () => {
                await stopClient(loadedFilesProvider);
                await startClient(context, loadedFilesProvider, previews);
                await previews.refresh();
            });
    };

    context.subscriptions.push(previews,
        vscode.commands.registerCommand('paradoxcode.showPreview', () => previews.show()),
        vscode.commands.registerCommand('paradoxcode.showGuiPreview', () => previews.show('gui')),
        vscode.commands.registerCommand('paradoxcode.showEventPreview', () => previews.show('event')),
        vscode.commands.registerCommand('paradoxcode.refreshPreview', () => previews.refresh()),
        vscode.commands.registerCommand(OPEN_HOVER_LOCALISATION, openHoverLocalisation),
        vscode.commands.registerCommand('paradoxcode.previewEvent', async (value: unknown) => {
            const target = parsePreviewTarget(value);
            if (target?.kind === 'event') await previews.show('event', target);
        }),
        vscode.commands.registerCommand('paradoxcode.locateMission', async (value: unknown) => {
            const target = parsePreviewTarget(value);
            if (target?.kind !== 'mission') return;
            const document = await openTextDocumentForNavigation(vscode.Uri.parse(target.location.uri), { preview: true, preserveFocus: false });
            await vscode.window.showTextDocument(document, { preview: true, preserveFocus: false });
            await previews.show('mission', target);
        }),
    );
    searchPanel = new SearchPanel(context.extensionUri, () => client, () => serverReady);
    context.subscriptions.push(
        searchPanel,
        vscode.commands.registerCommand('paradoxcode.openSearch', () => searchPanel?.show()),
        vscode.commands.registerCommand('paradoxcode.showMissionPreview', () => previews.show('mission')),
        vscode.commands.registerCommand(FOLLOWUP_COMPLETION_TRIGGER_COMMAND, triggerFollowupCompletion),
        vscode.commands.registerCommand('paradoxcode.openOutput', () => log.show(true)),
        vscode.commands.registerCommand('paradoxcode.toggleDebug', () => toggleDebugMode()),
        vscode.commands.registerCommand('paradoxcode.openDebugOutput', () => debugLog.show(true)),
        vscode.commands.registerCommand('paradoxcode.selectServer', () => chooseServerPath()),
        vscode.commands.registerCommand('paradoxcode.installServer', async () => {
            if (await installServer(context)) {
                restart();
            }
        }),
        vscode.commands.registerCommand('paradoxcode.selectGameDirectory', () => chooseGameDirectory()),
        vscode.commands.registerCommand('paradoxcode.addDependency', () => addDependency()),
        vscode.commands.registerCommand('paradoxcode.removeDependency', () => removeDependency()),
        vscode.commands.registerCommand(
            'paradoxcode.openDependencySettings',
            () => openDependencySettings(),
        ),
        vscode.commands.registerCommand('paradoxcode.reloadServer', restart),
        vscode.commands.registerCommand('paradoxcode.updateIndexCaches', () => updateIndexCaches(restart)),
        vscode.commands.registerCommand('paradoxcode.promptDiagnosticFix', promptDiagnosticFix),
        vscode.commands.registerCommand('paradoxcode.fixAllSafeProblems', () =>
            vscode.commands.executeCommand('editor.action.codeAction', {
                kind: 'source.fixAll.paradoxcode', apply: 'ifSingle',
            })),
        vscode.commands.registerCommand('paradoxcode.exportDiagnostics', () => exportDiagnostics()),
        vscode.commands.registerCommand('paradoxcode.formatWorkspace', () => formatWorkspace()),
        vscode.commands.registerCommand('paradoxcode.refreshLoadedFiles', () => loadedFilesProvider.refresh()),
        vscode.commands.registerCommand('paradoxcode.refreshMissionPreview', () => MissionPreviewPanel.refresh(client)),
        vscode.commands.registerCommand('paradoxcode.openMissionIconPicker', () => {
            void MissionIconPickerPanel.show(context.extensionUri);
        }),
        { dispose: () => MissionIconPickerPanel.dispose() },
    );

    updatePreviewContext(vscode.window.activeTextEditor?.document);
    context.subscriptions.push(
        vscode.window.onDidChangeActiveTextEditor(editor => updatePreviewContext(editor?.document)),
        vscode.workspace.onDidChangeWorkspaceFolders(() => restart()),
        vscode.workspace.onDidChangeConfiguration((event) => {
            if (SERVER_SETTING_KEYS.some((key) => event.affectsConfiguration(`paradoxcode.${key}`))) {
                restart();
                return;
            }
            if (event.affectsConfiguration('paradoxcode.diagnostics.rules') && client) {
                const diagnosticRules = vscode.workspace.getConfiguration('paradoxcode').get('diagnostics.rules', {});
                void client.sendNotification('workspace/didChangeConfiguration', { settings: { diagnosticRules } })
                    .catch(error => log.appendLine(`Failed to update diagnostic rules: ${error}`));
            }
            if (event.affectsConfiguration('paradoxcode.debug')) {
                // Debug mode and its file mirror are applied live; restarting
                // the server would destroy the repro state being observed.
                applyDebugConfiguration();
            } else if (event.affectsConfiguration('paradoxcode.preview')) {
                void previews.refresh();
            }
        }),
    );

    void startClient(context, loadedFilesProvider, previews).then(() => previews.refresh());
}

export function deactivate(): Promise<void> {
    MissionPreviewPanel.dispose();
    MissionIconPickerPanel.dispose();
    statusBar.hide();
    return stopClient(loadedFilesProvider);
}
