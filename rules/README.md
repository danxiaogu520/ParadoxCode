# First-party EU4 rules

`eu4/` is the maintained rule source. [eu4/game.json](eu4/game.json) owns the game identity,
source format, target game version, and profile configuration. Other JSON files are discovered
recursively in normalized path order. The runtime receives checked, embedded IR.

The [EU4 modding guide (中文)](eu4-guide/README.md) connects editor hints to common
modding tasks, including scope selection, script expansion, numeric units, UI bindings
and checks that require a fresh campaign. It distinguishes vanilla scripts from engine
behaviour and flags results that still need in-game verification.

## Authoring

Start with the [language semantics](../crates/rules/LANGUAGE.md). The generated
[source-field reference](../crates/rules/SOURCE-REFERENCE.md) comes from the compiler's Rust
source model. `rulec schema` generates a JSON Schema on demand for editor completion and validation.
Use them for exact JSON shapes, required fields, serialization defaults, and editor validation.
The semantic guide explains composition, matching, symbols, scopes, and control flow.
Game-domain data belongs beside its related file category; shared vocabulary lives under `eu4/core/`.

Write a `doc` for every field, overload and pattern. Start with what the
modder can do, then give the input scope, units or timing that make the
difference. Use enum `docs` for individual hooks and fully qualified Lua
keys. Use type `docs` for vanilla helpers, named controls and modifiers.
Reserve `doc_prefixes` for families with a shared contract. A mod can
replace a vanilla definition, so identify advice that depends on its body
or on the game version. Preserve unresolved cases as such. An explanation
of an ignored key belongs in `unmatched_key_docs` when the schema rejects it.
See [field specifications](../crates/rules/LANGUAGE.md#31-field-specifications)
for how each note reaches the editor.

Document script arguments in [`parameter_docs`](../crates/rules/LANGUAGE.md#71-types)
on `scripted_effect` or `scripted_trigger`. Match the exact spelling between
the dollar signs. Reuse a documented parameter schema when one exists.
Explain whether an optional argument tests presence, supplies a value or
inserts a block. For example, `unlock_estate_privilege` only previews
`effect_tooltip`, while `unlock_decision` executes it directly.

For static modifiers and fixed scripted function names, `suggest_documented_names`
lets an empty mod offer definition completions without loading the vanilla
scripts. Keep this off for arbitrary library names. Enabling it does not
register engine commands or create targets for Go to Definition.

### Rule documentation languages

Keep the English note in the rule and add one `["English source", "中文译文"]` pair to the
appropriate file in [i18n/eu4/zh-CN/docs](i18n/eu4/zh-CN/docs/). Identical notes share a translation.
When editing a note, update the exact source string and preserve each inline code span in
the translation. Keep the old pair if another rule still uses that wording.
The [context labels](i18n/eu4/zh-CN/contexts.json) translate the category headings shown
above fields. Nested schemas use their outer category, without the `_file` or `_body` suffix.

The game crate embeds this catalog separately from the compiled rules. A translation change
leaves the rule hash and editor identifiers unchanged. The server selects the display text
using the client's LSP locale and falls back to the English source for unknown notes.
Run `cargo test -p game --test rule_documentation` to check coverage and inline code.

## Check and regenerate

From the repository root:

```sh
cargo run --locked -p rules --bin rulec -- check rules/eu4
cargo run --locked -p rules --bin rulec -- fmt rules/eu4 --check
cargo run --locked -p tools -- rules bake --source rules/eu4
cargo run --locked -p tools -- documentation write
cargo run --locked -p tools -- documentation check
cargo test --locked -p game --lib first_party_fields_enums_and_builtins_have_nonempty_author_docs
cargo test --locked -p game --lib first_party_script_parameter_documentation
cargo test --locked -p game --test rule_documentation
cargo test --locked -p ide --lib tests::documentation::
```

`rulec --help` is the CLI reference. `rulec schema` writes `target/rules-language.schema.json`
by default; use `--output PATH` to choose an editor's schema location. This local output is not
checked into the repository.
Bake performs semantic checks before replacing a valid artifact and writes only the compiled IR
to `target/rules/compiled.ir.json` by default. CI checks deterministic compilation and compares
the result directly with the embedded IR. The running LSP supplies its version, rule fingerprint
and arena counts through `pdc/analyzerInfo`; no separate rule manifest is maintained.

## Script readers in EU4 1.37.5

These RVAs refer to the Windows x64 Inca (491d) executable. Use the local
`eu4-harmony` address index and `xtask disasm` to recheck them when updating
the rules. The dispatchers at `0xb8ba90` and `0x5dec50` cover built-in
triggers and effects. The name lookup at `0xb89f60` also handles keys from
loaded game data, including institution names.

### Scripted trigger and effect registration

The two loaders call the same registration routine at `0xacc000` from
`0xacea29` and `0xacbd19`. The name comparison at `0xacc1d6` leads to a
balanced skip of the duplicate body at `0xacc200`. Only a new name reaches
the insertion at `0xacc31f` and the template reader at `0xdb04d0`. The
trigger lookup via `0x1fd1a0` and the effect lookup at `0xacc3c0` both
compare exact names. The two rule types therefore use `first` and
`case_sensitive`. Root declarations can repeat so the diagnostic points
to the ignored definition and links back to the active one.

The parameter reader at `0xdb0990` rejects unknown names before optional
segments are selected at `0xdb1410` and text is substituted at `0xdb1800`.
Each call has its own argument list. A name supplied twice uses its first
value. A wrapper must pass the value on explicitly, even when both scripts
use the same parameter name.

`tooltip` and `hidden_effect` share the child dispatcher at `0x5dec50`
(vtable offset `+0x20` of `0x1c9c4f0` and `0x1c9c620`). The execute slot
`+0x78` returns immediately for `tooltip` at `0x955a0`. A named script
inside that block still needs valid arguments when the engine reads it.

### Crown land interactions

An interaction starts in the acting country, including its `ROOT`. The
trigger check at `0x412a78` and the effect dispatch at `0x728033` both
point `CEventScope+0x10` at the new scope, clear the province at `+0x28`
and set the country at `+0x2c` before calling the script. AI evaluation
builds the country scope at `0xa0bae` and passes it to `0x727e60`.
The interaction establishes the scope once for all three blocks. Scripted
effects used in other contexts inherit the root of their own caller.

### ROOT in scripted triggers and effects

Check the entry scope and the caller's `ROOT` together. For instance,
`seize_land_estate_effect` runs in country scope. Its rebel switch eventually
evaluates `owned_by = ROOT` and `is_state_core = root` on provinces. Both
accept a country root or the owner of a province root. A province event can
therefore enter `owner` and use this effect while retaining its province root.

On EU4 1.37.5 the `owned_by` reader at `0xc3cad0` and the province branch
of `is_state_core` at `0xbef9e2` use `0xb979b0`. The root path at `0xb97993`
loads `CEventScope+0x10`. The country lookup at `0x6f7c50` reads the country
tag at `+0x2c` or resolves the owner at `province+0x468`. The country branch
of `is_state_core` at `0xbefa67` instead uses `0xb97b40` to read the root
province ID at `+0x28`. Both branches test the same core lists via `0xa28530`
and `0x98840`. The `set_capital` effect at `0x5fc490` also needs a province
operand, read from the root at `0x5edaea`.

### Script tokens and assignments

The text lexer at `0x170e700` dispatches `#`, `;` and `!` to the same
line-comment loop at `0x170e872`. Quoted text uses `0x170df00`. The editor
preserves `!=` as a single token for the unsupported-operator diagnostic,
and handles `[[!PARAM]` inside parameter conditions. The property reader
at `0x170ada0` copies the right side only for token 1, `0x1d3` or `0x1d4`
(`=`, `>` or `<`, checked at `0x170aeb2`). A block without an operator can
still be entered by a reader that consumes the following stream directly.
The editor suggests `=` in assignment-only schemas and leaves headers in
open GUI containers alone.

| Input | Native check | Editor check |
| --- | --- | --- |
| Unquoted token | `0x170e981` and `0x170e9f2` reserve the final byte of a 512-byte buffer for NUL | Warn above 511 bytes |
| Quoted string | `0x170e2c8` compares the payload length after escape removal with 511. On reaching that limit, `0x170e67c` clears the first byte | Report an error above 510 bytes |

These checks run on the original script and on tokens assembled from
arguments. A Windows-1252 buffer without a BOM may be stored internally
as UTF-8. Count at least one byte per character in that case. Comments
and localisation entries use separate paths.

### Trigger and effect numbers

Match the scalar branch of each reader before setting bounds. Preserve
stricter gameplay limits and non-numeric alternatives such as scopes,
estate names and variables.

| Native readers | Storage and spelling |
| --- | --- |
| `0xb9d8f0`, `0xbc00a0`, `0xb9cb00`, `0xd224c0`, `0x416580` | `0x170f620` scans the integer part with `%i` at `0x170f648`, keeps the first three decimal digits at `0x170f6a6` and stores signed thousandths at `0x170f6f7`–`0x170f70c`. Use `auto_radix` for the integer scan and `decimal_places: 3` for floating-point inputs. |
| `0xce84f0` (`current_institution_growth`) | `0x1703fb0` uses a base-ten integer scan and takes three decimal digits at `0x1704002` and `0x1704022`. |
| `0xb98be0`, `0xbd2520`, `0xce7de0`, `0xbd9cd0` | Signed 32-bit integers at `+0x68`. The conversion at `0x1a48fd8` selects base ten at `0x1a48ff1`. Check the scale used in the comparison as well. |
| `0xdd2010` | Effects such as `add_adm_power` read a decimal integer, multiply by 1,000 at `0xdd2039` and store the 32-bit result at `+0x38`. |

Signed thousandths cover `-2147483.648` through `2147483.647`. An integer
field using the same storage covers `-2147483` through `2147483`.
For example, the vanilla diplomatic action with `add_reform_desire = 0.0025`
stores `0.002`. Extra trailing zeroes preserve the input. Army professionalism
uses a different conversion through `0x170f7d0` with a binary scale.

The final comparison can impose a tighter bound than the initial read.
`native_size` multiplies the threshold by 1,000 at `0xc64332`. `army_size`
returns the literal at `0xc12cf8` and scales it at `0xc12683`. The three
power cost checks share the multiplication at `0xcb6428`. For
`years_since_dismantle_revolution`, the conversion to hours at `0xdcf62b`
multiplies by 8,760, limiting whole years to ±245,146 before the date is
added. These bounds check the conversion itself. A later operation can
still depend on the game state.

### Lists

The disaster reader sends `on_monthly` to its embedded object at
`0x47ccc3`. Its `events` field takes country event IDs. The privilege
reader at `0x72d330` sends `mechanics` to a token list at `0x72d5f5`
and stores each token ID at `0x72d683`. The rules use the known mechanic
names. Sprite colours take numeric lists, and bitmap font text colours
take byte values. Keep those item matchers reachable from their fields
so the editor can distinguish legitimate lists from stray values.
List elements participate in reference collection even when the block
has no keyed children. This includes navigation to country events from
monthly disasters and to province definitions from map lists.

### Time and conditional weights

`0x17068b0` dispatches each member through vtable slot `+0x20` and calls
`+0x30` when the block closes. For vtable `0x1c32c20`, `0x8be8c0` stores
`factor`, `days`, `months` and `years` in the same signed 32-bit field at
`+0x10`. A factor has three decimal places. The integer multipliers are
1000, 30000 and 365000 in stored thousandths. The final write wins.
`0x8bec40` replaces a result outside the inclusive range from -300 to
1000000 units with 300000. The editor reports this input before modifiers.

Each `modifier` appends a separate record at `0x8beb6c`. Its reader at
`0x8be350` takes a factor, a separate `potential` trigger and two booleans,
`scale` and `force_potential`. It delegates other conditions to the ordinary
trigger reader. In particular, the outer modifier keys do not become legal
inside nested trigger blocks.

| Content | Construction | Member reader | Base inputs |
|---|---|---|---|
| Event | `0x6f3ec2` | `0x6ee997` | `mean_time_to_happen` starts at one day. |
| Decision | `0x4877d0` | `0x487cc0` | `ai_will_do` starts at 1. `major` reads yes or no at `0x487d80`. `ai_importance` starts at 30. |
| Mission | `0x8d75f0` | `0x8d5230` | `ai_weight` starts at 1. `required_missions` appends IDs at `0x8d5631`. A series starts in slot 1 at `0x8d64aa`. |
| Policy and government reform | `0x9581b0`, `0x7a15b0` | `0x9574a0`, `0x7a1ae0` | `ai_will_do` and `ai` start at 1. |
| Age ability, building and government interaction | `0x8bd30`, `0x1dfd50`, `0x7b5900` | `0x8b7d0`, `0x1e3d80`, `0x7b5b60` | The first two use `ai_will_do`. The interaction uses `ai_chance`. Each starts at 1. |
| Advisor, parliament issue and bribe | `0x1af830`, `0x967120`, `0x96a1f0` | `0x1afb80`, `0x968240`, `0x96a520` | `chance` and `ai_will_do` each have their own base of 1. |
| Estate, agenda, interaction and privilege | `0x722b00`, `0x725030`, `0x728e90`, `0x729a90` | `0x7233f0`, `0x725440`, `0x728340`, `0x72d330` | `province_independence_weight`, `selection_weight` and the two `ai_will_do` fields start at 1. |
| Rebel type | `0xa90d80` | `0xa921b0` | `spawn_chance` and `movement_evaluation` start at 1 in separate blocks. |
| Great project and tiers | `0x7d3f50`, `0x7d3780` | `0x7d4180`, `0x7d3bd0` | Construction `time`, tier `upgrade_time` and `cost_to_upgrade` each start at 1. |
| State edict, decree and holy order | `0xab7ce0`, `0x478560`, `0x7ef3b0` | `0xaba840`, `0x4787f0`, `0x7ef630` | The first two use `ai_will_do`. Holy orders use `ai_priority`. Each starts at 1. |
| Cult, fervor, personal deity and church aspect | `0x7fa980`, `0x735120`, `0x7e58a0`, `0x7f62f0` | `0x7fad10`, `0x735440`, `0x7e5c10`, `0x7f65b0` | Each `ai_will_do` starts at 1. |
| AI personality | `0x1b2470` | `0x1b2530` | `chance` starts at 1. |
| Incident | `0x7fc110` | `0x7fc890` | `mean_time_to_happen` starts at one day. `variable_initial` takes thousandths at `0x7fc93e`. |
| Disaster | `0x47a620` | `0x47cc00` | The stores at `0x47a82d` and `0x47a834` zero the bases for `progress` and `down_progress`. |
| Trade good, Sikh guru and Orthodox icon | `0xd31430`, `0xa81300`, `0xa7bf50` | `0xd31b50`, `0x7dc990`, `0xa80d60` | Trade goods and gurus use `chance`. Icons use `ai_will_do`. Each starts at 1. |
| Flagship modification | `0x740980` | `0x73ee30` | `ai_trade_score` and `ai_war_score` each start at 1. The boolean `base_modification` starts at no. |
| Golden bull and defender of the faith | `0x7e0a70`, `0x5c1250` | `0x7e0dd0`, `0x5c23c0` | Both use `ai_will_do` starting at 1. The defender's level starts at 1 and both range endpoints start at 0. |
| Ruler and ancestor personalities | `0xab4650`, `0xab4860` | `0xab6340`, `0xab4610` | `chance` at `+0x1f8`, `war_priority` at `+0x4d0` and each eligibility block's `chance` at `+0x88` start at 1. |
| Institution | `0x852820` | `0x855950` | The final stores at `0x852a0b` and `0x852a12` set both `embracement_speed` and `ai_will_do` to 0. |

The institution spread calculation at `0x854740` uses the province for
conditions, checks the potential separately at `0x854a63` and reads all
three development components when scaling. The AI check at `0x17dff0`
uses the country's tag in its trigger context. A province's institution
threshold is a separate integer read at `0xce7de0`, multiplied by 1000 at
`0xce8123` before comparison.

Event options at `0x6ed900` and religious conversions at `0xa82cf6`
install vtable `0x1cc0858`. Its `0x8bede0` handles `factor` at `+0x38`
and delegates the time fields to `0x8be8c0`. Both an option's `ai_chance`
and the conversion's `target_province_weights` at `0xa822a4` keep the
factor independently of time assignments.

The calculation at `0x8becc0` starts with the base at `+0x10` and
processes the conditional modifiers. It loads the separate factor at
`0x8bed97` and multiplies at `0x8bedb0`, dividing the product by 1000.
Both inputs start at 1. The closing range check at `0x8bec40` applies
only to the base. An option with `days = 4 factor = 0.5` therefore starts
at 4 and halves the weight after conditional modifiers.

Federation advancements use this reader for `ai_chance` at `0x733489`
(`0x73297c`). Ancestor personalities select it for `ai_pick_ancestor`
at `0x1f0ab2` (`0xab760b`). The center of revolution's global object
at `0x1fd4ec0` holds the same vtable and both initial values of 1.
`0xa8c799` passes it to the reader that handles the target province
weight at `0xa8ebc0`.

Decree, holy order and church aspect costs use the three-decimal reader
at `0x478850`, `0x7ef6b3` and `0x7f661b`. Religious conversions use it
for `base_conversion_speed` at `0xa8229d` and `max_distance` at `0xa8220f`.
The cult's `default`, the aspect's `is_blessing` and the conversion's
`trading_policy` all start at no. The yes/no calls are at `0x7fadcf`,
`0x7f66d5` and `0xa82237`.

### Idea groups and papal actions

Ordinary idea groups and religious reforms use the group constructor
at `0x84e4f0`. Their readers at `0x850fb0` and `0xa83670` write the
`free` and `important` flags and send `ai_will_do` to `+0x578`, initially
1. The group selection and purchase checks at `0x84f1c0` and `0x84f750`
evaluate `trigger` and `can_buy_idea` separately for the country. The
latter key branches at `0x851575` before the loader creates a named idea.
Custom ideas have a separate reader at `0x46b500`. It sends `chance`
to `+0x178`, initialized to 1 at `0x46d8fc`. The `ai_will_do` token
falls through to the modifier reader at `0x46b8de`.

At `0xa477a2` an unrecognized papacy block creates a named action.
The standard action reader at `0xa807b0` handles both `cost` and
`curia_treasury_cost` as thousandths. Both start at zero. The papacy's
own `election_cost` uses the same number reader at `0xa47735`.
`celebrate` uses a different reader at `0xa80bc0` with just `cost`.
Both action types start `ai_will_do` at 1 in `0xa804c0`.

### Events and military leaders

The event loader clears its flags at `0x6f3f8a`. The member reader at
`0x6ee910` writes `hidden` to `+0xa61` through the boolean helper at
`0x191080`. The last value determines whether the rule requires an option.
The same reader sends repeated `trigger`, `major_trigger`, `immediate` and
`after` blocks to their respective embedded objects. `is_mtth_scaled_to_size`
uses the three-decimal helper at `0x6efe06`. Event and option `goto`
copy one token to `+0x854` and `+0x124` at `0x6efb86` and `0x6f6bd5`.
Write one camera target per event or option. For repeated assignments
the diagnostic identifies the last target when it can be resolved.
An option's `highlight` is a boolean at `+0x120` (`0x6f6bb4`).

For `kill_leader`, the scalar reader `0xdd2bc0` tries a scope reference
and then copies a name. The block reader at `0x64df60` also accepts a
leader class in `type`. The matcher at `0x64e080` tests the name first,
then the class, initially `none` at `0x5e6e8a`. The `random` flag at
`0x5ed4d6` selects the sampling branch at `0x64e71e`. The effect still
requires a country at `0x64e3d0`.

`desc` at `0x64e004` supplies the suffix of a localisation key. Both
selection paths use `event_default` for an empty reason (`0x64e7ea`
and `0x64ea0b`). The message builder supplies `leader_death_reason_`
at `0x866adc` before the lookup at `0x866c55`.

### Great projects

The four tier records use the same reader at offsets `0x2e8`, `0x978`,
`0x1008` and `0x1698`. The duration calculation at `0x7d6a50` and cost
calculation at `0x7d7430` both use the province as the current scope.
The stores at `0x7d6c38` and `0x7d7614` supply the payer in `FROM`.
The construction cost and movement time per unit distance go through
`0x170f620` with three decimal places. `0x7d45db` checks the tier byte
against 4. Historical dates use the date holder at `0x15bf70`. Its text
reader at `0x6e6e40` takes the year as a signed integer at `0x6e6f3c`.

### Country and government references

`is_possible_vassal` shares the country operand reader at `0xc78010`.
Scope spellings set flags at `+0x60` through `0xb89c60`. At execution,
`0xc9d424` compares only the stored literal tag at `+0x48` against the
list returned by `0x36d120`. A scope operand cannot supply that tag.

`has_government_attribute` reads an identifier at `0xd13520`. Its check
at `0xd135c0` consults loaded reform data. Unknown names remain warnings.
For scripted calls the editor reports a fixed reference at its definition
and checks substituted names at the argument that supplied them.

The reform reader at `0x7a1ae0` handles several fields directly, then
looks up registered properties at `0x7a24cf`. The table built at
`0x7a29e0` has 77 distinct keys. Both registrations of `fixed_rank`
use the integer reader at `0x7bf1b0`. The 63 boolean keys, including
`cossacks_mechanic`, use `0x7becc0`. `start_territory_to_estates`
uses `0x7bf620` with three decimal places. The two direct flags
`basic_reform` and `legacy_government` use the yes/no reader at
`0x7a1d7e` and `0x7a1da3`. This flag belongs to reform definitions.
Old government mappings can still contain names.

At `0x7a2429` a conditional entry constructs a child reform with the same
property table. `allow` at `0x7a1c91` reads a trigger. The attribute
lookups at `0x7a6020` and `0x7a6650` evaluate that trigger in an empty
scope. Ordinary trigger blocks accumulate, but the registered
`nation_designer_trigger` reader at `0x7c07f0` assigns a fresh trigger
before reading the block. Repeated custom attributes enter a separate
table at `0x7a21b2`.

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
[first-party IR tests](../crates/rules/tests/ir.rs) cover maintained EU4 behavior.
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
