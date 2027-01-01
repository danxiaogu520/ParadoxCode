# Upgrading ParadoxCode settings and shortcuts

Open each project once during the transition release. The extension copies explicit values
at their original scope before the language server starts. It preserves existing new keys
and retries failed writes on activation. Old keys stay in place for rollback. They no longer
control the extension. Index files and Mod sources do not need conversion.

In a multi-root window, VS Code stores window settings in the `.code-workspace` file.
The migration leaves folder-specific copies of those settings untouched. Open a folder
on its own once to migrate its `.vscode/settings.json`. A machine setting such as
`server.installDirectory` migrates only at user scope.

All IDs below omit the `paradoxcode.` prefix.

## Settings copied without changing the value

| Previous setting | New setting |
| --- | --- |
| `serverPath` | `server.path` |
| `serverInstallDirectory` | `server.installDirectory` |
| `modDirectory` | `workspace.modDirectory` |
| `modDescriptor` | `workspace.modDescriptor` |
| `dependencies` | `workspace.dependencies` |
| `gameDirectory` | `game.directory` |
| `vanillaIndexCache` | `vanilla.indexPath` |
| `ignoreDirectories` | `workspace.excludeDirectories` |
| `ignoreFilePatterns` | `workspace.excludeFiles` |
| `diagnosticIgnoreFiles` | `diagnostics.excludeFiles` |
| `performance.profile` | `indexing.profile` |
| `backgroundReindexIntervalMinutes` | `indexing.reindexIntervalMinutes` |
| `backgroundReindexIdleSeconds` | `indexing.reindexIdleSeconds` |
| `debug.logFile` | `logging.file` |

## Settings with new values

| Previous setting | New setting | Conversion |
| --- | --- | --- |
| `workspaceWideDiagnostics` | `diagnostics.scope` | true → workspace, false → openFiles |
| `localisation.preferredLanguages` | `localisation.language` | First language, or english if empty |
| `debug.enable`, `diagnosticLogging` | `logging.level` | trace for debug mode, debug for counts, otherwise info |
| `localisation.transparentEncoding` | `localisation.encodingMode` | true → automatic, false → manual. An old autoOpen opt-out selects manual. |

## Custom shortcuts

Edit your own `keybindings.json` or macros. The extension leaves these files untouched.
To select a specific preview, pass `"args": { "kind": "mission" }` to
`paradoxcode.preview.open`. Other kinds are `event` and `gui`. Without arguments it follows the editor.
`localisation.openDecoded` keeps its ID. Escape still calls `localisation.endPeek` to
return to the decoded view. This command remains available to existing keybindings
and is hidden from the Command Palette.

| Previous command | New command |
| --- | --- |
| `addDependency` | `workspace.manageDependencies` |
| `exportDiagnostics` | `diagnostics.export` |
| `fixAllSafeProblems` | `diagnostics.fixAll` |
| `formatWorkspace` | `workspace.format` |
| `installServer` | `server.install` |
| `localisation.decodeFile` | `localisation.decode` |
| `localisation.encodeFile` | `localisation.encode` |
| `localisation.peekOriginal` | `localisation.toggleOriginal` |
| `localisation.revealOriginal` | `localisation.openOriginal` |
| `openDebugOutput` | `logging.open` |
| `openDependencySettings` | `workspace.manageDependencies` |
| `openMissionIconPicker` | `preview.pickMissionIcon` |
| `openModdingGuide` | `guide.search` |
| `openOutput` | `logging.open` |
| `openSearch` | `workspace.search` |
| `refreshLoadedFiles` | `workspace.refreshLoadedFiles` |
| `refreshMissionPreview` | `preview.refresh` |
| `refreshPreview` | `preview.refresh` |
| `reloadServer` | `server.restart` |
| `removeDependency` | `workspace.manageDependencies` |
| `selectGameDirectory` | `game.selectDirectory` |
| `selectServer` | `server.select` |
| `showEventPreview` | `preview.open` |
| `showGuiPreview` | `preview.open` |
| `showMissionPreview` | `preview.open` |
| `showPreview` | `preview.open` |
| `toggleDebug` | `logging.setLevel` |
| `updateIndexCaches` | `indexing.refresh` |
