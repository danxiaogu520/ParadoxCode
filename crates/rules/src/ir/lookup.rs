//! Resolve interned names, match fields and read documentation from the compiled arena.

use super::{
    Candidates, EnumId, EnumInfo, Field, FieldId, FieldValue, FileRule, Interner, Matcher,
    MatcherId, ParameterDocs, Provenance, RefTarget, RootRule, RulesIr, Schema, SchemaId, ScopeRef,
    Shape, Symbol, SymbolFacts, TraitArgument, TraitId, TraitInfo, TypeId, TypeInfo,
    expand_key_template, float_matches, int_matches,
};
use crate::matcher::is_eu4_date;
use std::collections::BTreeMap;
use text::LogicalPath;

impl RulesIr {
    /// The game identity this rule set was compiled for.
    #[must_use]
    pub fn game_id(&self) -> &str {
        self.strings.resolve(self.game_id)
    }

    /// The interner behind every symbol in this rule set.
    #[must_use]
    pub const fn strings(&self) -> &Interner {
        &self.strings
    }

    /// One schema by id.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn schema(&self, id: SchemaId) -> &Schema {
        &self.schemas[id.index()]
    }

    /// One field by id.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn field(&self, id: FieldId) -> &Field {
        &self.fields[id.index()]
    }

    /// One matcher by id.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn matcher(&self, id: MatcherId) -> &Matcher {
        &self.matchers[id.index()]
    }

    /// The schema declared under `name`, if any.
    ///
    /// Matches case-insensitively and prefers the argument-free instance of a
    /// parameterised schema; use [`Self::schema_instances`] to reach every
    /// monomorphised instance.
    #[must_use]
    pub fn schema_by_name(&self, name: &str) -> Option<SchemaId> {
        let symbol = self.strings.lookup_folded(name)?;
        self.lookups.schemas.get(&symbol).copied()
    }

    /// Every monomorphised instance declared under `name`, in creation order.
    pub fn schema_instances(&self, name: &str) -> impl Iterator<Item = SchemaId> + '_ {
        let symbol = self.strings.lookup_folded(name);
        self.schemas
            .iter()
            .enumerate()
            .filter(move |(_, schema)| Some(schema.name) == symbol)
            .map(|(index, _)| SchemaId(index as u32))
    }

    /// The type declared under `name`, if any.
    #[must_use]
    pub fn type_by_name(&self, name: &str) -> Option<TypeId> {
        self.strings
            .lookup_folded(name)
            .and_then(|symbol| self.lookups.types.get(&symbol).copied())
    }

    /// Expands an unconditional Localised template binding for one instance.
    #[must_use]
    pub fn localisation_template_key(
        &self,
        type_name: &str,
        binding_name: &str,
        instance: &str,
    ) -> Option<String> {
        let ty = self.type_info(self.type_by_name(type_name)?);
        let localised = self.trait_by_name("Localised")?;
        let implementation = ty
            .trait_impls
            .iter()
            .find(|implementation| implementation.trait_id == localised)?;
        implementation
            .arguments
            .iter()
            .find_map(|(name, argument)| {
                if !self
                    .strings
                    .resolve(*name)
                    .eq_ignore_ascii_case(binding_name)
                {
                    return None;
                }
                match argument {
                    TraitArgument::Binding(binding) => binding
                        .loc
                        .map(|template| binding.expand(&self.strings, template, instance)),
                    _ => None,
                }
            })
    }

    /// The trait declared under `name`, if any.
    #[must_use]
    pub fn trait_by_name(&self, name: &str) -> Option<TraitId> {
        self.strings
            .lookup_folded(name)
            .and_then(|symbol| self.lookups.traits.get(&symbol).copied())
    }

    /// The Template trait used when dispatching script keys. Resolve its
    /// folded name once with the other indexes, including after deserialization.
    #[must_use]
    pub fn template_trait(&self) -> Option<TraitId> {
        self.lookups.template_trait
    }

    /// The enum declared under `name`, if any.
    #[must_use]
    pub fn enum_by_name(&self, name: &str) -> Option<EnumId> {
        self.strings
            .lookup_folded(name)
            .and_then(|symbol| self.lookups.enums.get(&symbol).copied())
    }

    /// One type's information.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn type_info(&self, id: TypeId) -> &TypeInfo {
        &self.types[id.index()]
    }

    /// One trait's information.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn trait_info(&self, id: TraitId) -> &TraitInfo {
        &self.traits[id.index()]
    }

    /// One enum's information.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn enum_info(&self, id: EnumId) -> &EnumInfo {
        &self.enums[id.index()]
    }

    /// The origin of one compiled field, when it has one.
    #[must_use]
    pub fn provenance_of(&self, field: FieldId) -> Option<&Provenance> {
        self.provenance
            .binary_search_by_key(&field, |entry| entry.field)
            .ok()
            .map(|index| &self.provenance[index])
    }

    /// The file rule selecting `path`, if any, with the rule's index.
    ///
    /// The most specific matcher wins; equally specific matchers resolve to the
    /// last rule in entry-name order, mirroring the legacy catalog scan.
    #[must_use]
    pub fn file_rule(&self, path: &LogicalPath) -> Option<(usize, &FileRule)> {
        self.files
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.matcher.matches(path))
            .max_by_key(|(_, rule)| rule.matcher.specificity())
    }

    /// The root schema of the document at `path`, for roots that are schemas.
    #[must_use]
    pub fn root_schema(&self, path: &LogicalPath) -> Option<SchemaId> {
        match self.file_rule(path)?.1.root {
            RootRule::Schema(schema) => Some(schema),
            RootRule::Instance { .. } | RootRule::Opaque => None,
        }
    }

    /// What the document root at `path` holds.
    #[must_use]
    pub fn root_rule(&self, path: &LogicalPath) -> Option<&RootRule> {
        Some(&self.file_rule(path)?.1.root)
    }

    /// The shape of a field's value, for §3.2 dispatch.
    ///
    /// Quoted text remains scalar; only Template consumers interpret its content.
    #[must_use]
    pub fn shape(&self, field: FieldId) -> Option<Shape> {
        match self.field(field).value {
            FieldValue::Scalar(matcher) => self.matcher_shape(matcher),
            FieldValue::Block(_) | FieldValue::SelfBlock => Some(Shape::Block),
        }
    }

    fn matcher_shape(&self, matcher: MatcherId) -> Option<Shape> {
        match self.matcher(matcher) {
            Matcher::Union(alternatives) => {
                let mut shape = None;
                for alternative in alternatives {
                    let candidate = self.matcher_shape(*alternative)?;
                    match shape {
                        None => shape = Some(candidate),
                        Some(existing) if existing == candidate => {}
                        Some(_) => return None,
                    }
                }
                shape.or(Some(Shape::Scalar))
            }
            _ => Some(Shape::Scalar),
        }
    }

    /// Looks up a key in a schema: exact overloads of `shape` in written
    /// order, then the schema's patterns in written order.
    #[must_use]
    pub fn lookup(&self, schema: SchemaId, key: &str, shape: Shape) -> Candidates<'_> {
        let mut candidates = self.lookup_key(schema, key);
        candidates.shape = Some(shape);
        candidates
    }

    /// Exact dispatch entries only, with the ordinary shape filter.
    #[must_use]
    pub fn lookup_exact(&self, schema: SchemaId, key: &str, shape: Shape) -> Candidates<'_> {
        let mut candidates = self.lookup(schema, key, shape);
        candidates.patterns = [].iter();
        candidates
    }

    /// Exact overloads for this key followed by patterns, regardless of value
    /// shape. Unrelated exact literals cannot match and need no scalar search.
    #[must_use]
    pub fn lookup_key(&self, schema: SchemaId, key: &str) -> Candidates<'_> {
        let schema = self.schema(schema);
        let exact = self
            .strings
            .lookup_folded(key)
            .and_then(|symbol| schema.exact.get(&symbol))
            .map_or(&[][..], |fields| fields.as_ref());
        Candidates {
            ir: self,
            exact: exact.iter(),
            patterns: schema.patterns.iter(),
            shape: None,
        }
    }

    /// The schema a block-valued field lowers to, resolving `self` against the
    /// schema the field was matched in.
    #[must_use]
    pub fn child(&self, field: FieldId, current: SchemaId) -> Option<SchemaId> {
        match self.field(field).value {
            FieldValue::Block(schema) => Some(schema),
            FieldValue::SelfBlock => Some(current),
            FieldValue::Scalar(_) => None,
        }
    }

    /// All fields of a schema, deterministically
    /// ordered by [`FieldId`] — the completion surface.
    #[must_use]
    pub fn fields(&self, schema: SchemaId) -> Vec<FieldId> {
        let schema = self.schema(schema);
        let mut ids = Vec::with_capacity(schema.exact.len() + schema.patterns.len());
        for overloads in schema.exact.values() {
            ids.extend(overloads.iter().copied());
        }
        ids.extend(schema.patterns.iter().copied());
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Whether a scalar value matches a matcher.
    ///
    /// Decidable from the IR alone except for symbol-typed matchers, which
    /// delegate to `facts`.
    #[must_use]
    pub fn scalar_matches(
        &self,
        matcher: MatcherId,
        value: &str,
        facts: &impl SymbolFacts,
    ) -> bool {
        self.scalar_outcome(matcher, value, facts) == Some(true)
    }

    /// Three-valued matching: unfinished searches and missing unstable facts are unknown.
    pub fn scalar_outcome(
        &self,
        matcher: MatcherId,
        value: &str,
        facts: &impl SymbolFacts,
    ) -> Option<bool> {
        self.scalar_outcome_with_context(matcher, value, facts, &())
    }

    /// Context-aware scalar evaluation, including dependent schema projections.
    pub fn scalar_outcome_with_context(
        &self,
        matcher: MatcherId,
        value: &str,
        facts: &impl SymbolFacts,
        context: &impl crate::query::QueryContext,
    ) -> Option<bool> {
        let mut no_cancel = || false;
        let mut budget = crate::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
        crate::pattern::evaluate_with_context(
            self,
            matcher,
            value,
            &mut budget,
            &crate::query::QueryContextWithFacts::new(self, facts, context),
            &mut |id, text| self.scalar_primitive_outcome(id, text, facts),
        )
    }

    pub(crate) fn scalar_primitive_outcome(
        &self,
        id: MatcherId,
        text: &str,
        facts: &impl SymbolFacts,
    ) -> Option<bool> {
        let result = self.scalar_primitive(id, text, facts);
        if !result
            && !facts.facts_complete()
            && matches!(self.matcher(id), Matcher::Ref(_) | Matcher::Def { .. })
        {
            None
        } else {
            Some(result)
        }
    }

    fn scalar_primitive(&self, matcher: MatcherId, value: &str, facts: &impl SymbolFacts) -> bool {
        match self.matcher(matcher) {
            Matcher::Scalar | Matcher::Opaque | Matcher::Loc | Matcher::Path(_) | Matcher::Link => {
                !value.is_empty()
            }
            Matcher::Literal(text) => self.strings.resolve(*text).eq_ignore_ascii_case(value),
            Matcher::Pattern(_) | Matcher::Union(_) | Matcher::Query(_) => {
                unreachable!("container matchers use bounded search")
            }
            Matcher::Int { min, max } => int_matches(value, *min, *max),
            Matcher::Float { decimal, min, max } => float_matches(value, *decimal, *min, *max),
            Matcher::Bool => {
                let folded = value.to_ascii_lowercase();
                folded == "yes" || folded == "no"
            }
            Matcher::Date => is_eu4_date(value),
            Matcher::Ref(target) => match target {
                RefTarget::Type {
                    type_id,
                    subtype,
                    strip_prefix,
                } => {
                    let restored;
                    let name = if let Some(prefix) = strip_prefix {
                        restored = format!("{}{value}", self.strings.resolve(*prefix));
                        restored.as_str()
                    } else {
                        value
                    };
                    let name = self.type_info(*type_id).identifier(name);
                    subtype.map_or_else(
                        || facts.type_member(*type_id, &name),
                        |subtype| facts.type_subtype_member(*type_id, subtype, &name),
                    )
                }
            },
            Matcher::Def { type_id, .. } => facts.type_member(*type_id, value),
            Matcher::Enum { id } => self.enum_contains(*id, value),
            Matcher::Scope(scope) => self.scope_matches(*scope, value),
            Matcher::ScopedEnum { scope, id } => {
                self.enum_contains(*id, value) && self.scope_matches(*scope, value)
            }
        }
    }

    /// Whether `value` is a literal member of an enum.
    #[must_use]
    pub fn enum_contains(&self, id: EnumId, value: &str) -> bool {
        let info = self.enum_info(id);
        let Some(symbol) = self.strings.lookup_folded(value) else {
            return false;
        };
        if info.case_sensitive {
            info.rows
                .iter()
                .any(|row| row.name == symbol && self.strings.resolve(row.spelling) == value)
        } else {
            info.row(symbol).is_some()
        }
    }

    /// Only explicit built-ins resolve without a definition in a closed type.
    /// Authored examples and prefix notes are deliberately absent from this check.
    pub fn is_builtin_member(&self, id: TypeId, spelling: &str) -> bool {
        let info = self.type_info(id);
        if info.builtin.is_empty() {
            return false;
        }
        let name = info.identifier(spelling);
        info.builtin
            .iter()
            .any(|&symbol| info.same_name(&info.identifier(self.strings.resolve(symbol)), &name))
    }

    /// Look up a note for a known instance without treating the note as a declaration.
    pub fn symbol_doc(&self, kind: &str, name: &str) -> Option<&str> {
        self.type_doc(self.type_by_name(kind)?, name)
    }

    /// Looks up a known spelling without consulting workspace definitions.
    pub fn type_doc(&self, id: TypeId, name: &str) -> Option<&str> {
        let info = self.type_info(id);
        if info.docs.is_empty() && info.doc_prefixes.is_empty() {
            return None;
        }
        let name = info.identifier(name);
        self.lookup_doc(&info.docs, info.case_sensitive, &name)
            .or_else(|| {
                info.doc_prefixes.iter().find_map(|&(prefix, doc)| {
                    let prefix = self.strings.resolve(prefix);
                    info.same_name(name.get(..prefix.len())?, prefix)
                        .then(|| self.strings.resolve(doc))
                })
            })
    }

    /// Look up a parameter of an already identified script. The script follows
    /// its namespace's policy, while parameter substitutions match exact case.
    pub fn parameter_doc(
        &self,
        kind: &str,
        script: &str,
        parameter: &str,
        value: Option<&str>,
    ) -> Option<&str> {
        let info = self.type_info(self.type_by_name(kind)?);
        if info.parameter_docs.is_empty() {
            return None;
        }
        let key = self.doc_key(info.case_sensitive, &info.identifier(script))?;
        match info.parameter_docs.get(&key)? {
            ParameterDocs::Inline(notes) => self.lookup_doc(notes, true, parameter),
            ParameterDocs::Schema(schema) => {
                let fields = self
                    .schema(*schema)
                    .exact
                    .get(&self.strings.lookup_folded(parameter)?)?;
                fields.iter().find_map(|&id| {
                    let field = self.field(id);
                    if !matches!(self.matcher(field.key), Matcher::Literal(name)
                        if self.strings.resolve(*name) == parameter)
                    {
                        return None;
                    }
                    if let (Some(value), FieldValue::Scalar(matcher)) = (value, field.value)
                        && let Some(note) = self.member_doc(matcher, value)
                    {
                        return Some(note);
                    }
                    field.doc.map(|text| self.strings.resolve(text))
                })
            }
        }
    }

    fn doc_key(&self, exact: bool, name: &str) -> Option<Symbol> {
        if exact {
            self.strings.lookup_verbatim(name)
        } else {
            self.strings.lookup_folded(name)
        }
    }

    fn lookup_doc(&self, docs: &BTreeMap<Symbol, Symbol>, exact: bool, name: &str) -> Option<&str> {
        if docs.is_empty() {
            return None;
        }
        let key = self.doc_key(exact, name)?;
        docs.get(&key).map(|text| self.strings.resolve(*text))
    }

    /// A hover hint for a spelling that did not match any field in this block.
    pub fn unmatched_key_doc(&self, schema: SchemaId, spelling: &str) -> Option<&str> {
        self.schema(schema)
            .unmatched_key_docs
            .iter()
            .find_map(|&(key, doc)| {
                (self.strings.resolve(key) == spelling).then(|| self.strings.resolve(doc))
            })
    }

    /// Returns the note for this member, preserving the enum's case policy.
    pub fn enum_doc(&self, id: EnumId, spelling: &str) -> Option<&str> {
        let info = self.enum_info(id);
        self.lookup_doc(&info.docs, info.case_sensitive, spelling)
    }

    /// A spelling-specific note for a matched key or value. When a union has
    /// multiple applicable notes, keep the first in the rule's written order.
    pub fn member_doc(&self, matcher: MatcherId, spelling: &str) -> Option<&str> {
        match self.matcher(matcher) {
            Matcher::Enum { id } | Matcher::ScopedEnum { id, .. } => self.enum_doc(*id, spelling),
            Matcher::Def { type_id, .. } => self.type_doc(*type_id, spelling),
            Matcher::Ref(RefTarget::Type {
                type_id,
                strip_prefix,
                ..
            }) => {
                if let Some(prefix) = strip_prefix {
                    let info = self.type_info(*type_id);
                    if info.docs.is_empty() && info.doc_prefixes.is_empty() {
                        return None;
                    }
                    self.type_doc(
                        *type_id,
                        &format!("{}{spelling}", self.strings.resolve(*prefix)),
                    )
                } else {
                    self.type_doc(*type_id, spelling)
                }
            }
            Matcher::Union(items) => items.iter().find_map(|id| self.member_doc(*id, spelling)),
            _ => None,
        }
    }

    /// Optional display keys contributed by an exact field or a matched enum member.
    pub fn field_localisation_keys(
        &self,
        id: FieldId,
        is_key: bool,
        spelling: &str,
    ) -> Vec<(Option<&str>, String)> {
        let field = self.field(id);
        let matcher = if is_key {
            if let Some(key) = field.key_loc {
                return vec![(None, self.strings.resolve(key).to_owned())];
            }
            field.key
        } else if let FieldValue::Scalar(matcher) = field.value {
            matcher
        } else {
            return Vec::new();
        };
        let mut keys = Vec::new();
        self.enum_localisation_keys(matcher, spelling, &mut keys);
        keys
    }

    fn enum_localisation_keys<'a>(
        &'a self,
        matcher: MatcherId,
        spelling: &str,
        keys: &mut Vec<(Option<&'a str>, String)>,
    ) {
        match self.matcher(matcher) {
            Matcher::Enum { id } => {
                let info = self.enum_info(*id);
                if info.localisation.is_empty() {
                    return;
                }
                let Some(row) = self
                    .strings
                    .lookup_folded(spelling)
                    .and_then(|symbol| info.row(symbol))
                else {
                    return;
                };
                let member = self.strings.resolve(info.rows[row].spelling);
                keys.extend(info.localisation.iter().map(|(label, template)| {
                    (
                        Some(self.strings.resolve(*label)),
                        expand_key_template(self.strings.resolve(*template), member),
                    )
                }));
            }
            Matcher::Union(items) => {
                for item in items {
                    self.enum_localisation_keys(*item, spelling, keys);
                }
            }
            _ => {}
        }
    }

    /// Whether an actual scope satisfies an expected scope, including declared overrides.
    #[must_use]
    pub fn scopes_compatible(&self, actual: Symbol, expected: Symbol) -> bool {
        actual == expected
            || self.strings.resolve(actual) == "any"
            || self.strings.resolve(expected) == "any"
            || self.scopes.compat.contains(&(actual, expected))
    }

    /// Whether a scope expression matches the named scope type.
    ///
    /// Decidable from the IR when the value is the scope type itself or a
    /// plain link name (through the scope model). A register or a template
    /// link has no statically known scope, so it does not match — the same
    /// under-granting rule as [`SymbolFacts`].
    #[must_use]
    pub fn scope_matches(&self, expected: Option<Symbol>, value: &str) -> bool {
        let Some(symbol) = self.strings.lookup_folded(value) else {
            return false;
        };
        if expected.is_none() {
            return self.scopes.types.contains(&symbol)
                || self.scopes.link(&self.strings, symbol).is_some();
        }
        if expected.is_some_and(|expected| self.scopes_compatible(symbol, expected)) {
            return true;
        }
        if let Some(link) = self.scopes.link(&self.strings, symbol) {
            return match link.to {
                ScopeRef::Any => true,
                ScopeRef::Type(actual) => {
                    expected.is_some_and(|expected| self.scopes_compatible(actual, expected))
                }
            };
        }
        false
    }
}
