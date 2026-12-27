# Diagnostic reference

This guide owns diagnostic explanations and remedies. The code/default-severity index below
is generated from `ide::DiagnosticCode`; descriptions explain behavior without defining a second registry.
The `codeDescription` link in your editor points at the matching section here.
VS Code's own transparent-encoding diagnostics are described alongside the server categories.

<!-- generated:diagnostic-index:start -->

| Code | Registry default severity |
| --- | --- |
| [SyntaxError](#syntaxerror) | Error |
| [AnalysisIncomplete](#analysisincomplete) | Information |
| [UnknownKey](#unknownkey) | Error |
| [UnknownLocalisationKey](#unknownlocalisationkey) | Warning |
| [AmbiguousDefinition](#ambiguousdefinition) | Warning |
| [InvalidValue](#invalidvalue) | Error |
| [UnknownTexturePath](#unknowntexturepath) | Error |
| [Cardinality](#cardinality) | Error |
| [WrongScope](#wrongscope) | Error |
| [ConditionalScope](#conditionalscope) | Information |
| [DynamicDefinitionCycle](#dynamicdefinitioncycle) | Information |
| [InvalidDependency](#invaliddependency) | Error |
| [LogicalContainer](#logicalcontainer) | Warning |
| [ConstantCondition](#constantcondition) | Warning |
| [MissingLimit](#missinglimit) | Warning |
| [EmptyBlock](#emptyblock) | Warning |
| [OrphanElse](#orphanelse) | Error |
| [EmptyScopeContract](#emptyscopecontract) | Error |
| [ModifierScopeMismatch](#modifierscopemismatch) | Information |
| [LoadTimeReference](#loadtimereference) | Warning |
| [LocalisationNotTranscoded](#localisationnottranscoded) | Warning |
| [LocalisationMixedEncoding](#localisationmixedencoding) | Error |
| [LocalisationEscapeRefused](#localisationescaperefused) | Error |
| [LocalisationUnencodableCodePoint](#localisationunencodablecodepoint) | Warning |
| [LocalisationBrokenEscapeSequence](#localisationbrokenescapesequence) | Warning |
| [ScriptLegacyEscapeVariant](#scriptlegacyescapevariant) | Hint |
| [MalformedLocalisationExpression](#malformedlocalisationexpression) | Warning |
| [UnknownLocalisationCommand](#unknownlocalisationcommand) | Warning |
| [LocalisationScopeMismatch](#localisationscopemismatch) | Warning |

Publication and position-specific severity can differ from registry defaults. The explanations below describe those cases.
<!-- generated:diagnostic-index:end -->

Localisation diagnostics cover quoted values and inline dynamic expressions. The editor
leaves ordinary prose, unknown runtime placeholders and caller-supplied targets alone.
The transparent-encoding file provider also reports read/save safety failures.

All messages are written for the script in front of you: they name the
offending token, state the violated constraint on an `expected:` line, and
attach a `related:` location when another spot in the workspace explains the
finding. Internal rule provenance never appears in messages.

## SyntaxError

The script file could not be parsed: an unclosed block or string, a stray
delimiter, or an operator without a value.
The range covers the incomplete construct (for a missing value, the `key =`
that never received one).

For localisation, an unterminated quoted value is confined to one line. Close the
value before the trailing comment. Escaped quotes do not close the value.

## AnalysisIncomplete

Template analysis stopped at a resource or recovery boundary. The message names the unfinished
work; already proven errors remain visible. This information does not declare the script invalid
or claim that unchecked statements passed. Completion and hover retain the same coverage state.

When the text or syntax tree exceeds its budget, a second bounded pass can check a repeated
literal block once in the same schema and scope. Each occurrence still counts in its parent.
Parameters and conditional selections keep their own checks. The original partial result
remains available if the repeated bodies cannot be verified.

## UnknownKey

The key is not valid where it appears. The message names the container
(`unknown key 'x' in a 'trigger' block`) and offers a did-you-mean
correction, including a rename quick fix, when exactly one sibling key is
close. Conditions inside effect blocks and effects inside trigger blocks
are called out explicitly.

An unexpected script argument names the selected trigger or effect. For a generated
argument name, inspect its spelling at the highlighted substitution.

## LoadTimeReference

A database reader encounters a reference that can fail or conflict when the
game loads the files. A great project's own construction condition can retain
an invalid reference to a great project while more projects are added. Use a
supported construction category if it expresses the intended condition.

For trade nodes, place each source node before the target of its `outgoing`
route, including across files. List each province in `members` only once.
Reusing the province in `location` or a route's `path` is valid.

## UnknownLocalisationKey

A localisation reference has no effective key definition in the workspace.
Definitions in any language count, including entries with empty text. The
game renders a missing key as its raw spelling, so this is a warning. A
did-you-mean suggestion is included when a close key exists.

## AmbiguousDefinition

Two definitions share one name. The rule for the definition type determines
which one remains active. EU4 scripted triggers and effects keep the first
exact spelling. The warning on a later duplicate links to the active body.
Types that keep the last definition link back to the earlier one it shadows.
Rename one of the definitions if both should be usable.

## InvalidValue

The value does not satisfy the constraint of its key: an enum member that
does not exist, a number outside its bounds, an unknown scope or
scope-command target, an unrecognised list member. The `expected:` line
states the constraint (for example `a whole number between 0 and 255` or
`one of 'yes' or 'no'`), and a did-you-mean quick fix is attached when
exactly one accepted value is close. Usage of a declaration the game data
marks deprecated renders with strikethrough.

A dependent field query may instead report a missing, duplicate, or invalid sibling
selector, such as `on_trigger` in a switch. Supply exactly one scalar selector that
names a compatible source field. Its branch values are checked only against that
selected field's value domain. A selector error is reported once per containing
block instead of repeating unrelated errors for each branch. Unbound Template
selectors defer this check until their arguments are available.

Queries with `call_args=none`, such as scalar trigger exports and switch selectors,
also require a selected Template helper to accept an empty argument set. This uses
the same required-parameter and active-branch inference as a direct invocation;
guarded optional parameters and literal fallback branches can still be valid.
Unresolved helper eligibility remains deferred instead of proving an invalid value
or offering an unverified callable completion.

## UnknownTexturePath

A `texturefile`/`texturefile1`–`3`, `alphamaskfile`, `effectfile`, or mesh
`file` value in a `.gfx` file does not resolve to any existing texture.
Resolution mirrors the engine: the spelling is normalized (case, forward and
back slashes, doubled separators), looked up across the workspace mod, the
game installation, and DLC pack directories pack-relative, then falls back
between the `.tga` and `.dds` spellings, and finally probes the game root
directly — so stale-but-working references stay silent and only truly
dangling paths are flagged. A did-you-mean correction suggests a sibling
file from the same directory when one is close. The sprite renders as
nothing in game, so the finding is an error; it can be muted per code with
`paradoxcode.diagnosticIgnoreCodes`.

## Cardinality

A required key or list entry is missing, or a key/list appears more often
than allowed. Block findings anchor on the key that owns the block
(`some_block = { ... }`); the file root, which owns no key, anchors on its
opening brace. Over-quota findings anchor on the entry past the quota
and render as unnecessary (dimmed) code, since removing that entry is the
fix.

For nested script calls the message identifies the callee missing a required
argument. Check the wrapper's argument list and the active optional segments.

## WrongScope

A command or its operand needs a different scope. Check both the current
scope and the caller's `ROOT`, including inside scripted triggers and effects.
For example, `set_capital = ROOT` needs a country as the current scope and
a province as `ROOT`. A province event can use `owner` to enter country scope
while keeping the province root. In a country event, supply the target
province directly or use a register that refers to a province.

An explicitly triggered event can inherit the sender's `ROOT` as `FROM`
even when a scope switch selected the recipient. The checker follows
scripted effects when all visible senders agree. Missing callers, implicit
dispatches and conflicting sender types leave `FROM` open. Refresh an older
vanilla index to include sender and saved target information.

For a saved target, a direct save, a guarded handoff or matching guarded
writes can establish the type **if the target exists**. Conflicting saves
keep it open. An effect inside `tooltip` is still parsed and checked for
arguments. Execution checks apply inside `hidden_effect`.

## ConditionalScope

A filtered scope can leave an earlier event target in place. For example,
after saving a province, `every_country` might save a country under the
same name only when its `limit` matches. If no country matches, a subsequent
`set_country_flag` would still run in province scope. Use a fallback with
the required type or guard the command on a successful selection.

This informational diagnostic checks adjacent saves and reads. It leaves the
script's scope contract and completions unchanged.

## DynamicDefinitionCycle

The shared Template query revisited the same binding and scope state when analysing
this definition with no supplied arguments. This is an informational, unresolved
analysis result. A potential name-only call cycle does not prove that every
invocation recurses: guards and argument changes can make concrete calls finite.
Inspect the actual call's AnalysisIncomplete evidence for its own bindings.

## InvalidDependency

A mission-tree dependency is structurally illegal. Legal placement: `A
requires B` holds when B sits directly above A in the same slot, or
immediately left of A in the row above. Variants: a required mission that
does not exist anywhere in the workspace (missing, error), a placement that
violates the rule (position, warning), a cycle of mutual requirements
(cycle, error).

## LogicalContainer

A logical block (`OR`, `AND`, `NOT`, ...) is used where a plain trigger list
is expected, or the reverse. Move the logical block one level in or out.

## ConstantCondition

A condition is always true or always false at its position (for example
testing a value the enclosing block already fixed). The flagged test is
redundant and renders as unnecessary code.

## MissingLimit

An `if`/`else` chain or similar construct lost its `limit` block. The
diagnostic anchors on the block that is missing it.

## EmptyBlock

A block that must contain content is empty. The range covers the empty
braces.

## OrphanElse

`else` or `else_if` appears without a preceding `if`. Either add the `if`
or dedent the branch into one.

## EmptyScopeContract

The analyzer could find no combination of entry scope and `ROOT` that
satisfies the unconditional statements of a scripted trigger or effect.
For example, `set_capital = ROOT` requires a province root, while
`ROOT = { add_prestige = 1 }` requires a country root. Change one of the
targets or move the operations into separate scripts. Requirements inside
parameter guards are checked when a call selects the branch.

## ModifierScopeMismatch

An applied modifier contains attributes intended for a different scope.
The game adds each owned province's modifiers to its country's totals, so
a province can grant country bonuses. A country application alone does not
populate every province's local set. This message is informational.

## LocalisationNotTranscoded

This historical code identified readable text in release files. The extension now uses the
selected YML management mode. Manual conversion edits the buffer and supports Undo. Automatic
writes the complete file in game form when the decoded editor saves.

## LocalisationWillTranscodeOnSave

The managed editor's status bar now identifies its save format directly.

## LocalisationMixedEncoding

The managed YML editor shows the original bytes and marks the line when a damaged escape
prevents decoding. Repair that sequence before saving. Valid escaped and readable text
can occur together, including in comments and unquoted identifiers.

## LocalisationBrokenEscapeSequence

The script contains a damaged EU4dll escape sequence. Inspect the indicated input position
and repair the complete marker and payload before converting that span.

## LocalisationUnencodableCodePoint

The character at the indicated position cannot round-trip through the script profile.
This can occur in comments, identifiers or strings. Replace the character to include
that span in an encoded selection.

## LocalisationEscapeRefused

Historical code for a refused save. Current conversion errors report the input position
and leave the backing file intact. Valid escape triples can coexist with readable text.

## ScriptLegacyEscapeVariant

The script contains an accepted historical escape variant. Encoding preserves existing
valid triples. Explicitly decoding and re-encoding the same selected text can produce
canonical bytes with the same decoded value.

## MalformedLocalisationExpression

A scope chain is missing its closing bracket, contains an empty segment, ends
with a scope, or uses a terminal command as a scope. For example, change
`[Root..GetName]` to `[Root.GetName]`. A fix to close a bracket is offered
when the last segment is a known command.

## UnknownLocalisationCommand

The final segment has no match among built-in commands, visible `defined_text`
names or commands derived from translated estate names. Check the spelling,
language header and active Mod and dependency roots. Command names are
case-sensitive. A scripted command can become available as indexing finishes.

Hover the command for details. Quick fixes replace only the unresolved command
name. They use the available commands for the receiver and language, including
visible scripts and names generated from translated symbols. Equally close
spellings are left for the author to choose.

## LocalisationScopeMismatch

A scope selector or command expects a different object type. In
`[Root.Monarch.Capital.GetName]`, `Capital` requires a country or province.
Use `[Root.Capital.GetName]` to read the country's capital.
A matching `defined_text` can supply a command missing from a known receiver.
The check skips context-dependent receivers such as `Root`, `From` and saved
targets whose type is unknown.
