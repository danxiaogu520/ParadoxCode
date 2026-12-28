# Rules language semantics

This guide explains the semantics and rationale of the JSON rule language used by `rulec`.
Exact source fields, required members, enum values, and serialization defaults are defined in
[src/source.rs](src/source.rs) and projected into the generated [source reference](SOURCE-REFERENCE.md)
and the JSON Schema generated on demand by `rulec schema`. Those generated views own the JSON shape;
this guide owns interpretation and composition. The compiler and its behavior tests enforce the semantics.
The key words MUST, MUST NOT, SHOULD, and MAY express language requirements.
Rule-source compile diagnostics are distinct from [script diagnostics](../ide/DIAGNOSTICS.md).
First-party maintenance commands live in the [rule-package guide](../../rules/README.md).

## 1. Top-level sections and directory layout

A rule source directory contains a root `game.json` and regular `.json` source
files discovered recursively. No source manifest is used. Sources MUST be merged
in normalized relative-path order; directory names do not affect interpretation.
Non-JSON files are ignored; symbolic links are rejected to prevent aliases and
cycles. Package identity (`source_format_version`, `game_id`, and optional
`target_game_version`) lives in `game.json`; another source format version is
rejected. Identity metadata is separate from the runtime profile and language IR.
Each source file MAY contain any subset of the top-level sections.

| Section | Contents |
|---|---|
| `files` | Path selection → parser / root schema |
| `schemas` | Structure: `fields` / `patterns` / `items` / `include` / `def` / parameters |
| `mixins` | Pure structural field bundles (expanded at compile time) |
| `aliases` | Named type expressions expanded at compile time |
| `types` | Symbol namespaces: `resolution` / `subtypes` / `open` / `builtin` / `impl` |
| `traits` | Named trait markers; implementation data belongs to `types.*.impl` |
| `enums` | Literal member lists |
| `scopes` | Scope types / registers / links / compat |

The compiler merges the same-named section across all files into one namespace.
A name defined twice — a duplicate schema, mixin, alias, type, enum, trait, files
entry, or scope declaration — is an error; there is no shadowing or override
between files.

There is **no top-level `intrinsics` section**: control-flow primitives are
field attributes (§9), so no key name is globally significant. There is **no
separate `tables` section**: enums contain literal member lists (§6).

The directory layout is organised by game domain; the shared parts live in
`core/`:

```
rules/eu4/
  game.json              # package identity; install, filesystem scan, hover_cards, fallback_keys
  core/
    scopes.json          # scopes section
    special.json         # helper schemas; control attributes belong to fields
    traits.json          # built-in traits
    trigger.json effect.json modifier.json
  events.json            # files + schemas + types + enums(on_actions), one domain per file
  decisions.json  missions.json  history/…  common/…  interface/…  map/…
```

`game.json` configures the selected game's script reader. Two optional
settings affect diagnostics on script files and expanded template text.

- `script_operators` lists operators the reader accepts. An empty list leaves
  the shared grammar unrestricted. EU4 accepts `=`, `<` and `>`. A missing
  assignment before a block is suspicious in a closed schema without
  `items`. Open containers and lists can retain operator-free headers.
- `script_token_limits` sets the largest intact `bare` and `quoted` token
  sizes in bytes. Quoted content excludes the delimiters and counts each
  escaped quote or escaped backslash once. The check uses a lower bound
  when a buffer could have originated in a single-byte encoding.

## 2. Type expressions

Keys and values share one string mini-syntax. The compiler parses an
expression into a single unified matcher form that replaces the old
`KeyMatcher`/`ValueMatcher` split. A parse error is reported as **source file +
JSON pointer + column within the expression** (for example: `events.json`,
`/schemas/event_body/fields/picture/value`, column 12).

### 2.1 Grammar

```ebnf
expr      = alt { "|" alt } ;
alt       = prim [ range ] | ctor "<" arg ">" | "path" [ "<" name ">" ]
          | "alias" "<" name ">" | query | literal | param ;
query     = ("keysof" | "valuesof") "<" name { "," filter } ">" ;
filter    = "scope_accepts" "=" name | "shape" "=" ("scalar" | "block")
          | "value_kind_any" "=" "(" kind { "|" kind } ")"
          | "call_args" "=" "none" | "case" "=" "exact"
          | "capability" "=" name | "key" "=" selector ;
kind      = "int" | "float" | "bool" ;
selector  = name | literal | "sibling" "<" name ">" ;
prim      = "scalar" | "int" | "float" | "decimal" | "bool" | "date" | "loc" | "link" ;
range     = "[" [ number ] ".." [ number ] "]" ;
ctor      = "ref" | "def" | "enum" | "scope" ;
arg       = name [ "." name ]            (* ref<event.country>：类型.subtype *)
          | name "strip_prefix" name     (* ref<estate strip_prefix estate_>：去掉词缀 *)
          | param ;
literal   = "'" { char | "{" expr "}" } "'" ;   (* 无洞即常量；有洞即模板 *)
param     = "$" name ;                    (* 参数化 schema 的形参 *)
name      = ident ;
```

Constructor paths name a type and optional subtype (`ref<event.country>`),
or use a formal parameter of the enclosing parameterised schema. The remaining
lexical rules are normative:

- Whitespace outside literals is insignificant between tokens and at the ends
  of the expression. Whitespace inside literal text is literal text.
- An identifier `name` matches `[A-Za-z_][A-Za-z0-9_]*`.
- A number (range bound) matches `-?[0-9]+(\.[0-9]+)?`: a plain decimal digit
  sequence with an optional `-` and optional fractional part, and no exponent
  form. Both bounds of an `int[..]` range MUST be whole numbers; a violation is
  reported at the offending bound.
- A range `[min..max]` MAY omit either end (`[0..]`, `[..5]`, `[..]`). A range
  is only allowed after `int`, `float` or `decimal`. Any other primitive with a range is a
  parse error. A range whose lower bound exceeds its upper bound is a parse
  error, reported at the `[`.
- A literal `'...'` supports the backslash escapes `\'`, `\{`, `\}`, and `\\`;
  any other backslash escape is a parse error. `{` opens a hole, which MUST be
  a complete expression followed by `}`. Every other character, including `}`,
  is literal text. Literals nest: a hole may contain another quoted literal. A
  literal with no hole is a constant; a literal with holes is a template.
- The `arg` of a constructor (between `<` and `>`) is `seg ["." seg]`,
  or `seg "strip_prefix" Ident`, where `seg = Ident | "$" Ident`.
  `strip_prefix` names the affix removed from the resolved
  member name before substitution; the affix must be an identifier
  (`ref<estate strip_prefix estate_>`), which strips the declared affix before binding.
- A bare `param` (`$name`) is a legal alternative on its own.
- Union has the lowest precedence and is tried in written order. An empty
  branch is a parse error.
- `path` takes an optional `<category>` (for example `path<gfx>`); the category
  is an identifier.
- A link key (a key of `scopes.links`) is **template text**: plain text with
  `{expression}` holes, without outer quotes, using the same escape rules as
  literals.

### 2.2 Expression semantics

| Expression | Meaning |
|---|---|
| `scalar` | Any scalar |
| `'yes'` | Constant |
| `'monthly_{ref<government_mechanic_power>}'` | Text pattern |
| `'{ref<estate strip_prefix estate_>}_loyalty_modifier'` | Text pattern whose hole strips an affix from the member name (`estate_burghers` → `burghers`); the affix is declared on the reference |
| `int[1..10]` `float[0..]` `bool` `date` | Scalar types. Dates have a one- to four-digit year, optionally negative, followed by up to two dot-separated components of one or two digits. |
| `decimal` | Finite decimal with an integral part, an optional minus sign and an optional fraction. Exponents and leading plus signs are rejected. |
| `loc` | Localisation key |
| `path` `path<gfx>` | File path; `<…>` is a path category |
| `ref<event>` `ref<event.country>` | Symbol reference; optionally qualified by subtype |
| `def<country_flag>` | **Defines** a symbol at this position |
| `enum<country_tags>` | Enum member |
| `scope<country>` `scope<any>` | Scope expression (register, link, tag, …) |
| `scope<country.target_names>` | A single register or link listed in enum `target_names` that resolves to the requested scope. Use this for readers that accept only a subset of scope expressions. |
| `alias<country>` | Named type expression (§2.4) |
| `link` | Key position only: any scope link / register / prefix link (§8) |
| `a\|b` | Union, tried in written order |

Semantic conventions:

- Rule names are case-insensitive by default. A type or an enum with
  `case_sensitive: true` preserves exact symbol spelling. A `keysof` query
  with `case=exact` requires the spelling used by the declared key.
- Type-expression unions describe scalar values. Quoted values remain scalars.
  Script text is interpreted only when a Template use consumes it as a script
  fragment; ordinary fields cannot request a secondary script parse. Shape
  variation between scalar and block uses field-array overloads (§3).

### 2.3 Schema field queries

`keysof<schema, ...>` projects the keys of a declared schema's fields and
ordered patterns. `valuesof<schema, key=selector, ...>` projects the scalar
value matcher of the selected source field. `valuesof` MUST include `key`.
These are ordinary scalar matchers, including inside unions and template holes:

- `keysof<modifier, scope_accepts=country>`
- `keysof<modifier,case=exact,shape=scalar>`
- `keysof<trigger, shape=scalar, value_kind_any=(int|float|bool)>`
- `valuesof<trigger, key=sibling<on_trigger>, shape=scalar>`
- `'prefix_{keysof<modifier>}_suffix'`

Queries retain the source field identity, key matcher, value matcher and source
provenance. They do not create a second enum or symbol namespace. Exact keys,
ordered dynamic patterns, enum-backed keys, references and template holes use
the same matching and workspace facts as the source schema. New source fields
and dynamic members are therefore visible without regenerating member lists.

The filter vocabulary is fixed. Filters are conjunctive; no arbitrary predicates
or expression evaluation are supported:

- `scope_accepts=S` asks whether actual scope `S` can use the field, using the
  ordinary compatibility relation. Unrestricted fields are included. The query
  does not apply the field's `push` or `set` scope effects.
- `shape=scalar` or `shape=block` selects ordinary field overloads by shape.
  `valuesof` projects only scalar values, so explicit `shape=block` is an error.
- `value_kind_any=(int|float|bool)` requires at least one known primitive branch
  from the listed kinds in the scalar value matcher. Union branches and numeric
  ranges count. `scalar`, `ref`, `enum`, literals and unresolved domains do not
  imply a numeric or boolean capability. There is no `number` alias.
- `call_args=none` requires explicit `shape=scalar` and proves the selected
  command can be invoked with no supplied arguments. Template references reuse
  direct-call required/default/active-branch parameter inference; ordinary
  fields and non-Template references retain their existing membership. Missing,
  ambiguous or unfinished Template facts defer instead of granting eligibility.
  Call targets use the same direct Ref/Union key selection and raw property name
  as direct invocations. Template references embedded in a source key Pattern
  remain name matching. This filter is opt-in; ordinary name/reference queries
  are unchanged.
- `capability=name` requires that explicit tag in the source field's
  `capabilities` list. This separates opt-in command support from operand types.
- `key=selector` selects one source key. A literal selector may be a bare
  identifier or a quoted constant; template literals are not selectors.

Lookup selects exact overloads of the requested shape before ordered patterns.
Only then are scope, value-kind, capability and call-argument filters applied.
A rejected exact field of that shape MUST NOT reappear through a broader pattern. Dynamic scalar
and block overloads keep their ordinary shape dispatch. Values are checked using
the selected source value matcher, including its ranges, references and unions.

Projection never inherits source cardinality, control flow, scope mutations or
declaration effects, including `def<T>` projected through `valuesof`. Navigation
and hover may retain a known target rejected only by call-argument eligibility;
validation and completion still require the full query constraint.

`sibling<name>` reads a single direct scalar field in the same script container.
The name MUST identify a declared exact sibling in that schema, including fields
from included mixins. It is valid in direct field key/value expressions and
schema items, and invalid where no such container is declared (for example a
scope-link expression or an anonymous list child's outer fields). Missing,
duplicate and non-scalar selectors remain distinct invalid states. Unexpanded
Template arguments or incomplete workspace evidence remain deferred, not valid.
No ambient `$name`, `$key` or parent-container lookup is introduced.

Unknown schemas, scopes, filters and kind names, repeated filters, selectors in
unsupported contexts, and cyclic projected-matcher dependencies are compile
errors. Ordinary recursive block bodies and queries projecting a schema's
independent literal keys remain valid. The legacy `control.selector_schema`
compatibility path uses this same field-query evaluator.

### 2.4 Named type expressions

An entry in `aliases` defines a type expression under a case-insensitive name.
Use `alias<name>` in a type expression, including inside a union or a template
hole. Aliases can refer to declarations in any source file. The compiler
rejects undefined alias names and cycles, including in unused declarations.

```json
{
  "aliases": {
    "country": "scope<country> | ref<country_tag>",
    "province": "scope<province> | ref<province_id>"
  }
}
```

The compiler inserts each alternative in written order at the point of use.
For example, `int | alias<country>` expands to `int | scope<country> | ref<country_tag>`.
The resulting expression uses the rules of its surrounding field or template.
For a scalar field value, hover shows a top-level alias by name alongside any
alternatives declared directly on the field.

## 3. Schemas

A schema describes one block:

```jsonc
"schemas": {
  "event_body": {
    "include": [],                                   // mixin names, expanded at compile time (§7)
    "fields": {                                      // exact keys, hash lookup
      "id":      { "value": "scalar", "card": "1" },
      "title":   { "value": "loc", "card": "0..1" },
      "picture": { "value": "ref<sprite>|enum<dlc_event_pictures>", "card": "0..*" },
      "desc":    [ { "value": "loc", "card": "0..*" },               // array = shape overloads
                   { "body": "conditional_desc", "card": "0..*" } ],
      "option":  { "body": "event_option", "card": "0..*" }
    },
    "patterns": [                                    // non-exact keys, tried in order
      { "key": "ref<scripted_trigger>", "value": "scalar", "card": "0..1" }
    ],
    "items": null,                                   // type of bare values in the block (list block)
    "open": false                                    // are undeclared keys allowed; default false
  }
}
```

A schema combines exact `fields`, ordered `patterns`, `items` for list blocks,
`include` for mixin expansion and `def` positions
(§4–§5), and optionally formal parameters in its name.

For a scalar `def<T>` field, `repeat_as_reference: true` treats the first
occurrence as a definition and each following sibling with the same key as
a reference to `T`. The order restarts in each physical block and ignores
nested keys. Excess occurrences retain their symbol roles even when they
violate `card` or `forms`. An `operand` block reader can extend this order to
a shorthand key and recognize scope tokens before assigning name roles
(see section 3.4).

A field can set `at_suffix` to a scalar type expression. A nonempty name
followed by `@` is checked against that expression after the separator.
An unrecognized suffix produces a warning and the whole value stays literal.

The `min_literal_id` attribute applies to reference operands that also accept
a scope. A known numeric reference below this threshold warns that execution
will use the scope reader. For example, EU4 `trading_policy_in_node.node`
accepts literal province IDs starting at 2.

A numeric field can use `decimal_places` to describe how many fractional
digits its reader keeps. For example, `"decimal_places": 0` reads `30.5` as
`30`, and `"decimal_places": 3` reads `-0.1239` as `-0.123`. Type and range
checks apply to the original input. Conversion follows repeat selection
and never changes explicit sibling values or occurrence counts. Each
written value can still produce a precision warning. Extra trailing zeros
are harmless. Exponent notation has no inferred converted value and warns
when allowed by the input type. Defaults must be exactly representable.
Non-numeric alternatives keep their usual meaning.

Set `auto_radix` on a numeric field when the reader scans a mandatory
integer part with base autodetection. In `010.125` the integer digits
represent 8, and in `08.125` the integer scan stops at 8 and returns 0.
The fractional digits are still decimal. The checker warns on `.125` and
on leading zeros that change the integer value. `007.125` is harmless.
Defaults must keep their integer value. The setting is independent of
`decimal_places` and does not change the accepted syntax of other fields.

A `float[min..max]` range constrains the representable values.

`forms` expresses alternative combinations of direct-field counts and scalar values. Every
declared field keeps its ordinary type, scope and cardinality checks; the block
must additionally satisfy at least one complete form. A form names exact fields
case-insensitively in `fields`, and written pattern indices in `patterns`:

```jsonc
"variable_operation": {
  "fields": {
    "which": { "value": "ref<variable>", "card": "0..2" },
    "value": { "value": "float", "card": "0..1" }
  },
  "forms": [
    { "fields": { "which": "2", "value": "0" } },
    { "fields": { "which": "1", "value": "1" } }
  ]
}
```

This accepts two `which` operands or one `which` plus one `value`; empty,
incomplete and mixed forms remain errors. A pattern constraint counts all keys
selected by that pattern, after exact-key dispatch, rather than counting each
spelling independently. `{"patterns":{"0":"1..2"}}` constrains the first
written pattern. Counts include all shape overloads of a named field. Fields
omitted from a form retain their ordinary bounds. Empty forms, undeclared
field/pattern targets and invalid bounds are compile errors, so bake refuses
them. The compiler resolves constraints to field ids; runtime does not know
game command names.

A form can also require a literal value on a direct scalar field. For example,
a numeric threshold is required when the switch is absent, optional for
`no`, and excluded for `yes`.

```json
{
  "fields": {
    "use_limit": { "value": "bool", "card": "0..1" },
    "threshold": { "value": "int", "card": "0..1" }
  },
  "forms": [
    { "fields": { "use_limit": "0", "threshold": "1" } },
    { "values": { "use_limit": "no" } },
    { "values": { "use_limit": "yes" }, "fields": { "threshold": "0" } }
  ]
}
```

Every entry in `values` requires the field to be present. An absent field
fails that alternative. Use `fields` with a count of zero to test absence.
Keys resolve case-insensitively after includes and overrides. Selectors must
have a single boolean, enum or constant literal declaration. Values are
strings checked against that matcher, including enum case sensitivity.
A selector allowing several occurrences must declare `repeat` (§3.1).
Without a policy, a duplicate selector defers the literal test. An invalid
or unresolved selected value also defers the test. Within
a form, any definite failure rules it out. A block fails the forms check
only when every alternative is ruled out. This check does not change field
dispatch, binding or execution order.

### 3.1 Field specifications

A `fields` entry or `patterns` element uses the generated
[FieldSpec reference](SOURCE-REFERENCE.md#fieldspec). `card` is explicit and mandatory:
cardinality determines missing-required and repeated-entry diagnostics, so a guessed default
would change script interpretation. Exact field defaults belong to the source model.

For applicable overloads of a key, the effective minimum is the greatest
lower bound and the maximum is the greatest upper bound (including unbounded).
The minimum counts the whole family. The maximum applies separately to each
actual key, folded in ASCII. For example, a pattern with `card: "0..1"`
accepts two different names and rejects a repeated name. To require exactly
one entry across all names, add `"forms": [{"patterns": {"0": "1"}}]` for
the first pattern. Counts include excess entries and exclude nested blocks.
An incomplete block defers missing-entry diagnostics but can still exceed a
known maximum.

**Scalar defaults.** An exact, non-overloaded scalar field can declare a
literal string such as `"default": "0"`. The compiler checks the spelling
and bounds against a single bool, int, float, decimal, enum or literal type.
Templates and symbol definitions or references cannot supply defaults.

A scalar read uses the default only when the field is known to be absent.
Explicit values follow the same repeat policy described below. Invalid,
ambiguous or unresolved input never falls back to the default. An explicit
read keeps its script range when available. An omitted value points to the
field's rule declaration and has no script range. This describes one field's
initial value and does not decide which field takes precedence at runtime.

Defaults create no occurrences or symbol bindings. Required fields still
have to be written. Sibling queries and `forms.values` see only explicit
input, so a form for omission must still describe that case separately.

**Repeated scalar reads.** An exact scalar field may specify `"repeat": "first"`
or `"repeat": "last"`. The effective scalar comes from that end of the direct
occurrences in source order within the physical block. Selection applies even
when the input exceeds the declared maximum. Every occurrence still undergoes
ordinary validation and symbol binding. `card`, `forms.fields` and
`forms.patterns` always count the original occurrences.

```json
{
  "fields": {
    "enabled": { "value": "bool", "card": "0..*", "repeat": "last" },
    "amount": { "value": "int", "card": "0..1" }
  },
  "forms": [
    { "fields": { "enabled": "0", "amount": "0" } },
    { "values": { "enabled": "no" }, "fields": { "amount": "0" } },
    { "values": { "enabled": "yes" }, "fields": { "amount": "1" } }
  ]
}
```

Here `enabled = yes enabled = no` selects `no` and excludes `amount`.
Reversing the two assignments requires `amount`. Changing the policy to
`first` reverses these outcomes. A malformed or unbound endpoint never
falls back to the next occurrence. Omitting `repeat` keeps duplicate
values unresolved. Ordinary `sibling<…>` projections still require a unique
selector. Patterns, file roots, blocks, lists, overloaded keys and fields
using `repeat_as_reference` cannot declare a selection policy.

**Field payloads.** Use `value` for a type expression, `body` for a schema
name and `list` for bare elements. A schema written as `{ "list": expr }`
is equivalent to a schema containing only `items`. Use a block with
`patterns` for entries selected by a key expression.

**Deprecation.** Omission and `false` leave the field active. With
`"deprecated": true`, the editor marks the field and reports uses at the
field's `severity`. With `"deprecated": "silent"`, the editor retains the
mark and lower completion priority without reporting a diagnostic.

**Documentation.** A field's `doc` describes the whole rule. A pattern
can describe many keys. Put per-spelling notes on the enum or symbol type
instead (sections 6 and 7.1). Hover combines applicable notes under one heading
and drops duplicate paragraphs. Completion prefers the specific note.
For a union the first alternative with a matching note wins.

Use `value_doc_type` on a scalar to look up a name in a declared type's
notes when the field has no symbol relationship to that type. For example,
a child window can share a name with an interface prototype. Its tooltip
can explain the meaning of the name while definition and reference queries
still use the original scalar matcher.

A block's `unmatched_key_docs` maps exact, case-sensitive spellings to
hover notes for unrecognised keys. This lets an author explain an obsolete
setting without accepting or suggesting it. A matched field takes precedence.
Keep both the name and text nonempty in every documentation map.

### 3.2 Lookup and shape dispatch

Lookup proceeds in two steps. First `fields` is consulted by exact key and the
overloads are filtered by shape (scalar / block / quoted script). Only when no
exact field overload matches the shape does lookup fall through to `patterns`,
which are tried in written order. Overloads of the same shape match in written
order. The compiler checks for unreachable overloads: an overload fully covered
by an earlier one is an error (§10, check 3).

**`"body": "self"`** reuses the current schema. Scope-switch blocks (§8) and
control-flow blocks (§9) are written this way.

### 3.3 Parameterised schemas

A schema name may carry a formal parameter list; arguments are given at each
reference site. The compiler **monomorphises** every instantiation, so the
runtime carries no generics:

```jsonc
"on_action_body<S>": { "fields": {
  "events":        { "list": "ref<event.$S>", "card": "0..*" },
  "random_events": { "body": "random_events<$S>", "card": "0..*" }
}},
"random_events<S>": { "patterns": [
  { "key": "int", "value": "ref<event.$S>|'0'", "card": "0..*" }
]}
```

Constraints, all checked at compile time:

- A formal parameter may appear only in an `arg` position of a type expression
  or as an actual argument of another parameterised schema.
- Only one level of parameters is allowed: an actual argument may only be a
  concrete name or a formal parameter of the enclosing parameterised schema.
- Each parameterised schema is limited to 64 instances; exceeding the limit is
  an error (§10, check 4).

### 3.4 Block readers

Use an optional `reader` on a block schema when two or more inputs compete
for the same execution role. Use `repeat`, `default` and `decimal_places`
for a single field. A reader selects inputs for block hover and for notes
on form diagnostics. A fixed-point reader can also warn about an overflow
or a fallback at the end of the block. Readers leave the legal forms and
individual occurrence checks intact. They do not evaluate game state.

```json
{
  "reader": {
    "kind": "threshold",
    "value": "loyalty",
    "use_alternative": "higher_than_influence",
    "alternative": "estate influence",
    "less_than": "less_than"
  }
}
```

In this example, `higher_than_influence = yes` selects estate influence
even if a later `loyalty` supplies a number. With the switch set to `no`,
the selected numeric field supplies the threshold. `less_than` changes the
comparison from `>=` to `<` in either case. A default on an unused threshold
does not appear as the effective operand. `forms.values` continues to test
only the selected explicit spelling.

A role names a distinct exact scalar field after mixin expansion. Overloads
are ambiguous. `shorthand` and `target` use zero-based pattern indices,
as in `forms.patterns`. The compiler checks role types and binds the roles
to the fields of each schema instance. The supported kinds are listed below.

| Kind | Input selection |
|---|---|
| `base_value` | The last direct assignment to `value` or a field in `multiples` determines one number. Each integer alternative has a positive `multiplier`. All inputs require `repeat: last`. The direct number and an optional `post_multiplier` may each have a default. |
| `threshold` | `value` must be numeric. The two switches must be boolean. `alternative` labels the other threshold. |
| `operand` | `name` uses `repeat_as_reference`. Its ordinary values and `shorthand` keys share a destination followed by a replaceable source. The sole scalar pattern defines the same symbol type and reads the same number as `value`. The direct field uses `repeat: last`. The last numeric write across both spellings supplies the number. |
| `sample` | Only the literal `entry` activates the reader. An omitted `mode` uses `fallback` (`all` or `one`), even with an explicit `amount`. A recognized `distinct` or `repeating` mode enables integer draws. |
| `export` | `target` is an enum-keyed definition pattern. Its aliases share one destination, with the last assignment winning. `value` includes a numeric branch with `decimal_places`, ordinary enum members and a literal pattern beginning with `retained_prefix`. |

For example, the following reader converts months to days. The optional
`unit` labels the result in hover. The direct value is a number with
`decimal_places: 3` and a default of `1` in this example.

```json
{
  "reader": {
    "kind": "base_value",
    "value": "factor",
    "multiples": [
      { "field": "days", "multiplier": 1 },
      { "field": "months", "multiplier": 30 }
    ],
    "unit": "days",
    "fixed_point": { "min": -300, "max": 1000000, "fallback": 300000 }
  }
}
```

Writing `days = 5 months = 2` gives 60 days. Reversing those assignments
gives 5 days. Only direct members compete. A nested modifier has its own
factor. Repeated blocks of the same field in one parent share a base value
in hover. Each block still has its own occurrence checks and closing range
check. An unresolved write can prevent a projection.

Some readers apply a separate numeric field after conditional modifiers.
Name this field in `post_multiplier`, use an integer `value` and reserve
`multiples` for the other integer spellings. For example, an event option
uses `days` as its direct value and `factor` as its post-multiplier.
Either order of `factor = 0.5 months = 2` gives a base of 60 and a
multiplier of 0.5. Hover shows both inputs without guessing which conditions
will hold.

Optional `fixed_point` uses signed 32-bit storage for the base. The precision
comes from `post_multiplier` when present and from `value` otherwise.
Write the inclusive bounds and fallback in whole base units.
Both bounds must fit after scaling, and the fallback must lie between
them. Integer inputs are multiplied into the slot before the bounds test.
For example, `months = 500000` gives 2115098112 stored thousandths after
overflow. This exceeds 1000000 days, so the reader uses 300000 days.
When a wrapped value falls inside the bounds, the warning reports that
value. Omit `fixed_point` for ordinary integer conversion without this step.

For `operand`, a token listed in `scopes` selects a scope without defining
or referencing a variable. A subsequent ordinary name clears this scope
selection. The source name has priority over a scope read, which in turn
has priority over the number. Every ordinary source remains a reference
even if a later one wins. Counts still include scope tokens. A number in a
shorthand entry supplies its own spelling and range.

For `sample`, an invalid mode literal leaves a previous recognized write
intact under `repeat: last`. The invalid occurrence still fails the scalar
check. Once the random path is selected, a missing count gives one draw.
A distinct request larger than the candidate pool uses replacement from the
first draw. Equality preserves distinct draws. Empty pools yield no draws.

For `export`, the last numeric spelling wins when it is the final write.
Otherwise a retained value still takes priority over an ordinary callback.
The `unary` and `binary` lists name known callbacks consuming `primary` or
both `primary` and `secondary`. Constants ignore both inputs. The calling
scope owns the destination. Other callbacks have unknown arity. Repeats
involving unclassified special values have no inferred winner.

Unbound arguments, guarded source text and ambiguous reads can prevent a
projection. Template conditions test argument presence, including an explicit
`no`. Substitution uses the first argument of a repeated name. Field `repeat`
is applied to the resulting script, independently of argument binding.

## 4. Files and `def`

The `files` section replaces `catalog/file-categories.json` and every path
field in the type descriptions. A file is itself a schema, and symbol instances
are declared with `def` at chosen positions in schemas:

```jsonc
"files": {
  "events":           { "path": "events", "ext": "txt", "root": "events_file" },
  "scripted_effects": { "path": "common/scripted_effects", "ext": "txt", "root": "scripted_effects_file" },
  "event_pictures":   { "path": "interface", "ext": "gfx", "root": "gfx_file" },
  "localisation":     { "path": "localisation", "ext": "yml", "parser": "localisation" }
},
"schemas": {
  "events_file": { "fields": {
    "namespace":      { "value": "scalar", "card": "0..*" },
    "country_event":  { "def": { "type": "event.country",  "name": "field:id" },
                        "scope": { "set": { "root": "country",  "this": "country" } },
                        "body": "event_body", "card": "0..*" },
    "province_event": { "def": { "type": "event.province", "name": "field:id" },
                        "scope": { "set": { "root": "province", "this": "province" } },
                        "body": "event_body", "card": "0..*" }
  }},
  "decisions_file": { "fields": {
    "country_decisions": { "body": "decision_entries", "card": "0..*" }
  }},
  "decision_entries": { "patterns": [
    { "key": "def<decision>", "body": "decision_body", "card": "0..*" }
  ]},
  "scripted_effects_file": { "patterns": [
    { "key": "def<scripted_effect>", "body": "effect", "card": "0..*" }
  ]}
}
```

### 4.1 `files` entries

See the generated [FileRule reference](SOURCE-REFERENCE.md#filerule) for JSON fields and defaults.
A script file category requires a root schema; omission would leave the file unvalidated.
The game profile's `scan_root_extensions` adds extensions per root.
`scan_recursive_extensions` lets selected extensions descend below an
otherwise shallow root. EU4 scans nested event scripts, interface `.gui`
and `.gfx` files, and `.asset` files under `gfx`, `sound` and `music`.
The Lua table parser (`"parser": "lua-table"`) checks statically readable
assignments in `common/defines.lua`, `common/defines/*.lua` and
`map/random/tweaks.lua`. It never runs Lua code. Enum patterns at the
root use the complete, case-sensitive path. A dotted assignment, literal
string subscript or nested table constructor can supply the same path.
An embedded dot in a single subscript stays part of that one key.
Completion suggests members under the current table and replaces only
the leaf. In an open root schema the checker validates known entries and
allows additional names. In a closed one it flags unknown members of known
tables, even if `unmatched_key_docs` explains them.

For a localisation parser, the root schema's optional scalar field `header`
provides hover text on the language header. A buffer may have lost its byte
order mark during decoding, so the header note describes the file format
without making a claim about the encoding on disk.

A category's explicit `resolution` overrides `default_file_resolution` in
`game.json`. Without either setting the policy is `merge`. Both formatting
modes preserve explicit overrides and leave inherited policies omitted.
EU4 sets the game default to `replace-by-path`. Type resolution (§7) is independent.

`resolution: "replace-by-path"` applies whole-file masking before symbol
resolution. A higher layer's descriptor can also hide a lower directory
using `replace_path`. When a database uses first registration, files in
each merged directory precede its subdirectories and names sort by bytes.
The `asset_path_rewrites` table applies only to the named path category.
For example, EU4 looks up a shader ending in `.lua` under `.shader`.

An optional `load_warnings` entry names a bound `key`, a `target` matcher and
a `message`. A matching `unless` alternative suppresses the warning. The
default `condition` is `resolved`. Use `already_loaded` with a single `ref<T>`
to flag a target whose definition has already finished loading. Use
`repeated_id` for repeated integers among lists with that key in the same
file category. These checks skip unresolved targets when their matcher
requires a known symbol.

Use `merged_list` with a single `ref<T>` for lists appended by successive
top-level objects of the same name in one file category. The initial object
keeps all its entries, including repeats across lists. For each later object
the loader skips IDs already present, including ones just appended by that
object. The check follows effective file order, applies the actual list
subtype and uses the declared identifier normalization. All source entries
remain available for navigation. Nested properties and weighted entries
are outside the list.

A category whose structure the rules do not model still declares a root: an
open schema (`{ "open": true }`) says "any key, no rules" explicitly instead of
leaving the file unvalidated by omission.

### 4.2 The `def` specification

- **Shorthand.** `def<T>` in a value or key position; the instance name is the
  scalar itself.
- **Full form.** `{ "type": "T[.subtype]", "name": ... }`, where `name` is
  `"key"` (see the source reference) / `"field:<field-name>"` / `"file"` (file name without
  extension). Optional `"strip_prefix"` / `"strip_suffix"` strip affixes from
  the instance name (replacing `name_strip_prefix`/`name_strip_suffix` and
  `lexicon.member_name_suffixes`).
- A repeated top-level block can use `ordinal:<root field>:<separator>` as its
  name source. The name joins the lowercase discriminator value, the literal
  separator and the zero-based ordinal among blocks with the same key in that
  file. For example, the first technology in a file with `monarch_power = DIP`
  is `dip_tech_cs_0` with `ordinal:monarch_power:_tech_cs_`. The discriminator
  may appear after the blocks. A missing discriminator leaves the name unresolved.
- **Subtype at `def`.** Writing a subtype in the def type (`event.country`)
  tags the instance with that subtype (§5).

One type may have several `def` positions. After this section, the Types
subsystem carries only pure symbol semantics: *where instances are collected
and where references come from* is answered entirely by structure.

## 5. Explicit subtypes

Subtypes classify symbol instances by their definition position:

```jsonc
"types": { "event": { "subtypes": { "country": {}, "province": {} } } }
```

A `def` of type `event.country` grants the `country` subtype;
`ref<event.country>` accepts only instances explicitly assigned that subtype.
Subtype entries are empty objects. They do not carry predicates or trait impls.

Field declarations are available regardless of sibling field values; an explicit
`valuesof` matcher may depend on a same-container selector (§2.3). There is
no field `when`/`unless` syntax, subtype `when` predicate, or conditional binding
selection. Type, shape, scope and cardinality checks still apply. Structural
alternatives based on direct counts and scalar values use `forms` (§3); script control flow is
specified separately by `control` (§9).

Every localisation/icon binding is declared at the type level and available
for every instance. Former conditional bindings become optional display
bindings; existing type-level required bindings retain their requirement.
Former references to structurally inferred subtypes use the base type.
Source format version 13 rejects the removed syntax.

## 6. Enums

An enum can also declare `{"members": [...], "localisation": {"name": "$", "desc": "$_desc"}}`.
Its members retain their normal completion and validation behavior. The editor
resolves the named templates for display and definition navigation.

The compact enum form is an array of literal member names. Related groups use separate enums
and explicit patterns; they may share a parameterised body:

```jsonc
"enums": {
  "on_actions_country": ["on_startup"],
  "on_actions_province": ["on_province_religion_converted"]
},
"schemas": {
  "on_actions_file": { "patterns": [
    { "key": "enum<on_actions_country>", "body": "on_action_body<country>", "card": "0..*" },
    { "key": "enum<on_actions_province>", "body": "on_action_body<province>", "card": "0..*" }
  ] }
}
```

An enum may also be an object such as `{"case_sensitive": true, "members": ["ADM", "DIP"]}`.
Use its `docs` map for individual members. The compiler requires each key
to match the declared spelling exactly, including case. At use sites the
enum's case policy applies. A partial map is valid.

```json
{
  "members": ["spring", "autumn"],
  "docs": { "spring": "Run before the first harvest." }
}
```

There are no enum attribute columns, row subsets, or implicit `$key` parameters.
Only declared schema formals may be used as `$name`. The compiler monomorphises
`on_action_body<S>` for the explicitly supplied scope names.
`profile.enum_extra_members` merge into the member lists. Engine-provided symbol
members use type `builtin` (§7).

## 7. Types, mixins, and traits

### 7.1 Types

| Field | Meaning |
|---|---|
| `resolution` | `replace` selects the last definition, `first` keeps the first registration, and `independent` allows repeated structural keys. The first two modes warn on later duplicates in the same source layer. |
| `capture_scope` | A direct scalar definition saves its current scope for a later sibling scope link of the same type and name. |
| `case_sensitive` | Preserve the exact spelling of identifiers for lookup. Defaults to `false`. |
| `numeric_id_max` | Canonicalize decimal IDs and decimal namespace suffixes for symbol lookup. Warn on plain numeric definitions outside `1..=numeric_id_max`. A namespace suffix does not have this limit. |
| `subtypes` | See §5 |
| `open` | Open world: any name may exist (`event_target`, `saved_name`, …), `ref` does not report undefined names |
| `builtin` | Names accepted without a workspace declaration. A built-in spelling does not guarantee an instance exists in a running game. |
| `docs` | Notes for individual identifiers, using the type's case and numeric ID policies. |
| `parameter_docs` | Script name to a map of parameter notes or a reference to a schema with documented fields. |
| `suggest_documented_names` | Offer the exact keys of `docs` when completing a `def` for this type. |
| `doc_prefixes` | Shared notes for families of identifiers. The longest matching prefix wins after exact lookup. |
| `impl` | Implemented traits and their arguments |

`resolution` defaults to `independent`.

Use `docs` for known names in a script library. A note by itself adds no
declaration, reference, completion candidate or exemption from undefined-name
diagnostics. For fixed entry points such as scripted functions, enable
`suggest_documented_names` to suggest the authored names at definition
sites. This leaves reference completion, name validation and navigation
unchanged. The suggestion list excludes `doc_prefixes`.
The compiler rejects keys that normalise to the same identifier within a
map. Name lookup honours the type's case policy and restores a stripped
reference prefix before looking up its note. Prefixes are literal strings
matched against the start of the canonical identifier.

Use `parameter_docs` on the script's type to explain individual arguments.
For example, the following fragment uses both supported forms.

```jsonc
"parameter_docs": {
  "grant_bonus": {
    "DAYS": "Duration of the bonus in days."
  },
  "select_reward": "reward_parameters"
}
```

Script names follow the type's identifier policy. Parameter names always
match the spelling in the template, including case. An inline entry documents
one argument. A schema reference reuses the notes on its literal fields.
When a scalar argument matches a documented member, its note takes precedence
over the field note for that value. The schema must be resolvable without
parameters from an enclosing scope.

The active definition supplies the signature, constraints and completion
candidates. These notes neither introduce parameters nor require a particular
value. They are available on a parameter in the definition, on the argument
at a call site and in completion details.

### 7.2 Mixins

A block schema or mixin may set `field_key_loc` for its own exact fields.
For example, `"field_key_loc": "MODIFIER_${upper}"` maps `discipline` to
`MODIFIER_DISCIPLINE`. Matched fields display available translations and
support definition navigation. A local field override inherits the mixin
template unless the schema supplies its own. A field can set a literal
`key_loc` to override the template. For instance, the `build_cost` field
uses `"key_loc": "BUILD_COST"`.

A mixin is structural reuse. It belongs to the Schemas subsystem, is expanded
at compile time, and does not exist at runtime:

```jsonc
"mixins": {
  "gated":       { "fields": { "potential": { "body": "trigger", "card": "0..1" }, "allow": { "body": "trigger", "card": "0..1" } } },
  "ai_weighted": { "fields": { "ai_will_do": { "body": "modifier_rule", "card": "0..1" } } },
  "modifier_block": { "fields": { "modifier": { "body": "modifier", "card": "0..1" } } }
},
"schemas": { "decision_body": { "include": ["gated", "ai_weighted"], "fields": { "effect": { "body": "effect", "card": "0..*" } } } }
```

`include` lists mixin names to expand into the schema. An include conflict —
two mixins, or a mixin and the including schema itself, declaring the same
field key — is a compile error, unless the including schema's own field is
marked `"override": true`, in which case the schema's field wins. A conflict
between two mixins cannot be overridden and is always an error (§10, check 2).

### 7.3 Traits

A trait is a named marker recognised by a runtime consumer. It belongs to the
Types subsystem. Trait declarations are empty objects; implementation data
belongs to each type. There are no trait declaration parameters, bindings,
requirements, or capability labels.
The first version's built-in set is fixed at four; adding a trait requires
changing Rust, because the runtime must understand its semantics:

```jsonc
"traits": {
  "Localised":      {},                                   // bindings come from the impl
  "HasIcon":        {},                                   // bindings come from the impl
  "ModifierSource": {},
  "Template":       {}
},
"types": {
  "decision": { "impl": { "Localised": {
    "name": { "loc": "$_title", "required": true },
    "desc": { "loc": "$_desc" }
  } } },
  "idea_group": { "impl": { "Localised": {
    "name": { "loc": "$", "required": true },
    "bonus": { "loc": "$_bonus", "required": true },
    "start": { "loc": "$_start" }
  } } },
  "building":        { "impl": { "Localised": { "name": { "loc": "building_$", "required": true } },
                                 "HasIcon": { "icon": { "sprite": "GFX_$", "required": true } },
                                 "ModifierSource": {} } },
  "scripted_effect": { "impl": { "Template": { "body": "effect" } }, "resolution": "replace" }
}
```

- `Localised` and `HasIcon` take **one binding per impl argument**: the argument
  name is the binding's name (the hover row label and part of its stable
  identity), and the value declares the template plus whether the bound symbol
  must resolve. The binding set is per-type data, so the trait itself declares
  no bindings; the impl enumerates each presentation binding explicitly. `Localised` bindings use `loc`, `HasIcon`
  bindings use `sprite`; declaring both, or the wrong one for the trait, is an
  error.
- In binding templates, `$` is the **instance-name placeholder**. This is a
  different syntax from the type-expression `$param`: binding templates are not
  type expressions.
- A binding can set `strip_prefix` to remove a leading affix before expanding
  its template. The match is ASCII case-insensitive and retains the remaining
  spelling. `$` inserts the name and `${upper}` inserts its ASCII uppercase form.
- A localisation binding can set `preview_fallback` to a second template. A
  definition hover uses it when the primary key supplies no text. The `loc`
  template still supplies the binding for reference and validation queries.
- `impl` is declared on the type and applies to every instance.
- For a string field accepting both a translation key and raw text,
  `ref<localisation> | scalar` indexes a reference when the key exists. Other
  strings, including dynamic display expressions, remain valid. Ordinary
  `loc` fields still require a translation in the selected language.
- `Localised`/`HasIcon` replace `bindings/localisation.json` and
  `bindings/sprite.json`; `Template` replaces `dynamic_definition` and
  `token_definitions` (its `$param$` arguments are handled uniformly by
  `Template`); `ModifierSource` replaces the 22 `type:X → [modifier]` rows of
  profile `semantic_context_inheritance`. Modifier diagnostics consult its type
  implementations directly. References name concrete types and optional explicit
  subtypes. A `Template` implementation supplies the body schema; its trait
  identity enables scripted-call argument processing and replay.

Template arguments substitute text before runtime branches execute. Every
`$param$` occurrence outside a `[[param] ... ]` activation chunk is required,
including occurrences embedded in a word such as `PREFIX_$param$_END` and
occurrences inside ordinary `if`/`else` blocks. Activation chunks are selected
by parameter presence; inactive chunks do not demand their substitutions.
Constraints apply to the rendered token and use the invocation's scope.
An unprotected forwarding substitution is still required even when the callee
uses that argument only in an activation chunk. Protect the entire forwarding
call to make omission valid. Presentation-only blocks do not exempt textual
substitutions from this requirement.

Symbol indexing records syntactic writes and references inside presentation-only
blocks, including quoted Template payloads. These declarations support navigation
and rename; they do not imply that the preview executes. Scalar scope alternatives
match only actual scope expressions and must not suppress other typed references.
An enum fallback also retains navigation when an earlier reference branch resolves
to an installed symbol. Resolved overlapping reference branches retain their
indexed targets, including overlapping subtypes of the same namespace. A scalar
fallback does not create an unresolved reference. Unknown-scope overloads keep
all scope alternatives for validation while collecting references only from
value domains that match.

A quoted script supplied to a parameter must be valid at every distinct active
usage of that parameter. Overloads at the same source usage and scope are
alternatives; different usages impose simultaneous constraints. A bare spliced
fragment does not repeat the enclosing block's mandatory keys, while complete
blocks created inside that fragment retain their own structural requirements.

**Trait vs mixin.** Define something as a trait only if at least one holds:
(a) the engine/IDE handles it uniformly (hover, localisation checks, call
argument derivation); (b) it appears in type constraints. Otherwise use a
mixin.

**Anti-over-design constraints.** There is no trait inheritance. A type may
impl a given trait only once at the type level. Everything is expanded to
flat data at compile time; the runtime does no dynamic dispatch.

## 8. Scopes

```jsonc
"scopes": {
  "types":     ["country", "province", "unit", "monarch", "heir", "consort",
                "mercenary_company", "rebel_faction", "religion", "culture", "advisor", "leader",
                "trade_company", "global", "none"],
  "registers": { "root": { "role": "root" }, "this": { "role": "current" }, "prev": { "role": "previous", "chain": true }, "from": { "role": "from", "chain": true } },
  "links": {
    "owner":      { "from": ["province"], "to": "country" },
    "controller": { "from": ["province"], "to": "country" },
    "capital":    { "from": ["country"], "to": "province", "value_only": true },
    "capital_scope": { "from": ["country"], "to": "province" },
    "emperor":    { "from": ["any"], "to": "country" },
    "event_target:{ref<event_target> | ref<global_event_target>}": { "from": ["any"], "to": "any" }
  },
  "single_link_keys": true,
  "compat": [{ "actual": "mercenary_company", "expected": "unit" }]
}
```

- EU4 `trade_node = { ... }` starts from a member province. The country
  equivalents `home_trade_node` and `home_trade_node_effect_scope` start from
  its main trading port. Each pushes the node's `location` province as `THIS`
  and leaves the parent in `PREV`. Node iterators also enter location provinces.
  Member iterators accept any member province and enter provinces or owners.
- Compare two provinces using `same_trade_node_as`, or two countries using
  `same_home_trade_node_as`. A node name identifies a database entry in
  `common/tradenodes` and a route target in `outgoing.name`. A bare node name
  cannot introduce a script scope. The `trade_node` symbol type stays separate
  from the `province` execution scope.
- `any` is a reserved word meaning *any scope*; it never appears in `types`.
- `registers.role` is required: `root`, `current`, `previous`, or `from` selects the runtime state slot. Register spellings are arbitrary; the runtime never infers the role from a name.
- `single_link_keys` restricts `link` keys to one link or an unchained register.
  A link with `value_only: true` is available to scalar scope operands only.
  Both options default to false.
- `registers.chain` is allowed only for `previous` and `from` roles. It means the register concatenates (`prev_prev`, `fromfrom`,
  …), replacing the former hard-coded register list and the hand-written
  `prev_prev` entries in `scope_names`.
- `registers.chain_separator` gives an exact separator for a chained register. EU4 uses `"_"` for `PREV_PREV` and `""` for `FROMFROM`.
- Link keys may be templates (§2), replacing `dynamic_scope_prefixes`;
  `dynamic_value_prefixes` are likewise expressed as value templates
  (`'variable:{ref<variable>}'`).
- `scope_completions` is derived from registers + types and is no longer
  written by hand.
- A `THIS = { ... }` block keeps the current scope. It does not erase scope
  constraints or push another previous-scope entry. In a Template body,
  `add_prestige = 1 THIS = { change_province_name = "X" }` therefore has a
  conflicting country/province entry requirement.

The scope effect on a rule is one field, and it has **only the object form**
(no string shorthand, eliminating the ambiguity of `"scope": "country"`):

```jsonc
"scope": { "in": ["country"], "push": "province", "set": { "root": "country", "this": "country", "from": "any" } }
```

`in` replaces `allowed_scopes` (default: any), `push` replaces `push_scope`,
and `set` replaces `replace_scope` together with `TypeRootScope`. All values of
`in`/`push`/`set`, and the keys of `set`, MUST be declared scope types, `any`
(for the values) or declared registers (for the keys) — §10, check 5.

A block field can select a register's scope from a direct boolean sibling.
The compiler requires one non-overloaded boolean field, two concrete
declared scopes and a declared register that `set` leaves unassigned.

```json
{
  "fields": {
    "trading_policy": { "card": "0..*", "value": "bool", "default": "no", "repeat": "last" },
    "target_province_weights": {
      "card": "0..1",
      "body": "weights",
      "scope": {
        "set_by_bool": { "field": "trading_policy", "register": "from", "yes": "country", "no": "province" }
      }
    }
  }
}
```

The enclosing block supplies the effective scalar according to section 3.1, even
if it occurs after the nested block. In this example an omitted flag gives
`FROM` province scope. A final `yes` changes it to country scope. If the
value is invalid or cannot be determined, analysis retains both alternatives.

Context-neutral scope-switch blocks in trigger/effect schemas share one
pattern:

```jsonc
"trigger": { "patterns": [ { "key": "link", "body": "self", "card": "0..*" } ] }
```

When a `link` key matches, the compiler already knows the link's `from`/`to`;
the runtime checks the current scope against `from` and pushes the `to` scope.
Scalar triggers that share a link's name (such as `controller = ROOT`) stay in
`fields` as ordinary exact fields: by the §3 lookup rules the scalar shape hits
the exact field and the block shape falls through to the `link` pattern. The
pure-link rows with identical trigger/effect semantics are folded into
`scopes.links` by the conversion. Context-specific blocks retain explicit
fields with `body`, `scope.in` and `scope.push`. In EU4, `any_*` belongs to
trigger/limit; effects use `every_*` or `random_*`. For example:

```jsonc
"trigger": { "fields": { "any_country": {
  "body": "self", "card": "0..*", "scope": { "push": "country" }
} } }
```

This field is inherited only with the trigger vocabulary. It does not make
`any_country` a globally available link or an effect key.

## 9. Control flow

Control-flow primitives no longer act globally by key name. They are `control`
attributes on field specifications, written in the mixins of
`core/control-flow.json` and included by the trigger/effect schemas:

```jsonc
"mixins": { "effect_control": { "fields": {
  "if":             { "body": "self", "card": "0..*", "control": { "kind": "branch", "guard": "limit", "chain": ["else_if", "else"] } },
  "else_if":        { "body": "self", "card": "0..*", "control": { "kind": "branch_continue", "guard": "limit" } },
  "else":           { "body": "self", "card": "0..*", "control": { "kind": "branch_continue" } },
  "limit":          { "body": "trigger", "card": "0..1", "control": { "kind": "guard" } },
  "random_list":    { "body": "random_list_body", "card": "0..*", "control": { "kind": "weighted" } },
  "random":         { "body": "random_body", "card": "0..1", "control": { "kind": "chance" } },       // random_body = self + chance field
  "trigger_switch": { "body": "trigger_switch_body", "card": "0..1", "control": { "kind": "switch", "on": "on_trigger", "selector_schema": "trigger" } },
  "hidden_effect":  { "body": "self", "card": "0..*", "control": { "kind": "transparent" } },
  "tooltip":        { "body": "self", "card": "0..1", "control": { "kind": "display_only" } }
}}}
```

`kind` is a **closed enum** in Rust. Each value corresponds to one piece of
previously hard-coded behaviour:

| kind | Semantics |
|---|---|
| `branch` / `branch_continue` | if chain: `chain` lists the sibling keys that may follow; `guard` names the guard sub-block |
| `guard` | Guard sub-block; its body is in trigger context |
| `logic` | `AND`/`OR`/`NOT`, carrying `"op"`; scope-transparent; the `NOT` multi-condition lint is driven by `op` |
| `constant` | A scalar boolean predicate whose result equals its value; logic folding uses only these declared predicates |
| `weighted` / `chance` | Weighted branches with values as keys / probability block |
| `switch` | Branch keys are *legal values of the predicate named by the `on` field*: `on` and an explicit `selector_schema` are required. The runtime finds the selected scalar field in that schema and validates each branch key with its value matcher; branch bodies follow the field's body declaration. `selector_schema` cannot be `self` and is only valid for `switch` |
| `transparent` | Scope-transparent wrapper |
| `display_only` | Affects presentation only; not executed |

`trigger`/`mtth`/`mean_time_to_happen` context switching is **not** control
flow; those are ordinary fields (`"body": "trigger"`, `"body": "mtth"`). The
corresponding hard-coding disappears naturally with the tree-shaped IR.
`control_flow_keys` is derived from the fields that carry `control`.

Write the selector before the first switch case. A case is read with the
selector available at that point. Execution visits cases in source order
and stops at the first match. Set `"capabilities": ["stable_selector"]`
on a scalar predicate if identical keys always give the same result during
one switch. The checker reports identical later cases for these predicates
and repeated boolean arms for `constant`. It keeps all branch bodies and
defers this proof for ambiguous or unbound selectors.

`constant` preserves a scalar `bool` matcher and adds no schema instances or template expansion.
EU4 declares it on `always`; ordinary boolean predicates such as `is_capital` are not constants.
Three local Vanilla uses are `common/scripted_triggers/00_scripted_triggers_estates.txt:97`,
`common/scripted_triggers/02_scripted_triggers_for_mission_conditions.txt:154`, and
`decisions/England.txt:143`. It has no effect on the 64-instance limit.

## 10. Infrastructure

### 10.1 Compile-time semantic checks

The compiler runs the following checks after parsing. Each is normative; the
trigger conditions are exhaustive with respect to the check's scope.

1. **Name resolution.** A schema, type, enum, mixin (including a trait) that is
   referenced but not defined is an error. A definition that is never
   referenced is a warning. Counted as referenced: schemas reachable from the
   `files` roots; mixins reached by an `include`; traits reached by an `impl`.
2. **Include conflict.** Two mixins (or a mixin and the including schema)
   declaring the same field key is an error, unless the schema's own field is
   marked `"override": true`, in which case the schema's field wins. A conflict
   between two mixins cannot be overridden and is always an error.
3. **Unreachable overload.** Within one `fields`, an overload of the same key
   and the same shape that is fully shadowed by an earlier overload is an
   error. Within `patterns`, a later pattern fully covered by an earlier
   pattern — key expression and shape structurally identical — is an error.
   The test is conservative: structural equivalence only.
4. **Parameterisation.** A formal parameter may appear only in a type expression or as an actual
   argument of another
   parameterised schema. Only one level of parameters is allowed: an actual
   argument may only be a concrete name or the formal parameter of the
   enclosing parameterised schema. Each parameterised schema is limited to 64
   instances; exceeding the limit is an error.
5. **Scope link `from` mismatch.** The `from`/`to` of links, the
   `actual`/`expected` of compat entries, and the values of `scope.in`,
   `scope.push`, and `scope.set` MUST be declared scope types or `any`. The
   keys of `scope.set` MUST be declared registers. `from` MUST NOT be empty.
   Violation is an error.
### 10.2 JSON Schema

A JSON Schema is generated on demand by `rulec schema`, using `schemars` and the Rust
source types, for editor completion and validation. The default output is
`target/rules-language.schema.json`; it is local generated output, not a checked-in artifact.
Type expressions receive only coarse `pattern` validation in the JSON Schema;
precise validation is `rulec`'s job (an accepted trade-off).

### 10.3 Tools

- `rulec audit <source-dir>` reports identical schema and mixin field sets
  with matching localisation templates, single-overload arrays, and file
  policies equal to the game default. Findings are advisory. The command
  never rewrites sources.

- `rulec check` runs parsing and semantic checks over a rule source directory
  and prints diagnostics as text. Editors may call it directly.
- `rulec fmt <source-dir>` writes the canonical form of the declared language
  source files: two-space JSON, sorted object keys, and omitted defaults.
  Both formatting modes write a single overload as a field object.
  They preserve overload, pattern, and enum-member order, declaration names,
  literal values, and schema shorthands. Configuration files are not rewritten.
- `rulec fmt <source-dir> --expanded` mechanically spells out defaults on the
  source structures. Absent optional mechanisms remain `null`; required
  `card` values are retained. Aliases, mixins, and parameterised schemas stay in source form.
- `--check` may be combined with either formatting mode: it reports files
  requiring changes and exits non-zero without writing. Parsing and rendering
  of the entire bundle finish before a write begins, so invalid JSON in a later
  source file does not leave earlier files partially formatted.

### 10.4 Provenance

The compiler generates provenance — source file + JSON pointer — for every
compiled field. Rule sources MUST NOT hand-write `id`/`source_file`/`line`
metadata; provenance is derived, never authored.

### 10.5 Installation configuration

`game.json` MAY carry an `install` object, independent of the script language.
The first-party game package requires it and compiles it into its installation
descriptor at build time. The executable markers, validation directories,
launcher directory names, and optional Steam identity come only from this data;
platform discovery remains a generic mechanism.

```json
{ "install": {
  "display_name": "Example Game",
  "executable_paths": { "windows": ["game.exe"], "linux": ["game"], "macos": [] },
  "validation_directories": ["common"],
  "installation_directory_names": ["Example Game"],
  "steam_app_id": null
} }
```

The object and its platform-path object reject unknown keys. All fields except
`steam_app_id` are required; an unsupported platform uses an explicit empty
list. The descriptor shares the enclosing `game_id` instead of declaring it
again. Installation data participates in artifact identity, without supplying
script keys, scopes, definitions or references.

## 11. Diagnostics summary

| Diagnostic | Severity | Trigger |
|---|---|---|
| Parse error | error | An illegal identifier or number; a range after a primitive other than `int`/`float`; non-whole `int` bounds or a lower bound above its upper bound; an invalid escape; an unterminated literal or hole; an invalid `arg`; an empty union branch; a malformed link-key template, schema reference, `card`, or `def` name; a missing `card`; a `script` files entry without `root`; a trait binding without exactly one of `loc`/`sprite` |
| `CardLint` | warning / info | `card` is `0..0` (warning: disables the field rather than bounding it), `N..N` (info: a fixed-length tuple better written as `list` plus the arity), or two overloads of one key disagree on the upper bound (info) |
| `DuplicateName` | error | A schema, mixin, alias, type, enum, trait, files entry, or scope declaration is defined twice (§1) |
| `UndefinedReference` | error | A referenced schema, type, enum, mixin, trait, or alias is not defined (§2.4, check 1) |
| `UnusedDefinition` | warning | A definition is never referenced (check 1) |
| `IncludeConflict` | error | Two mixins, or a mixin and the schema, declare the same key without an `"override": true` schema field; or two mixins conflict (check 2) |
| `UnreachableOverload` | error | A same-key same-shape overload, or a later pattern, is fully shadowed (check 3) |
| `ParameterError` | error | A formal parameter out of position; more than one parameter level; more than 64 instances of one parameterised schema (check 4) |
| `ScopeReferenceError` | error | A links/compat/scope-effect value or `set` key is not a declared scope type, `any`, or register; or a link `from` is empty (check 5) |

## 12. Structured mission-view capability

`game.json.mission_view` declares the first supported structured view. It is
optional: an absent capability disables mission diagnostics and preview, regardless
of `game_id`. This is a concrete mission model, not a general tree-view DSL.

- `path`: profile text matcher selecting the view's logical files.
- `symbol_kind`: declared node type used for workspace references and title bindings.
- `tree_fields`: script spellings for `slot`, `generic`, `ai`, `has_country_shield`,
  `potential`, and `potential_on_load` roles.
- `node_fields`: script spellings for `icon`, `type`, `provinces_to_highlight`,
  `required_missions`, `position`, `completed_by`, `trigger`, and `effect` roles.
- `tree_field_order` / `node_field_order`: each role MUST appear exactly once.

Field spellings MUST be nonempty and unique within each level. Unknown members,
incomplete or duplicate orders, and an undeclared `symbol_kind` reject the bake.
The game package exposes this through its mission-view capability interface;
engine and IDE do not branch on the game identity. Generic graph assembly, stable
cycle detection, field ordering and block replacement live in the engine. Grid
geometry and layout validation remain in the game package.

## Complete example

The following complete source file is parsed and semantically checked by `tools documentation check`.
Fragment examples above illustrate individual constructs; they are not claimed to compile alone.

```json rule-file
{
  "files": { "events": { "path": "events", "ext": "txt", "root": "events_file" } },
  "schemas": {
    "events_file": { "fields": { "country_event": { "body": "event_body", "card": "0..*" } } },
    "event_body": { "fields": { "id": { "value": "scalar", "card": "1" } } }
  }
}
```
