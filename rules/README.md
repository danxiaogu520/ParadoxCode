# First-party EU4 rules

`eu4/` is the maintained rule source. [eu4/game.json](eu4/game.json) owns the game identity,
source format, target game version, and profile configuration. Other JSON files are discovered
recursively in normalized path order. The runtime receives checked, embedded IR.

## Authoring

Start with the [language semantics](../crates/rules/LANGUAGE.md). The generated
[source-field reference](../crates/rules/SOURCE-REFERENCE.md) comes from the compiler's Rust
source model. `rulec schema` generates a JSON Schema on demand for editor completion and validation.
Use them for exact JSON shapes, required fields, serialization defaults, and editor validation.
The semantic guide explains composition, matching, symbols, scopes, and control flow.
Game-domain data belongs beside its related file category; shared vocabulary lives under `eu4/core/`.

## Check and regenerate

From the repository root:

```sh
cargo run --locked -p rules --bin rulec -- check rules/eu4
cargo run --locked -p rules --bin rulec -- fmt rules/eu4 --check
cargo run --locked -p tools -- rules bake --source rules/eu4
cargo run --locked -p tools -- documentation write
```

`rulec --help` is the CLI reference. `rulec schema` writes `target/rules-language.schema.json`
by default; use `--output PATH` to choose an editor's schema location. This local output is not
checked into the repository.
Bake performs semantic checks before replacing a valid artifact and writes only the compiled IR
to `target/rules/compiled.ir.json` by default. CI checks deterministic compilation and compares
the result directly with the embedded IR. The running LSP supplies its version, rule fingerprint
and arena counts through `pdc/analyzerInfo`; no separate rule manifest is maintained.

## Localisation expressions

[Localisation rules](eu4/common/localisation.json) define the inline vocabulary.
The file category reaches the dictionaries through `localisation_text`.
Each command lists the object types it accepts. Each scope lists the type it
returns. A selector can restrict its input types with `scope.in`.
Use `any` for a caller-dependent scope. The name-command dictionary
identifies types whose localised base names supply `Get<name>Name` commands.
The editor derives these from the document language and loaded definitions.
`localisation_english_estate_names` seeds English completion in a standalone
file. An active translation for the same key overrides the seed. Commands ending
in `OrFallbackName` or `LoyaltyStatus` require their own script definitions.
The colour enum is case sensitive and follows the global palette in
`interface/core.gfx`.

Command and `defined_text` spellings are case-sensitive. The editor searches
the receiver's properties first, then the active scripted names. For example,
`Monarch.GetAdm` reads a skill, while `Owner.GetAdm` can invoke a French
`defined_text` with the same name. Completion preserves commands
that differ only in case. Diagnostics check unresolved names against the same
visible vocabulary. A spelling suggestion changes only the command name and
requires a unique closest match. A generated command can also be translated by
the identity of its underlying symbol.

### EU4 1.37.5 evidence

The following RVAs refer to the Windows x64 Inca (491d) build. Use the local
`eu4-harmony` address index and `xtask disasm` to check them after game updates.

| Question | Evidence |
| --- | --- |
| How does a terminal name resolve? | `0x1face0` registers per-object tables. `0x1fb2f0` calls `0x1fce40` for an exact property match, then scans the scripted list at `0x233d920`. The failure path at `0x1fb559` reports an unknown text property. |
| Do case variants differ? | The native comparison at `0x1fcece` checks length and bytes. The script comparison at `0x1fb3e0` checks bytes and then length at `0x1fb40d`. The German script defines separate capitalised and lowercase articles. |
| Where do scripts come from? | `0x7e510` sets the directory to `customizable_localization`. `0x46fab0` enumerates its text files and builds the list. A match reaches `0x46f740` and the localisation lookup at `0x1fb849`. |
| Which names are generated? | `0x279b30` builds country properties. The loop at `0x279f50` reads estates via `0x7159e0` and `0x716c30`, localises the key at `0x279f8a`, and combines `Get`, the result and `Name` at `0x279fb7` and `0x27a017`. |
| Can an entry have inner quotes? | The YAML reader at `0x16fc3d0` seeks a closing quote backwards from the line end at `0x16fcadd` and `0x16fcbc5`. The editor also protects trailing comments containing quoted notes. |

The EU4 1.37.5 files provide examples of estate command spellings across
languages. In `scandinavia_l_english.yml`, province numbers precede both
`Capital.GetName` and `GetAdjective`. The corresponding province adjectives
are in `prov_names_adj_l_english.yml`.
The `eu4-harmony` research notes in `docs/game/countries/names.md`
describe the distinction between `Monarch.GetName` and `Monarch.Dynasty.GetName`.
The trade company investment example in `docs/game/diplomacy/envoys.md` shows
`Root.GetAdjective` in a country context. The lookup described in
`docs/game/scripts/runtime.md` also handles caller-supplied `$NAME$` values.
These observations cover specific cases. The runtime can supply further
commands and scope types. Avoid inferring a concrete type from `Root` or `From`
alone.

## Validate behavior

[Compiler tests](../crates/rules/src/compile.rs) exercise language semantics;
[first-party IR tests](../crates/rules/tests/first_party_ir.rs) cover maintained EU4 behavior.
The documentation checker validates complete `json rule-file` examples from the semantic guide.
Focused parser/HIR/IDE regressions prove downstream behavior. Follow
[local Vanilla acceptance](../CONTRIBUTING.md#local-vanilla-acceptance) when rule behavior changes.
Game data and external `.cwt` corpora are local reference inputs, not redistributed rule sources.

## Migrating rule sources from version 14 to 15

- Replace the `opaque` primitive with `scalar`.
- Move each `map` entry specification into a schema's `patterns` array with
  `"card": "0..*"`. For a field, reference that schema via `body` and retain
  the original outer cardinality. Forward any scope parameters.
- Replace `"deprecated": true, "deprecation_diagnostic": false` with
  `"deprecated": "silent"`. Otherwise remove `deprecation_diagnostic`.
- The fallback file policy remains `merge`. When moving a shared policy to
  `default_file_resolution` in `game.json`, explicitly preserve any exceptions.
- Set `source_format_version` to `15` in `game.json`, then run `rulec check`
  and `rulec audit` on the source directory.
