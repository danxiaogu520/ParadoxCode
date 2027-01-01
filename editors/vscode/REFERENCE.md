# Extension reference

<!-- Generated; edit package.json / package.nls.json, then run cargo run --locked -p tools -- documentation write. -->

[Usage and troubleshooting](README.md). This view reflects VS Code's manifest defaults.

## Settings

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

### `paradoxcode.diagnostics.excludeFiles`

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

### `paradoxcode.diagnostics.rules`

Set an exact diagnostic code or a category such as `scope.*` or `eu4.mission.*` to `error`, `warning`, `info`, `hint` or `off`. The most specific match wins.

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

### `paradoxcode.diagnostics.scope`

Publish diagnostics for open files, the entire project, or neither. Explicit workspace validation remains available.

```json
{
  "default": "openFiles",
  "enum": [
    "off",
    "openFiles",
    "workspace"
  ],
  "type": "string"
}
```

### `paradoxcode.game.directory`

EU4 installation root containing eu4.exe. Used for mission textures and as the explicit Vanilla source during guided setup.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.hover.enabled`

Show ParadoxCode hovers.

```json
{
  "default": true,
  "type": "boolean"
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

### `paradoxcode.indexing.maxWorkers`

Maximum parsing workers. Zero uses the indexing profile.

```json
{
  "default": 0,
  "maximum": 32,
  "minimum": 0,
  "type": "integer"
}
```

### `paradoxcode.indexing.profile`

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

### `paradoxcode.indexing.reindexIdleSeconds`

Minimum editor-idle time before a quiet workspace re-scan can begin.

```json
{
  "default": 15,
  "maximum": 86400,
  "minimum": 0,
  "type": "integer"
}
```

### `paradoxcode.indexing.reindexIntervalMinutes`

Quiet full workspace re-scan interval in minutes. Zero disables automatic re-scans.

```json
{
  "default": 0,
  "maximum": 10080,
  "minimum": 0,
  "type": "integer"
}
```

### `paradoxcode.localisation.encodingMode`

Encoding management for localisation YML.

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

### `paradoxcode.localisation.language`

Game text language for previews, search and hovers. English remains the navigation fallback.

```json
{
  "default": "english",
  "pattern": "^[a-zA-Z0-9_]+$",
  "type": "string"
}
```

### `paradoxcode.logging.file`

Mirror debug or trace logs to this file. Relative paths start at the first workspace folder. Logs are appended without rotation.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.logging.level`

Debug includes diagnostic counts. Trace also records LSP messages, which can contain file contents.

```json
{
  "default": "info",
  "enum": [
    "off",
    "error",
    "warn",
    "info",
    "debug",
    "trace"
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

### `paradoxcode.preview.refreshDelayMs`

Wait this many milliseconds after a change before refreshing previews.

```json
{
  "default": 300,
  "maximum": 10000,
  "minimum": 0,
  "type": "integer"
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

### `paradoxcode.server.installDirectory`

Advanced: directory for checksum-verified pdc downloads. Empty uses VS Code global storage.

```json
{
  "default": "",
  "scope": "machine",
  "type": "string"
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
    "Offer to install the matching release, select a binary or open workspace status.",
    "Skip automatic downloads and install prompts. Use server.path, the bundled server, the verified cache or PATH."
  ],
  "type": "string"
}
```

### `paradoxcode.server.path`

Path to the pdc server binary. When empty, ParadoxCode checks the bundled server, download cache, then PATH.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.vanilla.indexPath`

Path to a persistent Vanilla index cache (.pdcindex). Loaded without a full rescan; refresh it with the **ParadoxCode: Refresh Indexes** command.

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

### `paradoxcode.workspace.dependencies`

Dependency mods in order of increasing priority. Each entry accepts `{ id, path, index?, descriptor? }`. Set `index` to a persistent .pdcindex file and refresh it with **ParadoxCode: Refresh Indexes**. Omit `index` for live scanning. Use `descriptor` to select an external .mod file.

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

### `paradoxcode.workspace.excludeDirectories`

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

### `paradoxcode.workspace.excludeFiles`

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

### `paradoxcode.workspace.modDescriptor`

Optional launcher .mod file for directory replacements. Relative paths start at the workspace root. Defaults to descriptor.mod inside the mod.

```json
{
  "default": "",
  "type": "string"
}
```

### `paradoxcode.workspace.modDirectory`

Directory of the project. Defaults to the workspace root.

```json
{
  "default": "",
  "type": "string"
}
```

## Commands

| Command | Title |
| --- | --- |
| `paradoxcode.preview.open` | Open Preview to the Side |
| `paradoxcode.preview.refresh` | Refresh Preview |
| `paradoxcode.preview.pickMissionIcon` | Choose Mission Icon |
| `paradoxcode.workspace.search` | Search |
| `paradoxcode.workspace.manageDependencies` | Manage Dependencies |
| `paradoxcode.workspace.format` | Format Workspace Scripts |
| `paradoxcode.workspace.showStatus` | Show Workspace Status |
| `paradoxcode.game.selectDirectory` | Choose EU4 Installation |
| `paradoxcode.indexing.refresh` | Refresh Indexes |
| `paradoxcode.indexing.rebuild` | Rebuild Indexes |
| `paradoxcode.diagnostics.fixAll` | Fix All Safe Problems in Current File |
| `paradoxcode.diagnostics.export` | Export Workspace Diagnostics |
| `paradoxcode.diagnostics.validateWorkspace` | Validate Workspace |
| `paradoxcode.guide.search` | Search the EU4 Modding Guide (Chinese) |
| `paradoxcode.localisation.openDecoded` | Open Decoded View |
| `paradoxcode.localisation.openOriginal` | Open Original File |
| `paradoxcode.localisation.toggleOriginal` | Toggle Original Encoding View |
| `paradoxcode.localisation.encode` | Encode for EU4dll |
| `paradoxcode.localisation.decode` | Decode to Readable Text |
| `paradoxcode.localisation.selectLanguage` | Select Localisation Language |
| `paradoxcode.server.install` | Install or Update Language Server |
| `paradoxcode.server.select` | Select Language Server |
| `paradoxcode.server.restart` | Restart Language Server |
| `paradoxcode.logging.open` | Show Logs |
| `paradoxcode.logging.setLevel` | Set Log Level |
| `paradoxcode.configuration.open` | Open Settings |
| `paradoxcode.configuration.inspect` | Inspect Effective Settings |
| `paradoxcode.workspace.refreshLoadedFiles` | Refresh Resource Tree |
| `paradoxcode.workspace.filterFiles` | Filter Loaded Files |
| `paradoxcode.workspace.inspectFile` | Inspect File Layers and Compare |
