# ParadoxCode for VS Code · User guide

[Project overview](../../README.md) · [简体中文入口](../../README.zh-CN.md)

[Setup](#setup) · [Search](#search) · [Previews](#preview) · [Settings and commands](REFERENCE.md) · [Troubleshooting](#troubleshooting)

## Setup

1. Install [ParadoxCode from Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=paradoxcode.paradoxcode-vscode).
2. Open and trust the Mod folder, then open an EU4 script or localisation file.
3. The Marketplace package starts its bundled server without a separate download.
4. Click **ParadoxCode** in the status bar to see startup and indexing progress. In automatic
   mode, choose your EU4 installation if discovery misses it. In `cacheOnly` mode, check
   `paradoxcode.vanilla.indexPath`. Disabling Vanilla skips both prompts.

The extension's **Get Started** walkthrough supplies the current command labels and guided setup.
For offline installation, transfer the matching `paradoxcode-vscode-<version>-<platform>.vsix`
from [GitHub Releases](https://github.com/danxiaogu520/ParadoxCode/releases) and run
**Extensions: Install from VSIX**. Choose the extension host platform (`win32-x64`, `linux-x64`,
`linux-arm64`, `darwin-x64` or `darwin-arm64`), including when working remotely.

`paradoxcode.server.path` overrides the bundled server. If the bundle is unavailable (including
the universal VSIX), the extension checks its verified cache and PATH, then follows
`paradoxcode.server.installPolicy` for checksum-verified GitHub downloads. Supported targets and archive names are defined in
[server-distribution.json](server-distribution.json).

**Select Language Server** lets you return from a custom path to the bundled binary or
automatic selection. A custom server with a different version can run if it supports the
required workspace protocol and localisation reload. The overview shows the version
difference. An incompatible server produces a recovery prompt. Select a matching binary
or restore automatic selection. With `server.installPolicy` set to `never`, downloads
require an explicit **Install or Update Language Server** action.

## Upgrading from 0.9

The transition release copies explicit settings once per user profile and workspace.
Open each project with this release to process its workspace settings. Existing new
values win at the same scope. The old keys remain for rollback and may be flagged as
unknown. After checking **Inspect Effective Settings**, remove unused old entries.
[Settings and command replacements](MIGRATION.md) lists changes for custom keybindings.

## Workspace and dependencies

Open the directory containing the Mod's `common`, `events`, or other game folders.
Run **ParadoxCode: Manage Dependencies** to add or remove a Mod, change its path or
descriptor, switch between live scanning and a persistent cache, or adjust its priority.
The last entry has the highest priority.
The ordered `paradoxcode.workspace.dependencies` array may select live source roots or persistent indexes.
Run **Refresh Indexes** to check disk changes in live roots and writable persistent
indexes. **Rebuild Indexes** reparses the selected layer and replaces its index.
The picker lists the current Mod, loaded dependencies and any writable Vanilla index.
In `auto` mode, `paradoxcode.game.directory` selects the installation used to build
the Vanilla index, including a custom `paradoxcode.vanilla.indexPath`. In `cacheOnly`
mode, the server ignores the game directory and never rebuilds the Vanilla index.
Unsaved editor buffers remain open during maintenance.

The server reads `descriptor.mod` inside a Mod by default. Set
`paradoxcode.workspace.modDescriptor` to select another launcher `.mod` file. A dependency
can set its own `descriptor` alongside `id` and `path`. A `replace_path` entry
hides lower-priority files under that directory. An override at the same
relative path replaces the entire lower file, including symbols that the
new file omits.

Vanilla discovery and indexing are guided by the walkthrough. The `paradoxcode.vanilla.*` settings
control whether local Vanilla data is discovered or an existing cache is required. Configured
exclusions prune generated files before indexing. Use the reference for exact properties and defaults.

### Workspace status and resources

Click **ParadoxCode** in the status bar or run **Show Workspace Status**. The overview
shows the server path and version, indexed file counts, the last full scan and the
effective source order. The current Mod comes first, followed by dependencies from
highest to lowest priority and then Vanilla. The overview can open the existing settings,
language, diagnostics, dependency and index commands. If startup fails, you can still
select a different binary or open the logs.

The scan summary separates skipped entries from encoding warnings. Files with recovered
text remain searchable. Review the affected text against the original before editing.

Once the server is ready, previews, hover images and the icon picker share its root
order and `replace_path` rules. Live changes under `interface` and `gfx` invalidate
the shared assets. With manual preview refresh, use the preview's refresh button to
redraw the panel. A cached index can supply symbols even when the original images
are unavailable.

Expand **ParadoxCode Resources** in Explorer to browse the index. Each expanded directory
loads up to 200 entries at a time. **Load more** continues that directory. The read-only
label describes the server's edit policy for a source. It does not change file permissions.
Use **Filter Loaded Files** on the view toolbar to select active, overridden or read-only
entries and match part of a relative path. Select **All files** with an empty query to clear
the filter. **Refresh Resource Tree** fetches the latest index view. **Refresh Indexes**
checks the sources on disk.

Use **Inspect File Layers and Compare** on a resource, an Explorer file or an editor
to see which versions contribute at the same logical path. A descriptor mask shows its
owner and prefix. Select another version under **Compare** to open a diff with the
higher-priority file on the right. For a missing file, start from Explorer or the editor.
The inspector can open the matching exclusion setting or show a retained scan issue.

## Diagnostics and language features

The [diagnostic guide](../../crates/ide/DIAGNOSTICS.md) explains stable codes and remedies.
Use `paradoxcode.diagnostics.rules` to set a code or category to `error`, `warning`,
`info`, `hint` or `off`. A specific code overrides its category. Changes apply to
the current server session, including quick fixes and workspace diagnostics.

```json
{
  "paradoxcode.diagnostics.rules": {
    "flow.empty-block": "off",
    "scope.*": "warning",
    "scope.invalid-operand": "error"
  }
}
```

For an exception in a shared script, use `# pdc-ignore-next-line reference.unresolved`
above the offending line. A trailing `# pdc-ignore localisation.missing-key` covers just
that line. See [comment directives](../../crates/ide/DIAGNOSTICS.md#suppressing-a-known-exception)
for regions and how to keep an explanation.

Select **Quick Fix** on a problem to review a suggestion. Adding a translation
opens an editable localisation buffer. Check the language and save it when ready.
**ParadoxCode: Fix All Safe Problems in Current File** applies only independent
edits that need no author decision. You can also request `source.fixAll.paradoxcode`
from VS Code's source actions.

`paradoxcode.diagnostics.scope` defaults to `openFiles`. Choose `workspace` to include
closed project files or `off` to stop automatic publication. **Validate Workspace**
checks the project once without changing this preference. It counts all findings and
publishes results for up to 2,000 closed files with diagnostics. Each file can display
up to 1,000 entries, including a notice when results are truncated.
**Export Workspace Diagnostics** writes every file page to JSON with the same per-file limit. `paradoxcode.diagnostics.excludeFiles` skips matching files during
validation while retaining their symbols. To omit files from the live index, use
`paradoxcode.workspace.excludeFiles` and `paradoxcode.workspace.excludeDirectories`.

### Rule documentation

Hover a script key or a named value and look for **Documentation**. To see the
note while typing, invoke **Trigger Suggest** and open the selected item's
details. For example, in `common/on_actions` hover `on_cawa_raised` to see
which province raised the unit and which scope holds the country.

In `common/defines.lua`, `common/defines/*.lua` and `map/random/tweaks.lua`,
hover the final key in a literal Lua assignment. Type `NDefines.NGame.` and
request suggestions to see the keys for that table. The same leaf name can
have different meanings. `NGame.MAX_CLIENT_STATES` reserves a global pool
of tags, while `NDiplomacy.MAX_CLIENT_STATES` limits a single country.
The server reads static assignments without running Lua.

Notes marked **Vanilla 1.37.5** describe the shipped implementation. Follow
**Go to Definition** to check whether a mod changed it. An obsolete key can
have a warning on hover and still be excluded from completion. For worked
examples see the [EU4 modding guide (中文)](../../rules/eu4-guide/README.md).

Run **ParadoxCode: Search the EU4 Modding Guide (Chinese)** from the Command
Palette. Type a key such as `estate_led_regency_influence`, a Chinese phrase
or a section number such as `04-12`. Picking a result opens the chapter at
that heading in a read-only Markdown editor. The guide ships with the
extension and works offline. Links to rule sources open the repository.

With a scripted effect or trigger loaded, hover an argument at the call
site or the corresponding `$parameter$` in the definition. For example, in
`add_development_from_building`, `type` explains how the script chooses the
development statistic. Hover `production` to see what that choice raises.
Only parameters present in the loaded definition receive argument notes.
Spelling and case matter, even when the script name is case-insensitive.

To document a scripted trigger or effect in your mod, place consecutive
`#` comment lines directly above the definition. When there is no header,
the server also looks for comments immediately inside the opening brace.
A blank line ends the group. Hover the name at its declaration or a call site to see **Definition
comments** alongside the inferred signature. These comments come from the
source available in the workspace and may be absent for index-only entries.

### Localisation text

In a localisation value, type `[` for a scope or command and `.` for the next
segment. For example, `[Root.Monarch.GetName]` displays the given name and
`[Root.Monarch.Dynasty.GetName]` displays the dynasty. Hover each segment to see
its role. Completion uses the known receiver type and replaces only the segment
under the cursor. `$` suggests localisation keys, `§` suggests colour codes
and `@` suggests country tags for flags.
Ordinary prose and comments stay quiet.

Commands from `customizable_localization` and the configured scripted localisation
directories participate in completion, hover, Go to Definition, Find All References
and rename. Hover shows up to eight distinct output keys and their translations
in script order. The current language header takes priority for scripted text.
A fallback to the configured preview language is labelled. An index can omit
empty text, in which case the link to the key remains available. The game
chooses a matching branch at runtime. Rename is limited to writable Mod sources.
Unknown commands, incompatible known receivers and malformed chains appear in
Problems. Use Quick Fix for a suggested spelling or a missing closing bracket.
Engine-supplied placeholders such as `$WHO$` can remain unresolved.

The extension also derives `Get<name>Name` candidates from estate definitions
and their translated base names. For example, a German `estate_nobles` entry
with the value `Adel` supplies `GetAdelName`. Go to Definition on a derived
command opens its translation. Load the Mod's language dependencies to make
these names available.

EU4 compares command names case-sensitively. A spelling Quick Fix replaces only
the unresolved name. Suggestions use the current receiver, available scripts
and translated command names. Tied candidates receive no automatic replacement.

`paradoxcode.localisation.gameColours` controls colour spans such as `§YGold§!`.
The default `adaptive` adjusts contrast for the theme and leaves high-contrast
themes alone. Choose `game` for the original EU4 global palette or `off` for
theme syntax colours. The feature also works in decoded editors and leaves the
source text and save encoding unchanged.

Document and workspace formatting use the same EU4 list layouts. Mission prerequisites expand
from two entries, fixed vectors such as colours and coordinates stay together, and long province
lists wrap in groups. Formatting also expands complex Script blocks inside single-line quoted
arguments. Both formatters skip TXT files containing EU4dll escape markers or the replacement
character `�`, even when the game encoding is intact.

## Search

Use the editor-title search button or **ParadoxCode: Search** to open the retained search panel.
Rules, definitions, localisation, and full text keep separate queries and filters. The first open
uses selected editor text; focusing an existing panel preserves its query. Source checkboxes
select the current Mod, individual dependencies, and Vanilla independently.

Localisation searches complete readable values, including text beyond hover previews. Multiple
words must all occur; switch to key mode for key lookup. Languages come from entry headers and
an explicit language never falls back to another language. Definition search ranks exact,
prefix, substring, and subsequence matches. Version filters retain the workspace's coverage state
when a higher-priority source is hidden. Copy and find-references are separate result actions;
references open a returnable view and count semantic uses rather than ordinary text occurrences.

Full text includes readable files outside semantic definition categories, comments, and strings.
Unsaved Markdown and other text buffers participate even when they are outside the language
server’s document selectors. Source-control and ParadoxCode cache metadata are excluded.
Path filters use source-relative globs, separated by commas; exclusions take precedence. Expand
a match to inspect nearby lines. Searches use editor buffers, and navigation preserves existing
decoded-document identities without saving or transcoding a source file. Results open in a
text-editor group beside the panel. If an editor represents characters differently, navigation
relocates a unique literal or explicitly opens the source line instead of using an unsafe column.

Loading another page requires the same workspace and query snapshot. Edits refresh results;
cancelled requests cannot overwrite newer input. Coverage notices identify unavailable source
files, text budgets, and output limits. Such results are partial, including when no available
file matches. Cached semantic definitions do not imply that full localisation values or file
contents are available.

## Definition hovers

Definition hovers show available localisation in a **Field** and **Text** table. Click a
field to open its localisation entry or **Defined in** at the bottom to open the symbol.
Localisation used by a script effect or trigger can be inspected by hovering that reference.

## Preview

Use **ParadoxCode: Open Preview to the Side** from the Command Palette or the preview icon in the
editor title bar. One panel hosts **GUI Preview**, **Mission Tree Preview** and **Event Preview**.
Switch tabs to revisit a source or use the folder button to choose a file. The preview follows
supported editors until you pin it. The refresh button works in all three tabs.
Set `paradoxcode.preview.refreshMode` to `always`, `onSave` or `manual` to control updates.
Use the language server built with this extension for GUI layout and event enumeration.

### GUI Preview

Open **GUI Preview** and choose a country **TAG**. The second menu lists matching windows
and other files in the indexed mod. Entries marked ↗ switch files inside the same preview.
With a `.gui` file open, **Follow selection** follows the caret between country panels.
Choose **Entire file** to browse all top-level windows, including shared controls. A tag
from a `common/custom_gui` potential takes priority over a country code in a widget name.
Detection is heuristic, so the full window and manual visibility controls remain available.

**Simulated state** provides page, layer and progress controls inferred from the current
window. **Controls** lists the widget tree, **Script conditions** and additional selectors.
Use the tree checkboxes to override visibility and **Reset state** to clear those overrides.
The viewer interprets common tag, flag, war, building, variable, modifier and frame conditions.
It never executes effects or reads a save. It treats unsupported conditions as unknown.
Values requiring the running game are listed under **Dynamic values** in the footer.

Select a resolution to set the preview canvas size. Use the wheel to zoom, drag to pan,
or choose **Fit** to center the visible content. Hover a control to see its path and geometry.
Search by name, type, sprite, localisation key or text. Select a control in the list or on the
canvas to open its source. **Bounds** toggles outlines.

The preview reads sprites from the configured game and mod directories. Save
`.gfx` changes to rebuild the sprite catalog. The footer lists unresolved keys and missing
textures. **Matched by filename** identifies a unique replacement found in a sibling mod
texture folder when the declared path was missing. All preview adjustments are local to the
panel and leave the mod unchanged.

### Event Preview

Open a file under `events/` to preview the event at the caret. The selector lists the file’s
country and province events. Use the source button beside it to jump to the event declaration.

Hover an event definition or reference and choose **Preview Event** to open its game-style window beside the editor. The preview follows that event while you edit its script or localisation. Click its title, description or option text to open the corresponding localisation entry. Conditional descriptions link to their script. The window grows with the description and scrolls when it exceeds the panel. Artwork is shown when available.

Event and mission previews render EU4 colour codes, `\n` line breaks and inline country flags
such as `@FRA`. Set `paradoxcode.preview.fontFamilies` to choose the rendering order for
both previews. You can combine installed families with `Preview Latin`, `Preview Chinese`
and `Preview Map`. An empty list follows the VS Code interface font.

Enable `paradoxcode.preview.gameFonts` to prefer EU4 bitmap fonts, including `interface/*.gfx`
remappings from Chinese font mods. Missing glyphs still use local fonts.

Hover a mission or a prerequisite in `required_missions` and choose **Locate in Mission Tree** to open its definition file and center the node, including a node in a hidden series. Sprite and texture references keep their inline image previews. The existing `hover.eventCard` and `hover.missionCard` preferences control the respective hover links.

### Mission Tree Preview

Open a mission file under `common/missions` or `missions`, then choose **Open Preview to the Side**. The preview supports live refresh, source navigation, texture-backed nodes, keyboard
navigation, and zoom controls. The view keeps its pan and zoom across refreshes, fitting only when
a different mission file is opened. The search box finds missions by localised title or id;
opening a result jumps to its source definition and centers the canvas on the node. A **Series**
panel mirrors the canvas layout column by column (`Slot N` blocks wrapping left to right) with a
checkbox per mission series: hidden series keep their canvas position but drop out of the canvas,
dependency arrows, search result highlighting, and the diagnostic summary, and each document
remembers its hidden set for the session. Run **Refresh Preview** from the Command
Palette for a manual refresh. Run **Choose Mission Icon** from the Command Palette or the
mission editor's context menu.

## Transparent Localisation (Chinese)

Choose **ParadoxCode › Localisation: Encoding Mode** in workspace settings. It applies to
`localisation/**/*.yml`, including `replace/`. **Automatic** is the default. Select **Manual** to control conversion yourself.
**Select Localisation Language** changes the language used by search, hovers and previews.
The VS Code display language independently selects the extension UI language.

- In **Manual**, the editor-title Encode and Decode commands convert the current YML buffer,
  including unsaved text, as one undoable edit spanning the first through last changed lines. Running either command from Explorer opens the
  target in the editor. VS Code writes the result on its normal save schedule.
- In **Automatic**, a managed YML opens as readable Chinese and saves in EU4dll format on the
  editor's normal save schedule. The status bar identifies the decoded view. Mode changes apply live. A dirty decoded editor keeps its original save behaviour until closed. The raw-view and
  peek commands remain available for inspecting disk contents.
- **Automatic** keeps damaged markers visible and decodes the surrounding text. Diagnostics
  mark damaged escapes and characters that EU4 cannot encode. You can edit other text and
  retain existing exceptions in their entries. Adding or duplicating an exception blocks
  saving. Inspect the raw view before repairing a damaged sequence.
- **Manual** conversion still rejects damaged escapes. Manual encoding rejects unencodable
  characters and preserves existing valid escapes byte for byte. Both modes use the matching
  server executable's isolated binary stream. Encoded YML starts with a UTF-8 BOM.
- Editing and transcoding remain available on large YML files. Live language analysis pauses for
  a buffer exceeding the server's 16 MiB text or 32 MiB message limit and resumes when the text fits.

## TXT encoding warnings

If ParadoxCode reports an unsupported encoding, do not edit or save that TXT file in
VS Code. The warning appears once per open document. **View Details** shows the file
and line, explains the risk of saving, and describes how to decode a copy before editing
if you know which tool encoded the file. ParadoxCode does not change the encoding or
block saving, including Auto Save.

## Configuration

Use VS Code Settings under `paradoxcode`, or workspace `settings.json` for shared project choices.
[REFERENCE.md](REFERENCE.md#settings) is generated from the same manifest VS Code reads, including
localized descriptions, defaults, enums, and array/object constraints. This reference describes
extension defaults; editor-neutral initialization behavior belongs to the
[server integration guide](../../crates/pdc/README.md).

## Troubleshooting

- If the server is missing, check the installation policy, selected executable and
  ParadoxCode output channel. A source checkout may require a locally built server.
- If language features are unavailable, trust the workspace, open a recognized game file
  and check the language mode. See the registrations in [package.json](package.json).
- For missing symbols or textures, inspect file layers, Mod priority and the Vanilla
  policy. A text-only corpus does not contain image assets.
- **Inspect Effective Settings** shows the scope supplying each setting. **View JSON**
  in the overview opens the detailed workspace report. Keybindings can call
  `paradoxcode.workspace.showStatus` with `{ "format": "json" }` to open it directly.
- Use **Copy Sanitized Report** for an issue. This copies version numbers, platform,
  server state, selected modes and counts. Detailed JSON, logs and settings can contain
  local paths. Protocol traces can contain file contents. Use **Set Log Level** to switch
  back to `info` after debugging.
- Changes to diagnostics, completion, indexing and logging apply live. Scan exclusions trigger
  a rescan. Changing the executable, project roots, dependencies, game directory or Vanilla
  selection starts a new server session. **Restart Language Server** is also available manually.
- YML conversion refused. Consult the diagnostic guide and repair the original content before retrying.

For a bug, use the [issue template](https://github.com/danxiaogu520/ParadoxCode/issues/new/choose)
with a minimal repository-owned reproduction. Keep licensed game content and machine paths private.
Extension development and validation are described in [CONTRIBUTING.md](../../CONTRIBUTING.md).
