//! HIR data model and read-only accessors.

use std::sync::Arc;

use parser::ParsedFile;
use rules::ir::{FieldIds, SchemaId, SubtypeSet};
use text::{TextRange, TextSize};

/// A conservative semantic scope value.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Scope {
    /// No scope is known yet; later analysis must avoid cascading errors.
    Unknown,
    /// The root scope of a file.
    Root,
}

/// A conservative set of possible game scopes.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ScopeValue {
    /// One or more statically known scope spellings. The list is shared
    /// (`ScopeState` clones once per scope fact, so the spellings themselves
    /// must not reallocate per clone).
    Known(std::sync::Arc<[std::sync::Arc<str>]>),
    /// Lowering lacks enough information to determine the scope.
    Unknown,
    /// The rules prove that no scope is valid.
    Invalid,
}

impl ScopeValue {
    /// A single known scope spelling.
    #[must_use]
    pub fn known_single(name: &str) -> Self {
        Self::Known(std::sync::Arc::from([std::sync::Arc::from(name)]))
    }

    /// Known scope spellings from owned strings.
    #[must_use]
    pub fn known(names: impl IntoIterator<Item = String>) -> Self {
        Self::Known(
            names
                .into_iter()
                .map(std::sync::Arc::from)
                .collect::<std::sync::Arc<[_]>>(),
        )
    }
}

/// A scope snapshot. Schemas, properties and descendants can retain the same
/// registers. Writing through a snapshot detaches just that snapshot.
#[derive(Clone, Eq, PartialEq, Hash)]
pub struct ScopeState(Arc<ScopeRegisters>);

/// Scope registers accessible through [`ScopeState`].
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ScopeRegisters {
    /// Scope at the semantic root.
    pub root: ScopeValue,
    /// Current scope stack, with the active scope first.
    pub current: Vec<ScopeValue>,
    /// FROM registers, nearest first.
    pub from: Vec<ScopeValue>,
    /// PREV/previous registers, nearest first.
    pub previous: Vec<ScopeValue>,
    /// Type of a guarded local link if it resolves. Kept in the caller state
    /// so two otherwise identical scripted calls cannot share this evidence.
    /// This does not assert that the named object exists.
    pub guarded_links: Option<Arc<std::collections::BTreeMap<String, ScopeValue>>>,
}

impl ScopeState {
    /// Creates a snapshot for an explicit register set.
    #[must_use]
    pub fn new(registers: ScopeRegisters) -> Self {
        Self(Arc::new(registers))
    }

    pub fn initial(scope: ScopeValue) -> Self {
        Self::new(ScopeRegisters {
            root: scope.clone(),
            current: vec![scope],
            from: Vec::new(),
            previous: Vec::new(),
            guarded_links: None,
        })
    }

    pub(crate) fn push_current(&mut self, value: ScopeValue) {
        let registers = Arc::make_mut(&mut self.0);
        let previous = registers
            .current
            .first()
            .cloned()
            .unwrap_or(ScopeValue::Unknown);
        registers.previous.insert(0, previous);
        registers.current.insert(0, value);
    }
}

impl std::ops::Deref for ScopeState {
    type Target = ScopeRegisters;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ScopeState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl std::fmt::Debug for ScopeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopeState")
            .field("root", &self.root)
            .field("current", &self.current)
            .field("from", &self.from)
            .field("previous", &self.previous)
            .field("guarded_links", &self.guarded_links)
            .finish()
    }
}

/// Cached semantic root context and initial scope for one source property.
#[derive(Clone, Eq, PartialEq)]
pub struct ScopeFact {
    /// Exact key range that identifies the semantic root.
    pub range: TextRange,
    data: Arc<ScopeFactData>,
}

/// The scope of a property, independent of the position at which it occurs.
/// These fields are accessible on a [`ScopeFact`] through `Deref`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScopeFactData {
    /// Semantic rule context, such as `effect` or `type:event`.
    pub context: String,
    /// Semantic parent path at this property after context resets and transparent wrappers.
    pub parent_path: Vec<String>,
    /// Initial persistent scope registers for this root.
    pub state: ScopeState,
    /// Scope registers after this property applies its statically selected transition, when the
    /// lowering can prove one. `None` means that the property is not a known transition or has
    /// competing alternatives; consumers should keep the scope conservative in that case.
    pub transition: Option<ScopeState>,
}

impl ScopeFact {
    /// Associates a semantic scope with the key at `range`.
    #[must_use]
    pub fn new(range: TextRange, data: ScopeFactData) -> Self {
        Self {
            range,
            data: Arc::new(data),
        }
    }

    pub(crate) fn for_property(
        range: TextRange,
        context: &str,
        state: &ScopeState,
        transition: Option<std::borrow::Cow<'_, ScopeState>>,
        recent: &[Self],
    ) -> Self {
        // Siblings and repeated blocks often share both register states.
        // Compare the actual transition so even dynamic links, guard changes
        // and sibling-dependent choices retain their own semantics.
        if let Some(previous) = recent.iter().rev().take(8).find(|fact| {
            fact.context == context
                && fact.parent_path.is_empty()
                && fact.state == *state
                && fact.transition.as_ref() == transition.as_deref()
        }) {
            return Self {
                range,
                data: previous.data.clone(),
            };
        }
        Self::new(
            range,
            ScopeFactData {
                context: context.to_owned(),
                parent_path: Vec::new(),
                state: state.clone(),
                transition: transition.map(std::borrow::Cow::into_owned),
            },
        )
    }
}

impl std::ops::Deref for ScopeFact {
    type Target = ScopeFactData;

    fn deref(&self) -> &Self::Target {
        &self.data
    }
}

impl std::ops::DerefMut for ScopeFact {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.data)
    }
}

impl std::fmt::Debug for ScopeFact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopeFact")
            .field("range", &self.range)
            .field("context", &self.context)
            .field("parent_path", &self.parent_path)
            .field("state", &self.state)
            .field("transition", &self.transition)
            .finish()
    }
}

/// A schema active over one block (or the complete document root).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaFact {
    /// Block value range, or whole-file range for the root schema.
    pub range: TextRange,
    /// Compiled schema selected by Rules IR.
    pub schema: SchemaId,
    /// Subtypes proved for this block's owning symbol instance.
    pub subtypes: SubtypeSet,
    /// Scope and register state at this block.
    pub state: ScopeState,
}

/// The Rules IR field candidates selected for one property key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FieldFact {
    /// Exact property key range.
    pub range: TextRange,
    /// Parent schema used for lookup.
    pub schema: SchemaId,
    /// Applicable field overloads or pattern candidates.
    pub fields: FieldIds,
    /// Subtypes proved at the property.
    pub subtypes: SubtypeSet,
}

/// One scalar value attached directly to a property.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirScalar {
    /// Logical scalar text; quoted strings decode quote and backslash escapes once.
    pub value: Arc<str>,
    /// Exact source range including quotes when present.
    pub range: TextRange,
    /// Whether the value was written as a quoted string literal.
    pub quoted: bool,
}

/// A property fact retained independently of game-specific interpretation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirProperty {
    /// Exact spelling, shared with the final component of the property path.
    pub key: Arc<str>,
    /// Exact key range.
    pub key_range: TextRange,
    /// Full property range.
    pub range: TextRange,
    /// Operator spelling, such as `=` or `!=`, when recovered by the parser.
    pub operator: Option<std::borrow::Cow<'static, str>>,
    /// Key spellings from the document root, including this key. Descendants
    /// share ancestor spellings. Value edits share the whole path.
    pub path: Arc<[Arc<str>]>,
    /// Whether this property is a direct document child.
    pub top_level: bool,
    /// Exact value-wrapper range, when parsing recovered a value.
    pub value_range: Option<TextRange>,
    /// Direct scalar value, when the value is not only a block.
    pub scalar: Option<HirScalar>,
}

/// One localisation definition produced by the localisation frontend.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirLocalisationEntry {
    /// Localisation key spelling.
    pub name: String,
    /// Full entry range.
    pub range: TextRange,
    /// Exact key range.
    pub name_range: TextRange,
}

/// Attribute-key summary retained for one profile-interpreted definition whose
/// rule asked for retention. Keys are the body's direct property keys, as
/// written, in source order.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DefinitionAttributes {
    /// Dynamic symbol kind matching the HIR definition.
    pub kind: Arc<str>,
    /// Definition name as written in source.
    pub name: String,
    /// Full range of the owning symbol definition.
    pub definition_range: TextRange,
    /// Direct body property keys in source order, as written.
    pub attribute_keys: Vec<Arc<str>>,
    /// Proven subtypes of this symbol instance when lowered from Rules IR.
    pub subtypes: Vec<Arc<str>>,
    /// The saved object, only for typed scalar definitions that capture scope.
    pub capture: Option<Arc<rules::ir::ScopeCapture>>,
}

/// One profile-interpreted symbol definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirDefinition {
    /// Stable workspace symbol kind.
    pub kind: Arc<str>,
    /// Declared symbol spelling.
    pub name: String,
    /// Full declaration range.
    pub range: TextRange,
    /// Exact range that supplies the symbol name.
    pub selection_range: TextRange,
}

/// One profile- or category-interpreted symbol reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirReference {
    /// Sparse sender information for types that read their caller's ROOT.
    pub dispatch: Option<Box<rules::ir::ScopeDispatch>>,
    /// Stable target symbol kind.
    pub kind: Arc<str>,
    /// Referenced symbol spelling.
    pub name: String,
    /// Exact source range of the reference.
    pub range: TextRange,
    /// Interpretation layer that emitted this reference.
    pub origin: HirReferenceOrigin,
    /// Required subtype when the target is a qualified Rules IR type reference.
    pub subtype: Option<Arc<str>>,
}

/// One parser recovery node retained instead of being silently discarded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirUnknownConstruct {
    /// Exact source range occupied by the recovery node.
    pub range: TextRange,
}

/// One `[[name] ... ]` or `[[!name] ... ]` conditional parameter block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirParameterConditional {
    /// Parameter spelling without the optional `!`.
    pub name: String,
    /// Whether the block applies when the parameter is undefined.
    pub negated: bool,
    /// Full conditional block range.
    pub range: TextRange,
    /// Exact condition range, including `!` when present.
    pub condition_range: TextRange,
    /// Exact parameter-name range, excluding `!`.
    pub name_range: TextRange,
}

/// One parameter inferred within a scripted definition block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirParameterDefinition {
    /// Parameter spelling without delimiters.
    pub name: String,
    /// First occurrence that establishes the inferred parameter.
    pub range: TextRange,
    /// Exact range of the parameter name.
    pub name_range: TextRange,
    /// Top-level scripted definition that owns this local parameter.
    pub owner_range: TextRange,
    /// Delimiter used by substitution occurrences.
    pub delimiter: char,
}

/// The syntax form that uses a local parameter.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HirParameterReferenceKind {
    /// A delimited substitution in a scalar value such as `value = $NAME$`.
    Substitution,
    /// A delimited substitution that supplies a property key or scope register.
    KeySubstitution,
    /// A delimited substitution embedded in quoted script text.
    OpaqueTextSubstitution,
    /// A conditional block such as `[[NAME] ... ]`.
    Conditional,
}

/// One use of a parameter within a scripted definition block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HirParameterReference {
    /// Referenced parameter spelling without delimiters or `!`.
    pub name: String,
    /// Full substitution or condition range.
    pub range: TextRange,
    /// Exact range of the parameter name.
    pub name_range: TextRange,
    /// Top-level scripted definition that owns this local reference.
    pub owner_range: TextRange,
    /// Source syntax form.
    pub kind: HirParameterReferenceKind,
}

pub use rules::template::{
    Template, TemplateConditional, TemplateFragment, TemplateItem, TemplateProperty, TemplateToken,
    TemplateValue,
};

/// The interpretation layer that emitted a HIR reference.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HirReferenceOrigin {
    /// A precise property matcher from the selected game profile.
    Profile,
    /// A value selected by a first-party semantic rule.
    Semantic,
    /// A workspace-symbol value selected by a first-party semantic rule.
    ///
    /// These references are kept separate from ordinary semantic values because the analysis
    /// layer can omit unresolved typed values from its navigation view while retaining the
    /// semantic validator's more precise value diagnostic.
    SemanticTyped,
    /// A possible typed reference below an unbound scope key. Navigation can
    /// use it, but the invocation determines the consuming field and severity.
    UnboundScope,
    /// A concrete scripted-effect or scripted-trigger invocation selected by dynamic-definition metadata.
    DynamicDefinition,
    /// A required type-instance localisation mapping expanded from a first-party template.
    DerivedLocalisation,
    /// A potential localisation reference in a field that also accepts literal text.
    OptionalLocalisation,
    /// A type-instance icon mapping expanded from a first-party icon binding.
    DerivedSprite,
    /// A conservative bare value associated with the file category.
    Category,
}

// A value-only edit can retain all semantic tables as one immutable unit.
// Only range changes or removal of provisional facts require a private copy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SemanticFacts {
    pub(super) overload_facts: Vec<crate::block_checking::OverloadFact>,
    pub(super) definitions: Vec<HirDefinition>,
    pub(super) references: Vec<HirReference>,
    pub(super) scope_facts: Vec<ScopeFact>,
    pub(super) schema_facts: Vec<SchemaFact>,
    pub(super) field_facts: Vec<FieldFact>,
    pub(super) parameter_definitions: Vec<HirParameterDefinition>,
    pub(super) parameter_references: Vec<HirParameterReference>,
    pub(super) dynamic_templates: Vec<Template>,
    pub(super) definition_attributes: Vec<DefinitionAttributes>,
    pub(super) binding_references: Vec<HirReference>,
    pub(super) runtime_parameter_guards: Vec<(TextRange, Option<TextRange>)>,
}

#[derive(Debug, Default)]
pub(super) struct DefinitionOrder {
    by_name: std::sync::OnceLock<Box<[usize]>>,
    by_range: std::sync::OnceLock<Option<Box<[usize]>>>,
}

fn folded_name_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    // Length alone distinguishes many names with a shared prefix.
    left.len().cmp(&right.len()).then_with(|| {
        left.bytes()
            .map(|b| b.to_ascii_lowercase())
            .cmp(right.bytes().map(|b| b.to_ascii_lowercase()))
    })
}

/// A lowered file handle.
#[derive(Clone, Debug)]
pub struct HirFile {
    pub(super) facts: Arc<SemanticFacts>,
    pub(super) logical_path: Option<text::LogicalPath>,
    // Built on demand for captures and incoming calls. Discarding facts
    // invalidates the positions, while range-only edits preserve them.
    pub(super) definition_order: std::sync::OnceLock<Arc<DefinitionOrder>>,
    pub(super) dispatch_order: std::sync::OnceLock<Arc<[usize]>>,
    pub(super) root_inputs: Option<crate::lowering::replay::RootInputs>,
    pub(super) symbol_reads: Option<Arc<crate::memo::Receipts>>,
    pub(super) analysis_coverage: crate::analysis::AnalysisCoverage,
    pub(super) syntax: Arc<ParsedFile>,
    pub(super) scope: Scope,
    pub(super) properties: Arc<Vec<HirProperty>>,
    pub(super) localisation_entries: Arc<Vec<HirLocalisationEntry>>,
    pub(super) bare_values: Arc<Vec<HirScalar>>,
    pub(super) unknown_constructs: Arc<Vec<HirUnknownConstruct>>,
    pub(super) parameter_conditionals: Arc<Vec<HirParameterConditional>>,
    pub(super) uses_ir: bool,
    pub(super) symbol_facts_dependency: bool,
}

// Read receipts are reuse metadata. A memo hit can record a smaller read set
// than a cold evaluation while producing the same semantic model.
impl PartialEq for HirFile {
    fn eq(&self, other: &Self) -> bool {
        self.logical_path == other.logical_path
            && self.analysis_coverage == other.analysis_coverage
            && self.facts == other.facts
            && self.syntax == other.syntax
            && self.scope == other.scope
            && self.properties == other.properties
            && self.localisation_entries == other.localisation_entries
            && self.bare_values == other.bare_values
            && self.unknown_constructs == other.unknown_constructs
            && self.parameter_conditionals == other.parameter_conditionals
            && self.uses_ir == other.uses_ir
            && self.symbol_facts_dependency == other.symbol_facts_dependency
    }
}
impl Eq for HirFile {}

impl HirFile {
    /// Logical source path used for registration order. Anonymous fragments
    /// can originate outside a workspace listing.
    #[must_use]
    pub fn logical_path(&self) -> Option<&text::LogicalPath> {
        self.logical_path.as_ref()
    }

    /// Checks whether a model lowered under the same source/rules context can
    /// be reused with a new immutable facts view. Negative reads are checked too.
    pub fn symbol_facts_match(&self, facts: &dyn rules::ir::SymbolFacts) -> bool {
        self.symbol_reads.as_ref().is_some_and(|reads| {
            reads
                .validate_and_replay(facts, &mut || Ok::<(), std::convert::Infallible>(()))
                .expect("infallible checkpoint")
        })
    }

    /// Correlated whole-container overload selections and unresolved alternatives.
    pub fn overload_facts(&self) -> &[crate::block_checking::OverloadFact] {
        &self.facts.overload_facts
    }

    /// Coverage of generated semantic facts and represented Template declarations.
    pub fn analysis_coverage(&self) -> &crate::analysis::AnalysisCoverage {
        &self.analysis_coverage
    }

    /// Retains a related transaction frontier without discarding independent evidence.
    pub fn merge_analysis_coverage(&mut self, coverage: &crate::analysis::AnalysisCoverage) {
        self.analysis_coverage.merge(coverage);
        self.root_inputs = None;
    }

    /// Removes facts whose dispatch depends on a failed discovery transaction.
    /// Syntax and unconditional declarations remain available for editing.
    pub fn discard_facts_in_ranges(&mut self, ranges: &[text::TextRange]) {
        self.root_inputs = None;
        self.definition_order.take();
        self.dispatch_order.take();
        let inside = |range: text::TextRange| {
            ranges
                .iter()
                .any(|parent| parent.start() <= range.start() && range.end() <= parent.end())
        };
        let facts = Arc::make_mut(&mut self.facts);
        facts.definitions.retain(|def| !inside(def.range));
        facts
            .references
            .retain(|reference| !inside(reference.range));
        facts
            .binding_references
            .retain(|reference| !inside(reference.range));
        facts
            .definition_attributes
            .retain(|attrs| !inside(attrs.definition_range));
        facts
            .dynamic_templates
            .retain(|template| !inside(template.definition_range));
    }

    /// Whether lowering consulted workspace symbols, including missing symbols.
    /// Files without such reads can reuse their shard during symbol-fact replay.
    #[must_use]
    pub const fn depends_on_symbol_facts(&self) -> bool {
        self.symbol_facts_dependency
    }

    /// Whether this file was lowered through the compiled Rules IR path.
    #[must_use]
    pub const fn uses_ir(&self) -> bool {
        self.uses_ir
    }

    /// Complete trait binding references for hover, including optional mappings.
    #[must_use]
    pub fn binding_references_for_hover(&self) -> &[HirReference] {
        &self.facts.binding_references
    }
    /// Returns the source syntax handle.
    #[must_use]
    pub fn syntax(&self) -> &ParsedFile {
        &self.syntax
    }

    /// Returns the conservative file scope.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// Returns lowered properties in source order.
    #[must_use]
    pub fn properties(&self) -> &[HirProperty] {
        &self.properties
    }

    /// Pairs source properties with the same exact field selected by
    /// [`Self::field_fact_at`]. Both tables are in key-range order, so a
    /// complete validation pass only advances through each table once.
    pub fn properties_with_fields(
        &self,
    ) -> impl ExactSizeIterator<Item = (&HirProperty, Option<&FieldFact>)> {
        let mut remaining = self.field_facts();
        self.properties().iter().map(move |property| {
            let range = property.key_range;
            while let Some((first, rest)) = remaining.split_first()
                && first.range < range
            {
                remaining = rest;
            }
            let field = match remaining {
                // Ambiguous branches can retain different facts at one key.
                // Keep exactly the tie break of an individual lookup.
                [first, second, ..] if first.range == range && second.range == range => {
                    self.field_fact_at(range)
                }
                [first, ..] if first.range == range => Some(first),
                _ => None,
            };
            (property, field)
        })
    }

    /// Finds the first property with this exact key range in source order.
    #[must_use]
    pub fn property_at_key_range(&self, range: TextRange) -> Option<&HirProperty> {
        let index = self
            .properties
            .partition_point(|property| property.key_range < range);
        self.properties
            .get(index)
            .filter(|property| property.key_range == range)
    }

    /// Returns properties fully contained in `range`, in source order.
    /// Source-ordered starts bound the search to this part of the document.
    pub fn properties_in_range(
        &self,
        range: TextRange,
    ) -> impl DoubleEndedIterator<Item = &HirProperty> + Clone {
        let first = self
            .properties
            .partition_point(|property| property.range.start() < range.start());
        let last = self
            .properties
            .partition_point(|property| property.range.start() <= range.end());
        self.properties[first..last]
            .iter()
            .filter(move |property| property.range.end() <= range.end())
    }

    /// Returns localisation definitions in source order.
    #[must_use]
    pub fn localisation_entries(&self) -> &[HirLocalisationEntry] {
        &self.localisation_entries
    }

    /// Returns scalar value tokens, including quoted list items, that are not property keys.
    #[must_use]
    pub fn bare_values(&self) -> &[HirScalar] {
        &self.bare_values
    }

    /// Walk every scalar token in source order, including assigned values.
    /// Pair direct assignments with their property by exact source range.
    /// Other values can still belong to nested, unrecognized blocks.
    pub fn values_with_assignment(
        &self,
    ) -> impl ExactSizeIterator<Item = (&HirScalar, Option<&HirProperty>)> {
        let mut properties = self.properties().iter().peekable();
        let mut preceding = None;
        self.bare_values().iter().map(move |value| {
            while let Some(property) =
                properties.next_if(|p| p.key_range.start() < value.range.start())
            {
                preceding = Some(property);
            }
            let assigned =
                preceding.filter(|p| p.scalar.as_ref().is_some_and(|s| s.range == value.range));
            (value, assigned)
        })
    }

    /// Returns profile-interpreted definitions in deterministic source order.
    #[must_use]
    pub fn definitions(&self) -> &[HirDefinition] {
        &self.facts.definitions
    }

    // Both orders are stable for duplicate names and for multiple symbols
    // originating at a single template call. Range rebasing preserves order.
    fn definition_order(&self) -> &DefinitionOrder {
        self.definition_order.get_or_init(Default::default)
    }

    /// Candidates in declaration order. Apply the type's case sensitivity
    /// and namespace rules after this ASCII-insensitive search.
    pub fn definitions_named_ignore_ascii_case(
        &self,
        name: &str,
    ) -> impl Iterator<Item = &HirDefinition> {
        let defs = self.definitions();
        let indices = self.definition_order().by_name.get_or_init(|| {
            let mut by_name: Vec<_> = (0..defs.len()).collect();
            by_name.sort_by(|&i, &j| folded_name_cmp(&defs[i].name, &defs[j].name));
            by_name.into_boxed_slice()
        });
        let start = indices.partition_point(|&i| folded_name_cmp(&defs[i].name, name).is_lt());
        indices[start..]
            .iter()
            .map(|&i| &defs[i])
            .take_while(move |d| d.name.eq_ignore_ascii_case(name))
    }

    /// Attribute summaries for every definition at this range in their
    /// original order, including summaries projected from templates.
    pub fn definition_attributes_at(
        &self,
        range: TextRange,
    ) -> impl Iterator<Item = &DefinitionAttributes> {
        let attrs = self.definition_attributes();
        let order = self.definition_order().by_range.get_or_init(|| {
            if attrs.is_sorted_by_key(|a| a.definition_range) {
                return None;
            }
            let mut indices: Vec<_> = (0..attrs.len()).collect();
            indices.sort_by_key(|&i| attrs[i].definition_range);
            Some(indices.into_boxed_slice())
        });
        let start = match order {
            Some(indices) => indices.partition_point(|&i| attrs[i].definition_range < range),
            None => attrs.partition_point(|a| a.definition_range < range),
        };
        (start..attrs.len())
            .map(move |i| &attrs[order.as_ref().map_or(i, |indices| indices[i])])
            .take_while(move |a| a.definition_range == range)
    }

    /// Finds every definition whose selected name spans exactly this range.
    /// Script lowering orders names by start offset. Multiple kinds or lengths
    /// can share a start. Localisation entries are appended separately.
    pub fn definitions_at_selection(
        &self,
        range: TextRange,
    ) -> impl Iterator<Item = &HirDefinition> {
        let script = self.syntax().format() == parser::FileFormat::Script;
        let first = if script {
            self.facts
                .definitions
                .partition_point(|d| d.selection_range.start() < range.start())
        } else {
            0
        };
        self.facts.definitions[first..]
            .iter()
            .take_while(move |d| !script || d.selection_range.start() == range.start())
            .filter(move |d| d.selection_range == range)
    }

    /// Returns retained attribute-key summaries in deterministic source order.
    #[must_use]
    pub fn definition_attributes(&self) -> &[DefinitionAttributes] {
        &self.facts.definition_attributes
    }

    /// Returns profile- and category-interpreted references in deterministic source order.
    #[must_use]
    pub fn references(&self) -> &[HirReference] {
        &self.facts.references
    }

    /// Context retained even in an index without the navigation references.
    pub fn scope_dispatches(&self) -> impl Iterator<Item = &rules::ir::ScopeDispatch> {
        self.facts
            .references
            .iter()
            .filter_map(|r| r.dispatch.as_deref())
    }

    /// Finds callers of an already-canonical target, in source order just
    /// like filtering `scope_dispatches`. Repeated lookups avoid rescanning
    /// unrelated references in the same immutable overlay.
    pub fn scope_dispatches_for(
        &self,
        target: &(String, String),
    ) -> impl Iterator<Item = &rules::ir::ScopeDispatch> {
        let references = &self.facts.references;
        let site = move |&i: &usize| references[i].dispatch.as_deref().expect("indexed dispatch");
        let sorted = self.dispatch_order.get_or_init(|| {
            let mut positions = references
                .iter()
                .enumerate()
                .filter_map(|(i, r)| r.dispatch.is_some().then_some(i))
                .collect::<Vec<_>>();
            positions.sort_by_key(|i| &site(i).target);
            Arc::from(positions)
        });
        let start = sorted.partition_point(|i| &site(i).target < target);
        sorted[start..]
            .iter()
            .map(site)
            .take_while(move |d| &d.target == target)
    }

    /// Returns cached semantic-root scope facts in source order.
    #[must_use]
    pub fn scope_facts(&self) -> &[ScopeFact] {
        &self.facts.scope_facts
    }

    /// Returns all compiled schema facts in source order.
    #[must_use]
    pub fn schema_facts(&self) -> &[SchemaFact] {
        &self.facts.schema_facts
    }

    /// Finds the most deeply nested schema fact containing `position`.
    #[must_use]
    pub fn schema_at(&self, position: TextSize) -> Option<&SchemaFact> {
        self.facts
            .schema_facts
            .iter()
            .filter(|fact| fact.range.start() <= position && position <= fact.range.end())
            .min_by_key(|fact| fact.range.len())
    }

    /// Returns field facts, including keys mapped from quoted scripts.
    #[must_use]
    pub fn field_facts(&self) -> &[FieldFact] {
        &self.facts.field_facts
    }

    /// Finds Rules IR field candidates for an exact property key range.
    #[must_use]
    pub fn field_fact_at(&self, range: TextRange) -> Option<&FieldFact> {
        self.facts
            .field_facts
            .binary_search_by_key(&range, |fact| fact.range)
            .ok()
            .map(|index| &self.facts.field_facts[index])
    }

    /// Finds a cached scope fact in logarithmic time by exact key range and context.
    #[must_use]
    pub fn scope_fact(&self, range: TextRange, context: &str) -> Option<&ScopeFact> {
        let first = self
            .facts
            .scope_facts
            .partition_point(|fact| fact.range < range);
        self.facts.scope_facts[first..]
            .iter()
            .take_while(|fact| fact.range == range)
            .find(|fact| fact.context.eq_ignore_ascii_case(context))
    }

    /// Finds the cached scope fact at an exact key range regardless of semantic context.
    #[must_use]
    pub fn scope_fact_at(&self, range: TextRange) -> Option<&ScopeFact> {
        let first = self
            .facts
            .scope_facts
            .partition_point(|fact| fact.range < range);
        self.facts
            .scope_facts
            .get(first)
            .filter(|fact| fact.range == range)
    }

    /// Returns parser recovery constructs in source order.
    #[must_use]
    pub fn unknown_constructs(&self) -> &[HirUnknownConstruct] {
        &self.unknown_constructs
    }

    /// Returns conditional parameter blocks in source order.
    #[must_use]
    pub fn parameter_conditionals(&self) -> &[HirParameterConditional] {
        &self.parameter_conditionals
    }

    /// A guarded statement inside a block may disappear at a call site, even
    /// when none of the statement's keys or values contain a substitution.
    pub fn has_parameter_conditional_in(&self, range: TextRange) -> bool {
        let first = self
            .parameter_conditionals
            .partition_point(|c| c.range.start() < range.start());
        self.parameter_conditionals[first..]
            .iter()
            .take_while(|guard| guard.range.start() <= range.end())
            .any(|guard| guard.range.end() <= range.end())
    }

    /// Returns inferred local parameter definitions in source order.
    #[must_use]
    pub fn parameter_definitions(&self) -> &[HirParameterDefinition] {
        &self.facts.parameter_definitions
    }

    /// Iterates inferred definitions owned by one top-level scripted definition.
    pub fn parameter_definitions_for_owner(
        &self,
        owner_range: TextRange,
    ) -> impl Iterator<Item = &HirParameterDefinition> {
        let first = self
            .facts
            .parameter_definitions
            .partition_point(|definition| definition.range.start() < owner_range.start());
        self.facts.parameter_definitions[first..]
            .iter()
            .take_while(move |definition| definition.range.start() < owner_range.end())
            .filter(move |definition| definition.owner_range == owner_range)
    }

    /// Returns local parameter uses in source order.
    #[must_use]
    pub fn parameter_references(&self) -> &[HirParameterReference] {
        &self.facts.parameter_references
    }

    /// Returns all parameter uses fully contained in a source span.
    pub fn parameter_references_in_range(
        &self,
        range: TextRange,
    ) -> impl Iterator<Item = &HirParameterReference> {
        let first = self
            .facts
            .parameter_references
            .partition_point(|r| r.range.start() < range.start());
        self.facts.parameter_references[first..]
            .iter()
            .take_while(move |r| r.range.start() <= range.end())
            .filter(move |r| r.range.end() <= range.end())
    }

    /// Returns reusable dynamic-definition templates in definition source order.
    #[must_use]
    pub fn dynamic_templates(&self) -> &[Template] {
        &self.facts.dynamic_templates
    }

    /// Finds the template belonging to one exact definition range and kind/name identity.
    #[must_use]
    pub fn dynamic_template(
        &self,
        kind: &str,
        name: &str,
        definition_range: TextRange,
    ) -> Option<&Template> {
        let first = self
            .facts
            .dynamic_templates
            .partition_point(|t| t.definition_range.start() < definition_range.start());
        self.facts.dynamic_templates[first..]
            .iter()
            .take_while(|t| t.definition_range.start() == definition_range.start())
            .find(|template| {
                template.definition_range == definition_range
                    && template.kind.eq_ignore_ascii_case(kind)
                    && template.name.eq_ignore_ascii_case(name)
            })
    }

    /// Finds the local parameter occurrence containing an exact source position.
    #[must_use]
    pub fn parameter_reference_at(&self, position: TextSize) -> Option<&HirParameterReference> {
        let first = self
            .facts
            .parameter_references
            .partition_point(|reference| reference.range.end() <= position);
        self.facts
            .parameter_references
            .get(first)
            .filter(|reference| {
                position >= reference.range.start() && position < reference.range.end()
            })
    }

    /// Iterates parameter uses owned by one top-level scripted definition.
    pub fn parameter_references_for_owner(
        &self,
        owner_range: TextRange,
    ) -> impl Iterator<Item = &HirParameterReference> {
        let first = self
            .facts
            .parameter_references
            .partition_point(|reference| reference.range.start() < owner_range.start());
        self.facts.parameter_references[first..]
            .iter()
            .take_while(move |reference| reference.range.start() < owner_range.end())
            .filter(move |reference| reference.owner_range == owner_range)
    }

    /// Returns whether a caller must provide one inferred local parameter.
    ///
    /// The compact signature can only express unconditional presence. A substitution is therefore
    /// optional when every value/key/text use is protected by an explicit parameter conditional
    /// or by the body of an ordinary `if`/`else_if`/`else` runtime branch; branch `limit` values
    /// remain required because the game must evaluate them. A parameter used only as a condition
    /// can always be omitted by the caller.
    #[must_use]
    pub fn parameter_is_required(&self, owner_range: TextRange, name: &str) -> bool {
        let first = self
            .parameter_conditionals
            .partition_point(|c| c.range.start() < owner_range.start());
        let owner_conditionals = self.parameter_conditionals[first..]
            .iter()
            .take_while(|c| c.range.start() < owner_range.end())
            .filter(|c| c.range.end() <= owner_range.end());
        for reference in self
            .parameter_references_for_owner(owner_range)
            .filter(|reference| {
                reference.name == name && reference.kind != HirParameterReferenceKind::Conditional
            })
        {
            let guarded = owner_conditionals.clone().any(|conditional| {
                reference.range.start() >= conditional.range.start()
                    && reference.range.end() <= conditional.range.end()
            });
            if !guarded
                && !self.parameter_reference_is_runtime_guarded(reference)
                && self.parameter_reference_occupies_token(reference)
                && !self.parameter_reference_is_same_named_value(reference)
            {
                return true;
            }
        }
        false
    }

    fn parameter_reference_is_runtime_guarded(&self, reference: &HirParameterReference) -> bool {
        self.facts
            .runtime_parameter_guards
            .iter()
            .any(|(branch, guard)| {
                branch.start() <= reference.range.start()
                    && reference.range.end() <= branch.end()
                    && guard.is_none_or(|guard| {
                        !(guard.start() <= reference.range.start()
                            && reference.range.end() <= guard.end())
                    })
            })
    }

    fn parameter_reference_occupies_token(&self, reference: &HirParameterReference) -> bool {
        fn containing_token(
            node: parser::CstNode<'_>,
            range: TextRange,
        ) -> Option<parser::CstNode<'_>> {
            if range.start() < node.range().start() || range.end() > node.range().end() {
                return None;
            }
            node.children_covering(range)
                .find_map(|child| containing_token(child, range))
                .or_else(|| {
                    matches!(
                        node.kind(),
                        parser::CstKind::Key
                            | parser::CstKind::BareValue
                            | parser::CstKind::QuotedString
                    )
                    .then_some(node)
                })
        }

        let Some(token) = containing_token(self.syntax.root(), reference.range) else {
            return true;
        };
        let Some(raw) = self.syntax.text(token.range()).map(str::trim) else {
            return true;
        };
        let content = raw
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or(raw);
        content.eq_ignore_ascii_case(&format!("${}$", reference.name))
    }

    fn parameter_reference_is_same_named_value(&self, reference: &HirParameterReference) -> bool {
        fn containing_property(
            node: parser::CstNode<'_>,
            range: TextRange,
        ) -> Option<parser::CstNode<'_>> {
            if range.start() < node.range().start() || range.end() > node.range().end() {
                return None;
            }
            node.children_covering(range)
                .find_map(|child| containing_property(child, range))
                .or_else(|| (node.kind() == parser::CstKind::Property).then_some(node))
        }

        containing_property(self.syntax.root(), reference.range)
            .and_then(|property| {
                property
                    .children()
                    .find(|child| child.kind() == parser::CstKind::Key)
            })
            .and_then(|key| self.syntax.text(key.range()))
            .is_some_and(|key| key.trim().eq_ignore_ascii_case(&reference.name))
    }
}
