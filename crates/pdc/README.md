# Language-server integration

The `pdc` crate ships the `paradoxcode` stdio language server.
For VS Code, start with
[the extension guide](../../editors/vscode/GUIDE.md); source builds follow
[CONTRIBUTING.md](../../CONTRIBUTING.md#build-and-debug).

## Other editors

Obtain a native server archive and its checksum from
[GitHub Releases](https://github.com/danxiaogu520/ParadoxCode/releases).
The [distribution manifest](../../editors/vscode/server-distribution.json) declares available targets
and archive layouts. Launch the extracted `paradoxcode` executable over stdio.

Send an LSP `initialize` request with at least one `workspaceFolders` entry.
Clients sending only deprecated `rootUri` are rejected. Initialization and configuration handling
are implemented in [initialize.rs](src/initialize.rs); advertised capabilities come from that code.
The server embeds the first-party rules and accepts no external rule source path.

The server reads the optional LSP `initialize.locale` once per session. VS Code supplies its
display language automatically. Tags with primary language `zh` use Simplified Chinese.
Other tags and missing locales use English. To request Chinese from another client, include
`"locale": "zh-CN"` alongside `"capabilities"`. Restart the session after a language change.

Diagnostics, quick fixes, editor messages and built-in rule notes in hovers, completions and
search results follow this preference. Chinese sessions can also find rules by their original
English descriptions. Untranslated notes fall back to English. Script identifiers,
diagnostic codes, edits and game text retain their original values.
`initializationOptions.localisationLanguage` selects the game text independently.
Clients can read the boolean `vanillaReady` on `pdc/ready` to check whether the Vanilla source
root was installed without parsing translated messages.

Use [VS Code's generated configuration reference](../../editors/vscode/REFERENCE.md#settings)
as a guide to shared `paradoxcode` settings, while respecting the server's initialization contract.
Editor defaults need not equal defaults for an independent LSP client.

On-disk scripts can use UTF-8 with or without a BOM, UTF-16LE or UTF-16BE with
a BOM, and Windows-1252 as the EU4 fallback. `pdc/formatWorkspace` writes scripts
back in their original encoding. For open documents, send the editor's decoded
Unicode text through the standard LSP document notifications.

## Workspace inventory

Check `capabilities.experimental.pdcWorkspaceView == 1` in the initialize response.
After the initial scan and index preparation, `pdc/ready` reports `revision`, `sourceFiles`,
`projectScanned`, `vanillaReady`, `scanIssues`, `skippedEntries` and `roots`. The server sends the same shape
in `pdc/workspaceChanged` after changes to the inventory, descriptor masks or scan report.
The notifications describe workspace state. An ordinary document edit can advance the
revision without changing that state.

Use `pdc/workspaceSummary` for counts and bounded scan details. The root list contains
`id`, `kind`, `name`, `path`, `order`, `writable`, `source` (`live` or `cache`) and
`replacePaths`. Larger order values have higher priority. The scan report covers the
last full scan of live roots. File counts include mounted indexes and watched changes.
`scanIssues` includes notices about unreadable spans in files retained by the index.
`skippedEntries` counts only skipped files and directories. Recovered files appear in the
scan details and are not listed as rejected by the layers view.

Send `pdc/workspaceFiles` with one of the following parameter objects. The server reads
the inventory in the snapshot. It does not walk arbitrary directories or return file contents.

| Parameters | Result |
| --- | --- |
| `{ "view": "roots" }` | Current revision and source roots |
| `{ "view": "directory", "rootId": 1, "path": "events", "limit": 200 }` | Immediate directories with matching descendant counts, followed by files |
| `{ "view": "layers", "path": "events/example.txt" }` | Physical versions in descending priority, active and overlay flags, descriptor masks, profile eligibility, retained scan issues and `excludedBy` (`file`, `directory` or `null`) |

Use a returned root ID and normalized relative paths with `/` separators. The empty directory
path selects the root. Directory requests accept `filter` (`all`, `active`, `overridden`,
`readOnly`) and a case-insensitive `query` substring of the logical path. Both paged views
accept `limit` from 1 to 500, defaulting to 200. Each response includes `revision`,
`total` and `nextOffset`. If `nextOffset` is non-null, send it as `offset` along with the
same `revision` and filters. Discard previous pages and start over on error `-32801`.
File IDs in paged views are decimal strings. The parameterless inventory retains its
32,768-entry limit. Use paged views for large workspaces.

## Live settings and workspace maintenance

Use the same flat names in `initializationOptions` and `workspace/didChangeConfiguration.settings`
for `diagnosticsScope` (`off`, `openFiles`, `workspace`), `diagnosticRules`, `diagnosticExcludeFiles`,
`ignoreFilePatterns`, `ignoreDirectories`, `completionSourceLayers`, `performanceProfile`,
`maxWorkers` (0 uses the profile, 1–32 overrides it), `backgroundReindexIntervalMinutes`
and `backgroundReindexIdleSeconds`. The server validates an entire patch before applying it.
Use a single string for `localisationLanguage`. Clients upgrading from 0.9 must update their
own initialization options. The automatic migration applies to VS Code settings only.

| Old client option | Replacement |
| --- | --- |
| `workspaceWideDiagnostics` | `diagnosticsScope` with `workspace` for true and `openFiles` for false |
| `preferredLocalisationLanguages` | `localisationLanguage` with the first language, defaulting to `english` |
| `ignoreFiles`, `ignoreDirs` | `ignoreFilePatterns`, `ignoreDirectories` |
| `vanillaMode` values `off`, `cache-only`, `cache_only` | `disabled` or `cacheOnly` |
| `completionSourceLayers` entry `dependency` | `dependencies` |

Use `workspace/executeCommand` with the following IDs. These operations support request cancellation.

| Command | Arguments | Result |
| --- | --- | --- |
| `pdc/reindexWorkspace` | `[]` | Refresh live roots and changed writable cache sources |
| `pdc/rebuildIndexes` | One of `project`, `dependencies`, `vanilla`, `all` | Reparse the selected sources |
| `pdc/reloadLocalisation` | A language identifier | Reload game text while retaining the session |
| `pdc/validateWorkspace` | `[]` or `["publish"]` | Return counts, optionally publish closed-file results once |

## Diagnostic rules and code actions

Supply `initializationOptions.diagnosticRules` as a map of selectors to `error`,
`warning`, `info`, `hint` or `off`. To replace the map during a session, send a flat
settings object in `workspace/didChangeConfiguration`. An empty map restores defaults.

```json
{ "settings": { "diagnosticRules": { "scope.*": "warning", "scope.invalid-operand": "error" } } }
```

See the [selector guide](../ide/DIAGNOSTICS.md#choosing-which-problems-to-show) for
precedence and comment syntax. Diagnostic identity is independent of translated
wording. `relatedInformation` may link to another document. The server converts each
range using that document's UTF-16 line index.

Use `textDocument/codeAction` with `context.only` set to `["quickfix"]` for individual
suggestions or `["source.fixAll.paradoxcode"]` for non-conflicting safe edits across
the document. Check `data.applicability`. Actions requiring author input carry
`paradoxcode.promptDiagnosticFix` with a versioned source location and an input kind
(`condition` or `localisation`). Only clients implementing the prompt should offer
these commands. They have no automatic edit. The server never writes a translation
in response to a diagnostic request.

## On-demand GUI, event and mission previews

A resolved event or mission can add a `pdcPreview` field to a standard hover result. It carries
the symbol kind, ID, localised title when available, and the definition location and logical path.
The editor opens the corresponding mission tree or explicitly requests `pdc/eventPreview` with
`textDocument` and the event ID. The event response includes the effective localisation source
locations. Direct sprite or texture hovers can use `pdc/hoverCard` with `textureOnly: true`.

Send the current buffer as `text` to `pdc/eventTargets` to list top-level event IDs and their
source ranges. Nested event calls are excluded. With the same input, `pdc/guiPreview` returns
controls in source order with parent indices, layout properties, localisation and source ranges.
To browse country-specific windows, also pass the document `uri` and set `catalog` to `true`.
The response then contains `nodes`, `sources` and `countries`. The client can use the returned
conditions to simulate visibility without executing script effects. See the
[preview guide](../../editors/vscode/GUIDE.md#preview) for the supported interactions.

## Editor transcoding

The VS Code extension manages localisation YML only. It starts the matched server with
`--transcode-stdio localisation <encode|decode>`. This mode reads the input
bytes from stdin and writes converted bytes to stdout without loading game rules or an index.
Multiline inputs of 512 KiB or more can use up to four threads, including the calling thread.
Chunks end at line boundaries and are joined in source order. Small inputs use a single thread.
A content refusal exits with status 2 and structured JSON on stderr. The extension validates
the result before changing a buffer or replacing a file. The extension sends
`transparentScriptGlobs: []` to opt out of script conversion. VS Code handles TXT reads
and saves. See [TXT encoding warnings](../../editors/vscode/GUIDE.md#txt-encoding-warnings).

Other clients can still use the existing LSP conversion requests or the `script`
profile on standard input. These interfaces return data to the caller without saving files.

## External MCP integration

MCP is maintained in the independent `ParadoxCodeMCP` project. Its `paradoxcode-mcp`
executable connects to this language server over stdio using `--server /path/to/paradoxcode`.
The language-server executable no longer accepts the `mcp` subcommand. MCP tool declarations,
client instructions, build configuration, and MCP contract tests live in the separate project.
The editor-neutral `pdc/*` query requests remain available to external clients.

## Local indexes

Template-generated disk facts are discovered in immutable rounds with positive and
negative lookup dependencies. Scans, disk events and persistent refresh share the
[index discovery queue](../index/src/stabilization.rs). Disk edits rebuild the
affected reader component before discovery, so deleted generated facts are revoked.
Cancelled, oscillating or budget-limited candidates do not replace the committed index.
Overlay discovery uses the same transaction contract and retains the latest syntax
with explicit incomplete fact coverage after a failed solve. Persistent shards retain
whether reference discovery completed, so cache installation cannot erase a rename
frontier. Pending workspace validation may run alongside immutable query requests;
mutation workers still gate its start and stale revisions are requeued.

The repository CLI builds persistent indexes and performs guided Vanilla setup. Read its
current arguments instead of relying on an independently maintained option table:

```sh
cargo run --locked -p tools -- --help
```

Selected dependency indexes replace live scans for that root. Rebuild them when their source
changes. Both index and syntax caches use the LSP release version from workspace `Cargo.toml`.
Every version change forces regeneration; old indexes cannot substitute for a failed rebuild.
The parse cache also uses a separate namespace for structured syntax errors. Rule fingerprints remain
available for audit identity. Cache mechanics are documented with [their implementation](../engine/src/index_cache/mod.rs).

Published versions are immutable. For development builds that change semantics without changing
the version, rebuild dependency/Vanilla indexes and clear the persistent parse-cache directory
reported in the server's startup log.

## Editor search

The VS Code panel uses independent, cancellable snapshot requests:

- `pdc/editorSearchContext` returns source roots, loaded language choices, definition types,
  rule contexts/scopes, and the workspace revision. Omitted or null parameters are accepted. It does not materialize full values or
  enumerate the full-text corpus when opening an empty panel.
- `pdc/editorSearch` selects `rules`, `definitions`, `localisation`, or `text`. It returns groups
  of independently addressable versions/locations, confirmed counts, coverage limitations, and
  a continuation offset. Continuations require both the original revision and opaque query
  snapshot; a mismatch produces LSP content-modified (`-32801`) rather than mixing pages.
- `pdc/editorSearchReferences` validates a returned definition identity and preserves source
  filtering. Overridden definitions do not inherit the winner's references. Localisation uses
  refer to the semantic key, independently of a selected translation language.
- `pdc/editorSearchDetail` retrieves a full localisation value or rule explanation on demand,
  with explicit feedback when its display budget is reached. Full-value details retain the
  materialized corpus generation; an evicted snapshot restarts rather than mixing versions.

Request shapes and bounds are authoritative in [the adapter](src/requests/search.rs); matching,
full-value extraction, and readable-to-source mappings live in [IDE search](../ide/src/search.rs).
The full-text corpus is independently materialized by [the engine](../engine/src/search.rs),
uses workspace exclusion rules and source encoding, and has one retained cache slot per text
corpus and full-value localisation corpus. Source-control and ParadoxCode cache metadata are
excluded. Unsaved documents outside the language-client selectors travel as bounded inline
buffers for full text; they replace the same physical disk file without changing analysis state. A file
watch epoch distinguishes external changes to text outside semantic file categories. Budgets
bound files, retained text, output groups, versions, and expanded details; coverage/output
notices are part of the result contract. Unreadable or changed backing reference caches are
reported instead of being counted as a complete empty reference result. Binary game asset categories are excluded. Persistent
index formats and existing external-client query shapes and limits are unchanged. Shared source
ownership follows the configured global load order; opening a dependency buffer does not
promote it above the Mod, and merge files keep contributions from other roots.

Search data shares immutable file text and metadata. A validated, bounded previous corpus
reuses unchanged localisation files across document edits; changed files update their values
and ordering. First materialization uses at most two configured source workers, with a serial
retry when a file needs the complete remaining memory allowance. Disk text survives buffer-only
revisions, while index changes, saves and external watch epochs invalidate disk reads.
Ordinary ASCII text bypasses per-byte mapping; Unicode folding and encoded carriers retain
the original mapping path. Localisation positions and JSON are materialized for the requested
page only, preserving confirmed totals, 200 displayed locations per page and 100 versions per group.
These are in-memory optimizations; persistent cache formats and protocol shapes are unchanged.

## Boundaries

`pdc` owns protocol adaptation, transport, document versions, workers, and stale-result rejection.
`ide` owns semantic query results. Integration tests under [src/tests](src/tests) exercise real
transport, cancellation, overlays, and source-root behavior. Diagnostic reference links point
at the [IDE diagnostic guide](../ide/DIAGNOSTICS.md).
