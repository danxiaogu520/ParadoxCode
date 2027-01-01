# Diagnostic reference

Select a diagnostic code in the Problems panel to open its entry here. The server uses
the same identifiers for all UI languages, open documents and workspace reports.
A rule can set a different severity for a particular field or reader.

## Choosing which problems to show

Use `paradoxcode.diagnostics.rules` in VS Code. Other clients send `diagnosticRules`
in initialization options or the settings object of `workspace/didChangeConfiguration`.
A complete code wins over the longest matching category. The accepted values are
`error`, `warning`, `info`, `hint` and `off`. Unknown selectors are invalid.

```json
{
  "paradoxcode.diagnostics.rules": {
    "scope.*": "warning",
    "scope.invalid-operand": "error",
    "eu4.mission.*": "off",
    "eu4.mission.dependency-cycle": "error"
  }
}
```

Replace old code lists and severity maps with this single object. A former `WrongScope`
setting usually maps to `scope.*`. A former `InvalidValue` setting needs a choice among
`value.*`, `reference.unresolved`, `template.invalid-argument` and the individual schema
checks. Replace `UnknownKey` with `schema.unknown-field` for ordinary fields and
`template.unknown-argument` for named script arguments. The server accepts only the new ids.

## Suppressing a known exception

Script and localisation comments accept one exact code or category per directive.
`pdc-ignore` covers the same line. `pdc-ignore-next-line` covers the immediately
following physical line, even if blank. A second `#` starts an optional explanation.

```text
title = generated_title # pdc-ignore localisation.missing-key # supplied by our build
# pdc-ignore-next-line schema.unknown-field
custom_marker = yes
# pdc-disable flow.*
if = { limit = { always = yes } add_prestige = 1 }
# pdc-enable flow.*
```

A disabled region begins on the next line and ends before the matching enable line,
or at end of file. Regions with the same selector nest. Only the line where a problem
starts matters. Quoted text and old comment forms have no effect. Suppressions are
checked against the underlying diagnostics before personal settings take effect.
Client-only encoding checks and the server's output limit run outside this pass.

## Reviewing edits

Individual quick fixes carry one of three applicability values.

| Applicability | What happens |
| --- | --- |
| `safe` | The file action `source.fixAll.paradoxcode` applies non-overlapping edits, such as inserting an unambiguous missing `=` between a key and its scalar value. |
| `requiresReview` | Inspect the suggested change. Examples include a spelling correction, adding a closing brace and changing the current scope. |
| `requiresInput` | The editor asks for a condition or for a localisation destination and translation. Cancelling leaves the document untouched. |

**Fix All Safe Problems in Current File** leaves conflicting edits out. A preferred
suggestion can still need review. Fixes use the same effective diagnostic rules as
the Problems panel. Related locations point to definitions, scope changes and
scripted argument uses when the analyzer can recover their authored ranges.

## Code index

<!-- generated:diagnostic-index:start -->

| Code | Registry default severity |
| --- | --- |
| [syntax.unexpected-token](#syntaxunexpected-token) | Error |
| [syntax.missing-value](#syntaxmissing-value) | Error |
| [syntax.unclosed-string](#syntaxunclosed-string) | Error |
| [syntax.unclosed-block](#syntaxunclosed-block) | Error |
| [syntax.unclosed-parameter](#syntaxunclosed-parameter) | Error |
| [syntax.missing-assignment](#syntaxmissing-assignment) | Error |
| [value.token-too-long](#valuetoken-too-long) | Warning |
| [syntax.invalid-operator](#syntaxinvalid-operator) | Error |
| [schema.unknown-field](#schemaunknown-field) | Error |
| [schema.unexpected-item](#schemaunexpected-item) | Error |
| [schema.invalid-shape](#schemainvalid-shape) | Error |
| [schema.missing-required-field](#schemamissing-required-field) | Error |
| [schema.duplicate-field](#schemaduplicate-field) | Error |
| [schema.invalid-combination](#schemainvalid-combination) | Error |
| [schema.invalid-selector](#schemainvalid-selector) | Error |
| [schema.deprecated-field](#schemadeprecated-field) | Warning |
| [value.invalid-boolean](#valueinvalid-boolean) | Error |
| [value.invalid-number](#valueinvalid-number) | Error |
| [value.out-of-range](#valueout-of-range) | Error |
| [value.invalid-enum](#valueinvalid-enum) | Error |
| [value.invalid-date](#valueinvalid-date) | Error |
| [value.invalid](#valueinvalid) | Error |
| [value.reader-warning](#valuereader-warning) | Warning |
| [reference.unresolved](#referenceunresolved) | Error |
| [reference.load-time](#referenceload-time) | Warning |
| [definition.ambiguous](#definitionambiguous) | Warning |
| [scope.invalid-context](#scopeinvalid-context) | Error |
| [scope.invalid-operand](#scopeinvalid-operand) | Error |
| [scope.unknown-target](#scopeunknown-target) | Error |
| [scope.possible-mismatch](#scopepossible-mismatch) | Information |
| [scope.empty-contract](#scopeempty-contract) | Error |
| [scope.modifier-mismatch](#scopemodifier-mismatch) | Information |
| [template.invalid-argument](#templateinvalid-argument) | Error |
| [template.unknown-argument](#templateunknown-argument) | Error |
| [template.missing-argument](#templatemissing-argument) | Error |
| [template.duplicate-argument](#templateduplicate-argument) | Warning |
| [template.nested-conditional](#templatenested-conditional) | Error |
| [template.recursive-call](#templaterecursive-call) | Information |
| [flow.logical-container](#flowlogical-container) | Warning |
| [flow.constant-condition](#flowconstant-condition) | Warning |
| [flow.missing-limit](#flowmissing-limit) | Warning |
| [flow.empty-block](#flowempty-block) | Warning |
| [flow.orphan-else](#floworphan-else) | Error |
| [eu4.mission.missing-prerequisite](#eu4missionmissing-prerequisite) | Error |
| [eu4.mission.dependency-cycle](#eu4missiondependency-cycle) | Error |
| [eu4.mission.illegal-placement](#eu4missionillegal-placement) | Warning |
| [eu4.mission.invalid-position](#eu4missioninvalid-position) | Warning |
| [asset.missing-file](#assetmissing-file) | Error |
| [localisation.missing-key](#localisationmissing-key) | Warning |
| [localisation.invalid-entry](#localisationinvalid-entry) | Error |
| [localisation.unclosed-string](#localisationunclosed-string) | Error |
| [localisation.malformed-expression](#localisationmalformed-expression) | Warning |
| [localisation.unknown-command](#localisationunknown-command) | Warning |
| [localisation.scope-mismatch](#localisationscope-mismatch) | Warning |
| [encoding.mixed](#encodingmixed) | Error |
| [encoding.unencodable](#encodingunencodable) | Warning |
| [encoding.unsupported-script](#encodingunsupported-script) | Warning |
| [analysis.incomplete](#analysisincomplete) | Information |
| [analysis.truncated](#analysistruncated) | Information |
| [suppression.invalid](#suppressioninvalid) | Warning |
| [suppression.unused](#suppressionunused) | Hint |

Publication and position-specific severity can differ from registry defaults. The explanations below describe those cases.
<!-- generated:diagnostic-index:end -->

## syntax.unexpected-token

The parser encountered an unexpected delimiter or token. Check the preceding assignment and
braces before editing the highlighted token.

## syntax.missing-value

A key has an operator but no right-hand side. Supply the value after `=` or remove the
incomplete assignment.

## syntax.unclosed-string

A quoted script string has no closing quote. Check escaped quotes and the next line.

## syntax.unclosed-block

A script block has no closing `}`. A single unmatched block can offer a closing brace at the
end of the file. Review where the following siblings belong before applying it.

## syntax.unclosed-parameter

A conditional script parameter block is incomplete. Close its brackets and check the boundary
before the next assignment.

## syntax.missing-assignment

The game expects an assignment. For example, replace `prestige 12` with `prestige = 12`. A
same-line gap between a known key and a matching scalar can be fixed in bulk. Review block
repairs individually.

## value.token-too-long

A token exceeds the reader's byte limit. Shorten the actual value, including text produced
when script arguments expand.

## syntax.invalid-operator

The reader cannot use this operator. Check the operator allowed by this field. For example,
compare numeric script values using the operator that the game's trigger accepts.

## schema.unknown-field

The field does not belong to this container. Check its spelling, whether the parent is a
trigger or effect, and whether an expected definition is loaded. A unique close spelling can
offer a replacement for the key alone.

## schema.unexpected-item

An assignment-only block contains a bare item. Supply a key and value, or move the item into a
list that accepts it.

## schema.invalid-shape

A scalar appears where a block is required, or the reverse. Check the braces and whether this
occurrence accepts quoted script.

## schema.missing-required-field

The enclosing block lacks a required entry. The highlighted parent key identifies the block to
edit. If a required guard is missing, the more specific `flow.missing-limit` carries the
severity.

## schema.duplicate-field

The same field occurs more times than allowed in one physical block. Check the related
occurrence and any note about which value the reader keeps. Review the removal action before
applying it.

## schema.invalid-combination

The fields do not form an allowed combination. For example, a visible event requires an
`option`. Check mutually exclusive branches and the effective value of a repeated selector.

## schema.invalid-selector

A dependent field needs one valid sibling selector. In a switch, give `on_trigger` one scalar
name whose field accepts the case values. A selector failure is reported once for the block.

## schema.deprecated-field

The active rules mark this field as deprecated. Check the field documentation before replacing
it. The editor can display the affected key with a strikethrough.

## value.invalid-boolean

Choose `yes` or `no`. For `always = maybe` the editor offers both choices and leaves the
decision to you.

## value.invalid-number

The field requires a number in the accepted format. For example, `months` needs an integer.
Check decimal points and use a whole number when required.

## value.out-of-range

The number parses but exceeds this field's limits. Check the expected bounds and the
fixed-point or integer storage used by the reader.

## value.invalid-enum

The value is outside the declared set of choices. Review the expected names and the suggested
spelling, if provided.

## value.invalid-date

Use a date accepted by the field, such as `1444.11.11`. Check the order and spelling of its
components.

## value.invalid

No alternative for a mixed or custom value rule accepts this input. Check the expected
alternatives. Some readers accept a number, a country tag or a scope expression in the same
field.

## value.reader-warning

The game can interpret the token differently from its spelling. Check the reported result,
especially for decimal precision, leading zeros, suffixes and Lua numeric conversions.

## reference.unresolved

The active workspace has no matching symbol of the required kind. Check its exact name, file
type, dependency order and whether an overlay replaces the file defining it.

## reference.load-time

A database reader encounters a reference that can fail or conflict when the game loads the
files. A great project's own construction condition can retain an invalid reference to a great
project while more projects are added. Use a supported construction category if it expresses
the intended condition.

For trade nodes, place each source node before the target of its `outgoing` route, including
across files. List each province in `members` only once. Reusing the province in `location` or
a route's `path` is valid.

## definition.ambiguous

Two definitions share one name. The rule for the definition type determines which one remains
active. EU4 scripted triggers and effects keep the first exact spelling. The warning on a
later duplicate links to the active body. Types that keep the last definition link back to the
earlier one it shadows. Rename one of the definitions if both should be usable.

## scope.invalid-context

The command cannot run in the current scope. The diagnostic shows the current type and the
required types where known. Check the related scope change. In a province effect, wrapping a
country command in `owner = { … }` may be appropriate. Review the owner and the meaning of
`PREV` first.

## scope.invalid-operand

A scope expression used as a value resolves to an incompatible type. Check both the current
scope and the caller's `ROOT`, including inside scripted triggers and effects. For example,
`set_capital = ROOT` needs a country as the current scope and a province as `ROOT`. A province
event can use `owner` to enter country scope while keeping the province root. In a country
event, supply the target province directly or use a register that refers to a province.

An explicitly triggered event can inherit the sender's `ROOT` as `FROM` even when a scope
switch selected the recipient. The checker follows scripted effects when all visible senders
agree. Missing callers, implicit dispatches and conflicting sender types leave `FROM` open.
Refresh an older vanilla index to include sender and saved target information.

For a saved target, a direct save, a guarded handoff or matching guarded writes can establish
the type **if the target exists**. Conflicting saves keep it open. An effect inside `tooltip`
is still parsed and checked for arguments. Execution checks apply inside `hidden_effect`.

## scope.unknown-target

The value does not identify an accepted scope, link or target. Inspect register spelling and
the point where the target is saved. Uncertain types alone do not prove a mismatch.

## scope.possible-mismatch

A filtered scope can leave an earlier event target in place. For example, after saving a
province, `every_country` might save a country under the same name only when its `limit`
matches. If no country matches, a subsequent `set_country_flag` would still run in province
scope. Use a fallback with the required type or guard the command on a successful selection.

This informational diagnostic checks adjacent saves and reads. It leaves the script's scope
contract and completions unchanged.

## scope.empty-contract

The analyzer could find no combination of entry scope and `ROOT` that satisfies the
unconditional statements of a scripted trigger or effect. For example, `set_capital = ROOT`
requires a province root, while `ROOT = { add_prestige = 1 }` requires a country root. Change
one of the targets or move the operations into separate scripts. Requirements inside parameter
guards are checked when a call selects the branch.

## scope.modifier-mismatch

An applied modifier contains attributes intended for a different scope. The game adds each
owned province's modifiers to its country's totals, so a province can grant country bonuses. A
country application alone does not populate every province's local set. This message is
informational.

## template.invalid-argument

An argument does not satisfy the field consuming it. Inspect the actual value and follow
related locations through any forwarding calls to the consuming token. A generated key can
include a prefix or suffix from the definition.

## template.unknown-argument

The selected scripted trigger or effect has no parameter with this exact name. Check
capitalization and the list of known names. An unexpected argument can stop the call before
other bindings are evaluated.

## template.missing-argument

A required argument is absent in the selected branch. Check the named callee and the
surrounding wrapper. Some parameters become required only when a guard is active.

## template.duplicate-argument

A scripted call supplies a parameter more than once. The first binding wins. Remove the
redundant occurrence or give it the intended name.

## template.nested-conditional

A conditional parameter block contains another conditional. Split the optional parts into
separate guards or move one to a helper.

## template.recursive-call

The analyzer revisited the same template binding and scope without arguments. A guard or a
different argument can still terminate a concrete call. Check the call's actual bindings and
any `analysis.incomplete` information.

## flow.logical-container

A logical block (`OR`, `AND`, `NOT`, ...) is used where a plain trigger list is expected, or
the reverse. Move the logical block one level in or out.

## flow.constant-condition

A condition is always true or always false at its position (for example testing a value the
enclosing block already fixed). The flagged test is redundant and renders as unnecessary code.

## flow.missing-limit

The branch has no `limit` and can run unconditionally. Supply the intended condition. A
standalone `if` may also offer to keep just the effects. This warning becomes an error when
the schema explicitly requires a guard.

## flow.empty-block

A block has no executable body. Add the intended statements or remove an unused wrapper. A
guard alone does not supply an effect.

## flow.orphan-else

`else` or `else_if` appears without a preceding `if`. Either add the `if` or dedent the branch
into one.

## eu4.mission.missing-prerequisite

The mission named in `required_missions` is absent from the effective workspace. Check its id
and dependency roots. A mission in another file can satisfy the reference.

## eu4.mission.dependency-cycle

The prerequisite graph contains a cycle. Follow the named missions and remove or redirect one
of the edges before playing the tree.

## eu4.mission.illegal-placement

The prerequisite is in a position the mission tree cannot draw cleanly. Check the row
immediately above the dependent mission and positions above it in the same column.

## eu4.mission.invalid-position

A mission has `position = 0`. Use a positive position or let the tree determine it.

## asset.missing-file

An asset path such as `texturefile` or a mesh `file` cannot be resolved. Check the path
relative to the mod, game and DLC roots. Texture lookup checks alternate `.tga` and `.dds`
spellings where supported.

## localisation.missing-key

A localisation reference has no effective key definition in the workspace. Definitions in any
language count, including entries with empty text. The game renders a missing key as its raw
spelling, so this is a warning. A did-you-mean suggestion is included when a close key exists.

## localisation.invalid-entry

The localisation parser could not identify a key or value on this line. Check the language
header and use a complete entry such as `example:0 "Text"`.

## localisation.unclosed-string

A quoted localisation value reaches the end of the line. Close the quote before the trailing
comment. Escaped quotes do not close the value.

## localisation.malformed-expression

A scope chain is missing its closing bracket, contains an empty segment, ends with a scope, or
uses a terminal command as a scope. For example, change `[Root..GetName]` to `[Root.GetName]`.
A fix to close a bracket is offered when the last segment is a known command.

## localisation.unknown-command

The final segment has no match among built-in commands, visible `defined_text` names or
commands derived from translated estate names. Check the spelling, language header and active
Mod and dependency roots. Command names are case-sensitive. A scripted command can become
available as indexing finishes.

Hover the command for details. Quick fixes replace only the unresolved command name. They use
the available commands for the receiver and language, including visible scripts and names
generated from translated symbols. Equally close spellings are left for the author to choose.

## localisation.scope-mismatch

A scope selector or command expects a different object type. In
`[Root.Monarch.Capital.GetName]`, `Capital` requires a country or province. Use
`[Root.Capital.GetName]` to read the country's capital. A matching `defined_text` can supply a
command missing from a known receiver. The check skips context-dependent receivers such as
`Root`, `From` and saved targets whose type is unknown.

## encoding.mixed

The managed YML editor shows the original bytes and marks the line when a damaged escape
prevents decoding. Repair that sequence before saving. Valid escaped and readable text can
occur together, including in comments and unquoted identifiers.

## encoding.unencodable

A character cannot be newly encoded in the decoded YML view. The editor can preserve its
existing occurrences. Check the highlighted code point before saving.

## encoding.unsupported-script

ParadoxCode does not support this encoding. Do not edit or save the file in VS Code.

## analysis.incomplete

Template analysis stopped at a resource or recovery boundary. The message names the unfinished
work; already proven errors remain visible. This information does not declare the script
invalid or claim that unchecked statements passed. Completion and hover retain the same
coverage state.

When the text or syntax tree exceeds its budget, a second bounded pass can check a repeated
literal block once in the same schema and scope. Each occurrence still counts in its parent.
Parameters and conditional selections keep their own checks. The original partial result
remains available if the repeated bodies cannot be verified.

## analysis.truncated

The language server reached the publication limit for a document. The marker gives the number
omitted. Resolve earlier findings or narrow the enabled rules. This marker is added after
source directives have run. Setting `analysis.truncated` to `off` gives its slot to another
finding without removing the publication limit.

## suppression.invalid

The comment has an unknown directive, a malformed selector or an unmatched `pdc-enable`. Use
one known code or category and put any explanation after a second `#`.

## suppression.unused

No finding in this range matched the selector. A single-line directive without an explanation
can be removed by a safe fix. Paired regions and explanatory comments are kept for review.
