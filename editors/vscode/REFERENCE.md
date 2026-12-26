# Extension reference

<!-- Generated; edit package.json / package.nls.json, then run cargo run --locked -p tools -- documentation write. -->

[Usage and troubleshooting](README.md). This view reflects VS Code's manifest defaults.

## Settings

### `paradoxcode.backgroundReindexIdleSeconds`

Minimum editor-idle time before a quiet workspace re-scan can begin.

```json
{
  "default": 15,
  "maximum": 86400,
  "minimum": 0,
  "type": "number"
}
```

### `paradoxcode.backgroundReindexIntervalMinutes`

Quiet full workspace re-scan interval in minutes. Zero disables automatic re-scans.

```json
{
  "default": 0,
  "maximum": 10080,
  "minimum": 0,
  "type": "number"
}
```

### `paradoxcode.completion.iconPreview`

Append the decoded sprite image to completion documentation when a suggestion's label names a sprite (mission `icon`, event `picture`, `.gfx` references). Sprites are resolved from the workspace mod first, then the located game installation.

```json
{
  "default": true,
  "type": "boolean"
}
```

### `paradoxcode.completion.sourceLayers`

Source layers allowed to contribute completion members. Resolution priority remains fixed.

```json
{
  "default": [
    "project",
    "dependencies",
    "vanilla"
  ],
  "items": {
    "enum": [
      "project",
      "dependencies",
      "vanilla"
    ],
    "type": "string"
  },
  "type": "array"
}
```

### `paradoxcode.debug.enable`

Debug mode: routes the server's INFO trail to the ParadoxCode Debug output and records every LSP message plus internal scheduling decisions there. Applies live without restarting the server.

```json
{
  "default": false,
  "type": "boolean"
}
```

### `paradoxcode.debug.logFile`

Mirror the debug output to this file while debug mode is on. Relative paths resolve against the first workspace folder. The file is append-only and grows without rotation; disable debug mode after reproducing.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.dependencies`

Dependency mods in order of increasing priority. Each entry accepts `{ id, path, index?, descriptor? }`. Set `index` to a persistent .pdcindex file and refresh it with **ParadoxCode: Update Index Caches**. Omit `index` for live scanning. Use `descriptor` to select an external .mod file.

```json
{
  "default": [],
  "items": {
    "properties": {
      "descriptor": {
        "markdownDescription": "Optional launcher .mod file for directory replacements. Relative paths start at the workspace root. Defaults to descriptor.mod inside the mod.",
        "type": "string"
      },
      "id": {
        "type": "string"
      },
      "index": {
        "type": "string"
      },
      "path": {
        "type": "string"
      }
    },
    "required": [
      "id",
      "path"
    ],
    "type": "object"
  },
  "type": "array"
}
```

### `paradoxcode.diagnosticIgnoreCodes`

Diagnostic codes to hide in the VS Code Problems view.

```json
{
  "default": [],
  "items": {
    "type": "string"
  },
  "type": "array"
}
```

### `paradoxcode.diagnosticIgnoreFiles`

Workspace-relative diagnostic file globs to hide, for example **/README.txt.

```json
{
  "default": [],
  "items": {
    "type": "string"
  },
  "type": "array"
}
```

### `paradoxcode.diagnosticLogging`

Write diagnostic filtering counts to the ParadoxCode output channel.

```json
{
  "default": false,
  "type": "boolean"
}
```

### `paradoxcode.diagnostics.severityOverrides`

Map diagnostic codes to effective severities. Use off to suppress a code.

```json
{
  "additionalProperties": {
    "enum": [
      "error",
      "warning",
      "info",
      "hint",
      "off"
    ],
    "type": "string"
  },
  "default": {},
  "type": "object"
}
```

### `paradoxcode.gameDirectory`

EU4 installation root containing eu4.exe. Used for mission textures and as the explicit Vanilla source during guided setup.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.hover.eventCard`

Show Preview Event on event definition and reference hovers. Open it to inspect the event beside the editor.

```json
{
  "default": true,
  "type": "boolean"
}
```

### `paradoxcode.hover.missionCard`

Show Locate in Mission Tree on mission definition and reference hovers.

```json
{
  "default": true,
  "type": "boolean"
}
```

### `paradoxcode.hover.texturePreview`

Append a decoded texture image to sprite hovers (`icon = …`, event `picture`, `.gfx` sprite definitions, and `texturefile` values). Textures are resolved from the workspace mod first, then the located game installation.

```json
{
  "default": true,
  "type": "boolean"
}
```

### `paradoxcode.ignoreDirectories`

Glob patterns for directories excluded from workspace discovery.

```json
{
  "default": [],
  "items": {
    "type": "string"
  },
  "type": "array"
}
```

### `paradoxcode.ignoreFilePatterns`

Glob patterns for files excluded from workspace discovery.

```json
{
  "default": [],
  "items": {
    "type": "string"
  },
  "type": "array"
}
```

### `paradoxcode.localisation.encodingMode`

Encoding management for localisation YML. TXT files support selection conversion from the editor context menu.

```json
{
  "default": "automatic",
  "enum": [
    "manual",
    "automatic"
  ],
  "enumDescriptions": [
    "Convert the YML editor buffer with an undoable edit. Save the document to write the result.",
    "Edit readable text and write EU4dll bytes on save."
  ],
  "type": "string"
}
```

### `paradoxcode.localisation.gameColours`

Colour text between § codes in localisation values. `adaptive` adjusts the EU4 palette for light and dark themes and respects high contrast. `game` uses the original global colours. `off` keeps theme syntax colours.

```json
{
  "default": "adaptive",
  "enum": [
    "adaptive",
    "game",
    "off"
  ],
  "scope": "resource",
  "type": "string"
}
```

### `paradoxcode.localisation.preferredLanguages`

Localisation language preference. The first entry is the target language: hover previews, mission titles, and localisation search show only its texts, and the Vanilla cache retains only it (english by default). English remains the navigation fallback; later entries are ignored.

```json
{
  "default": [],
  "items": {
    "pattern": "^[A-Za-z0-9_]+$",
    "type": "string"
  },
  "type": "array"
}
```

### `paradoxcode.localisation.transparentEncoding`

Legacy automatic encoding preference.

```json
{
  "default": false,
  "markdownDeprecationMessage": "Use paradoxcode.localisation.encodingMode.",
  "tags": [
    "experimental"
  ],
  "type": "boolean"
}
```

### `paradoxcode.modDescriptor`

Optional launcher .mod file for directory replacements. Relative paths start at the workspace root. Defaults to descriptor.mod inside the mod.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.modDirectory`

Directory of the project. Defaults to the workspace root.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.performance.profile`

Bounded workspace scanning profile controlling parser concurrency.

```json
{
  "default": "balanced",
  "enum": [
    "balanced",
    "conservative",
    "fast"
  ],
  "enumDescriptions": [
    "Use the default bounded concurrency for ordinary workspaces.",
    "Use fewer workers to reduce CPU and memory pressure.",
    "Use the maximum bounded worker count for faster scans."
  ],
  "type": "string"
}
```

### `paradoxcode.preview.chineseFontMod`

Path to the mod folder that provides the Chinese bitmap fonts (`gfx/fonts/zh-hans-16.fnt` and `zh-hans-24.fnt`, or custom `interface/core.gfx` `bitmapfont` remappings). Leave empty to auto-discover the newest matching Steam Workshop mod of the located game installation.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.preview.fontFamilies`

Font families for mission titles and event text, in priority order. Choose installed families or `Preview Latin`, `Preview Chinese` and `Preview Map`. An empty list uses the VS Code interface font.

```json
{
  "default": [
    "Preview Latin",
    "Preview Chinese"
  ],
  "items": {
    "type": "string"
  },
  "type": "array"
}
```

### `paradoxcode.preview.gameFonts`

Prefer EU4 bitmap fonts for mission titles and event text. Missing glyphs fall back to the local fonts in `paradoxcode.preview.fontFamilies`.

```json
{
  "default": false,
  "type": "boolean"
}
```

### `paradoxcode.preview.refreshMode`

Controls when GUI, mission tree and event previews refresh.

```json
{
  "default": "always",
  "enum": [
    "always",
    "onSave",
    "manual"
  ],
  "enumDescriptions": [
    "Refresh after edits with a short debounce.",
    "Refresh when a relevant document is saved.",
    "Refresh only when the preview refresh command or button is used."
  ],
  "type": "string"
}
```

### `paradoxcode.preview.showDiagnostics`

Show diagnostic counts, badges, colors, and entries in the preview.

```json
{
  "default": true,
  "type": "boolean"
}
```

### `paradoxcode.preview.showExternalPrerequisites`

Show prerequisite missions that live outside the current mission file.

```json
{
  "default": true,
  "type": "boolean"
}
```

### `paradoxcode.preview.showTextures`

Use game textures in mission tree and GUI previews.

```json
{
  "default": true,
  "type": "boolean"
}
```

### `paradoxcode.preview.zoomSensitivity`

Wheel zoom multiplier for mission tree and GUI previews.

```json
{
  "default": 1,
  "maximum": 2,
  "minimum": 0.5,
  "type": "number"
}
```

### `paradoxcode.server.installPolicy`

Controls whether the matching pdc release may be downloaded when no server is found.

```json
{
  "default": "auto",
  "enum": [
    "auto",
    "prompt",
    "never"
  ],
  "enumDescriptions": [
    "Download and checksum-verify the matching server automatically.",
    "Ask before downloading; offer install, binary selection, or output actions.",
    "Never download automatically; use serverPath, the bundled server, the cache, or PATH."
  ],
  "type": "string"
}
```

### `paradoxcode.serverInstallDirectory`

Advanced: directory for checksum-verified pdc downloads. Empty uses VS Code global storage.

```json
{
  "default": "",
  "scope": "machine",
  "type": "string"
}
```

### `paradoxcode.serverPath`

Path to the pdc server binary. When empty, ParadoxCode checks the bundled server, download cache, then PATH.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.vanilla.mode`

Controls how Vanilla symbols are sourced for this workspace.

```json
{
  "default": "auto",
  "enum": [
    "auto",
    "cacheOnly",
    "disabled"
  ],
  "enumDescriptions": [
    "Use configured caches and the normal automatic discovery/build path.",
    "Use an available cache but do not discover or build a new cache automatically.",
    "Do not load or build Vanilla symbols for this workspace."
  ],
  "type": "string"
}
```

### `paradoxcode.vanillaIndexCache`

Path to a persistent Vanilla index cache (.pdcindex). Loaded without a full rescan; refresh it with the **ParadoxCode: Update Index Caches** command.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.workspaceWideDiagnostics`

Publish diagnostics for closed files in the project during workspace validation and refreshes. Disabled by default; files opened in the editor are always validated.

```json
{
  "default": false,
  "type": "boolean"
}
```

## Commands

| Command | Title |
| --- | --- |
| `paradoxcode.showPreview` | Open Preview to the Side |
| `paradoxcode.showGuiPreview` | Open GUI Preview |
| `paradoxcode.showEventPreview` | Open Event Preview |
| `paradoxcode.refreshPreview` | Refresh Preview |
| `paradoxcode.showMissionPreview` | Open Mission Tree Preview to the Side |
| `paradoxcode.refreshMissionPreview` | Refresh Mission Tree Preview |
| `paradoxcode.openMissionIconPicker` | Open Mission Icon Picker |
| `paradoxcode.installServer` | Install or Update the ParadoxCode Server |
| `paradoxcode.selectServer` | Select ParadoxCode Server Binary |
| `paradoxcode.selectGameDirectory` | Choose EU4 Installation / Vanilla Data |
| `paradoxcode.addDependency` | Add ParadoxCode Dependency |
| `paradoxcode.removeDependency` | Remove ParadoxCode Dependency |
| `paradoxcode.openDependencySettings` | Open ParadoxCode Dependency Settings |
| `paradoxcode.updateIndexCaches` | Update Index Caches |
| `paradoxcode.reloadServer` | Reload ParadoxCode Language Server |
| `paradoxcode.exportDiagnostics` | Export Workspace Diagnostics |
| `paradoxcode.formatWorkspace` | Format Workspace Scripts |
| `paradoxcode.openOutput` | Open ParadoxCode Output |
| `paradoxcode.toggleDebug` | Toggle Debug Mode |
| `paradoxcode.openDebugOutput` | Open ParadoxCode Debug Output |
| `paradoxcode.refreshLoadedFiles` | Refresh Loaded Files |
| `paradoxcode.localisation.openDecoded` | Open in Decoded Chinese View |
| `paradoxcode.localisation.revealOriginal` | Open the Raw Transcoded File |
| `paradoxcode.localisation.peekOriginal` | Peek at the Raw Transcoded Form |
| `paradoxcode.localisation.endPeek` | Back to the Decoded View |
| `paradoxcode.localisation.encodeFile` | Encode YML Buffer for EU4dll |
| `paradoxcode.localisation.decodeFile` | Decode YML Buffer to Readable Text |
| `paradoxcode.openSearch` | Search |
| `paradoxcode.localisation.encodeSelection` | Convert Selection to Game-Encoded Text |
| `paradoxcode.localisation.decodeSelection` | Convert Selection to Readable Chinese Text |
