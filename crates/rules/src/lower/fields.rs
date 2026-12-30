//! Lower exact and pattern fields, including scope changes and definitions.

use super::{At, DraftKey, FieldContext, FieldDraft, FieldKey, Lowering, card};
use crate::compile::{parse_def_type, parse_schema_ref};
use crate::expr::{Expr, Primary};
use crate::ir::{
    Control, DefName, DefSpec, Field, FieldId, FieldIds, FieldValue, Matcher, Provenance, Schema,
    SchemaId, ScopeEffect, Symbol, TypeId,
};
use crate::source::{
    ControlSpec as SourceControl, DefSpec as SourceDef, Deprecation, FieldOverloads, FieldSpec,
    Severity,
};
use rustc_hash::FxHashMap;

impl<'a> Lowering<'a> {
    /// Lowers the exact `fields` of one block, expanding its `include` mixins
    /// first so the schema's own declaration overrides a mixin's (§7.2).
    pub(super) fn lower_exact_fields(
        &mut self,
        context: &FieldContext<'_>,
        _schema: SchemaId,
        block: &crate::source::BlockSchema,
        at: &At,
    ) -> FxHashMap<Symbol, FieldIds> {
        let mut merged = Vec::with_capacity(block.fields.len());
        for mixin_name in &block.include {
            let symbol = self.strings.intern_folded(mixin_name);
            let Some(&(mixin, _)) = self.mixins.get(&symbol) else {
                continue;
            };
            for (ordinal, (key, overloads)) in mixin.fields.iter().enumerate() {
                merged.push((
                    key.as_str(),
                    overloads,
                    Some((symbol, ordinal)),
                    mixin.field_key_loc.as_deref(),
                ));
            }
        }
        for (key, overloads) in &block.fields {
            let position = merged
                .iter()
                .position(|(existing, _, _, _)| existing.eq_ignore_ascii_case(key));
            let entry = (
                key.as_str(),
                overloads,
                None,
                block
                    .field_key_loc
                    .as_deref()
                    .or_else(|| position.and_then(|i| merged[i].3)),
            );
            match position {
                Some(index) => merged[index] = entry,
                None => merged.push(entry),
            }
        }
        let mut exact = FxHashMap::with_capacity_and_hasher(merged.len(), Default::default());
        for (key, overloads, mixin, template) in merged {
            let symbol = self.strings.intern_folded(key);
            // Re-expanding a mixin in a closed context repeats the same
            // overloads and origin. A local override or generic instantiation
            // must be interpreted in its own context.
            let cache_key = mixin.filter(|_| context.formals.is_empty());
            if let Some(source) = cache_key
                && let Some(ids) = self.closed_mixin_fields.get(&source)
            {
                exact.insert(symbol, ids.clone());
                continue;
            }
            let owner = mixin.map_or(at, |(id, _)| &self.mixins[&id].1);
            let key_at = owner.child("fields").child(key);
            let list: &[FieldSpec] = match overloads {
                FieldOverloads::One(field) => std::slice::from_ref(field.as_ref()),
                FieldOverloads::Many(fields) => fields.as_slice(),
            };
            let mut ids = FieldIds::with_capacity(list.len());
            for (index, spec) in list.iter().enumerate() {
                let mut spec_at = key_at.clone();
                if matches!(overloads, FieldOverloads::Many(_)) {
                    spec_at = spec_at.index(index);
                }
                let draft = FieldDraft {
                    spec,
                    key_loc: template.map(|pattern| crate::ir::expand_key_template(pattern, key)),
                    key: DraftKey::Exact(key),
                    at: spec_at,
                };
                ids.push(self.lower_field(context, &draft));
            }
            // A list creates a distinct inline schema at every use.
            if let Some(source) = cache_key
                && list.iter().all(|spec| spec.list.is_none())
            {
                self.closed_mixin_fields.insert(source, ids.clone());
            }
            exact.insert(symbol, ids);
        }
        exact
    }

    /// Lowers one authored pattern.
    pub(super) fn lower_pattern(
        &mut self,
        context: &FieldContext<'_>,
        spec: &FieldSpec,
        at: &At,
    ) -> FieldId {
        let raw_key = spec.key.as_deref().expect("checked pattern key");
        let draft = FieldDraft {
            spec,
            key_loc: None,
            key: DraftKey::Expression(raw_key),
            at: at.clone(),
        };
        self.lower_field(context, &draft)
    }

    // ---- fields ----------------------------------------------------------

    fn lower_field(&mut self, context: &FieldContext<'_>, draft: &FieldDraft<'_>) -> FieldId {
        let spec = draft.spec;
        let key = match draft.key {
            DraftKey::Exact(text) => {
                let text = self.strings.intern_verbatim(text);
                self.intern_matcher(Matcher::Literal(text))
            }
            DraftKey::Expression(raw) => self.lower_expr_text(context, raw),
        };
        let mut value_types = Box::default();
        let value = if let Some(raw) = spec.value.as_deref() {
            let (matcher, types) = self.lower_scalar_value(context, raw);
            value_types = types;
            FieldValue::Scalar(matcher)
        } else if let Some(body) = spec.body.as_deref() {
            // `self` stays a self-reference so the arena needs no
            // self-referential schema edge; `child` resolves it against the
            // schema the field was matched in.
            match parse_schema_ref(body) {
                Ok(reference) if reference.name == "self" => FieldValue::SelfBlock,
                Ok(reference) => match self.ensure_instance(context, &reference) {
                    Some(schema) => FieldValue::Block(schema),
                    None => FieldValue::Scalar(self.opaque()),
                },
                Err(_) => FieldValue::Scalar(self.opaque()),
            }
        } else if let Some(list) = spec.list.as_deref() {
            let items = self.lower_expr_text(context, list);
            let inline = self.inline_schema("$list");
            self.schemas[inline.index()].items = Some(items);
            FieldValue::Block(inline)
        } else {
            FieldValue::Scalar(self.opaque())
        };
        let shorthand = self.field_shorthand(context, draft);
        let def = match (spec.def.as_ref(), shorthand) {
            (Some(source), _) => self.lower_def(source),
            (None, Some((type_id, subtype))) => Some(DefSpec {
                type_id,
                subtype,
                name: DefName::Key,
                strip_prefix: None,
                strip_suffix: None,
            }),
            (None, None) => None,
        };
        let scope = self.scope_effect(spec.scope.as_ref());
        let control = spec
            .control
            .as_ref()
            .map(|control| self.control(context, control));
        let doc = spec
            .doc
            .as_deref()
            .map(|doc| self.strings.intern_verbatim(doc));
        let field = Field {
            decimal_places: spec.decimal_places,
            auto_radix: spec.auto_radix,
            min_literal_id: spec.min_literal_id,
            at_suffix: spec
                .at_suffix
                .as_deref()
                .map(|raw| self.lower_expr_text(context, raw)),
            default: spec
                .default
                .as_deref()
                .map(|s| self.strings.intern_verbatim(s)),
            repeat: spec.repeat,
            repeat_as_reference: spec.repeat_as_reference,
            key_loc: spec
                .key_loc
                .as_deref()
                .or(draft.key_loc.as_deref())
                .map(|s| self.strings.intern_verbatim(s)),
            key,
            value,
            value_types,
            card: card(&spec.card),
            scope,
            def,
            control,
            doc,
            value_doc_type: spec.value_doc_type.as_deref().and_then(|name| {
                let key = self.strings.intern_folded(name);
                self.type_ids.get(&key).copied()
            }),
            severity: spec.severity.unwrap_or(Severity::Error),
            deprecated: matches!(
                spec.deprecated,
                Some(Deprecation::Enabled(true) | Deprecation::Silent)
            ),
            deprecation_diagnostic: (spec.deprecated == Some(Deprecation::Silent)).then_some(false),
            capabilities: spec
                .capabilities
                .iter()
                .map(|name| self.strings.intern_folded(name))
                .collect(),
        };
        let pointer = self.strings.intern_verbatim(&draft.at.pointer);
        let fingerprint = FieldKey {
            key_loc: field.key_loc,
            decimal_places: field.decimal_places,
            auto_radix: field.auto_radix,
            min_literal_id: field.min_literal_id,
            at_suffix: field.at_suffix,
            default: field.default,
            repeat: field.repeat,
            repeat_as_reference: field.repeat_as_reference,
            key: field.key,
            value: field.value,
            value_types: field.value_types.clone(),
            card: field.card,
            scope: field.scope.clone(),
            def: field.def.clone(),
            control: field.control.clone(),
            doc: field.doc,
            value_doc_type: field.value_doc_type,
            severity: field.severity,
            deprecated: field.deprecated,
            deprecation_diagnostic: field.deprecation_diagnostic,
            capabilities: field.capabilities.clone(),
            file: draft.at.file,
            pointer,
        };
        if let Some(existing) = self.field_index.get(&fingerprint) {
            return *existing;
        }
        let id = FieldId(u32::try_from(self.fields.len()).expect("field overflow"));
        self.fields.push(field);
        self.provenance.push(Provenance {
            field: id,
            file: draft.at.file,
            pointer,
        });
        self.field_index.insert(fingerprint, id);
        id
    }

    pub(super) fn scope_effect(
        &mut self,
        source: Option<&crate::source::ScopeEffect>,
    ) -> Option<ScopeEffect> {
        let source = source?;
        let mut scopes_in = Vec::new();
        for name in source.scope_in.iter().flatten() {
            scopes_in.push(self.strings.intern_folded(name));
        }
        let push = source
            .push
            .as_deref()
            .map(|push| self.strings.intern_folded(push));
        let mut set = Vec::new();
        for (register, target) in source.set.iter().flatten() {
            let register = self.strings.intern_folded(register);
            let target = self.strings.intern_folded(target);
            set.push((register, target));
        }
        Some(ScopeEffect {
            scopes_in: scopes_in.into_boxed_slice(),
            entry: source
                .entry
                .iter()
                .flatten()
                .map(|name| self.strings.intern_folded(name))
                .collect(),
            push,
            set: set.into_boxed_slice(),
            set_by_bool: source.set_by_bool.as_ref().map(|choice| {
                Box::new(crate::ir::ScopeByBool {
                    field: self.strings.intern_folded(&choice.field),
                    register: self.strings.intern_folded(&choice.register),
                    yes: self.strings.intern_folded(&choice.yes),
                    no: self.strings.intern_folded(&choice.no),
                })
            }),
        })
    }

    fn control(&mut self, context: &FieldContext<'_>, control: &SourceControl) -> Control {
        let guard = control
            .guard
            .as_deref()
            .map(|guard| self.strings.intern_folded(guard));
        let mut chain = Vec::new();
        for link in control.chain.iter().flatten() {
            chain.push(self.strings.intern_folded(link));
        }
        let op = control
            .op
            .as_deref()
            .map(|op| self.strings.intern_folded(op));
        let on = control
            .on
            .as_deref()
            .map(|on| self.strings.intern_folded(on));
        Control {
            kind: control.kind,
            guard,
            chain: chain.into_boxed_slice(),
            op,
            on,
            selector_schema: control
                .selector_schema
                .as_deref()
                .and_then(|name| self.ensure_body(context, name, None)),
        }
    }

    /// A key-position `def<T>` defines the enclosing instance. Scalar and
    /// list `def<T>` matchers define their own values, not the field's key.
    fn field_shorthand(
        &mut self,
        context: &FieldContext<'_>,
        draft: &FieldDraft<'_>,
    ) -> Option<(TypeId, Option<Symbol>)> {
        if let DraftKey::Expression(raw) = draft.key
            && let Ok(parsed) = self.aliases.parse(raw)
            && let Some(shorthand) = self.def_shorthand(context, &parsed)
        {
            return Some(shorthand);
        }
        None
    }

    pub(super) fn lower_def(&mut self, source: &SourceDef) -> Option<DefSpec> {
        let Ok((type_name, subtype)) = parse_def_type(&source.type_name) else {
            return None;
        };
        let symbol = self.strings.intern_folded(&type_name);
        let type_id = self.type_ids.get(&symbol).copied()?;
        let subtype = subtype.map(|subtype| self.strings.intern_folded(&subtype));
        let name = match source.name.as_deref().map(str::trim) {
            None | Some("key") => DefName::Key,
            Some("file") => DefName::File,
            Some(other) => {
                if let Some((field, separator)) = crate::compile::ordinal_name_parts(other) {
                    DefName::Ordinal {
                        field: self.strings.intern_folded(field),
                        separator: self.strings.intern_verbatim(separator),
                    }
                } else if let Some(field) = other.strip_prefix("field:") {
                    DefName::Field(self.strings.intern_folded(field.trim()))
                } else {
                    DefName::Key
                }
            }
        };
        let strip_prefix = source
            .strip_prefix
            .as_deref()
            .map(|prefix| self.strings.intern_folded(prefix));
        let strip_suffix = source
            .strip_suffix
            .as_deref()
            .map(|suffix| self.strings.intern_folded(suffix));
        Some(DefSpec {
            type_id,
            subtype,
            name,
            strip_prefix,
            strip_suffix,
        })
    }

    /// The `def<T>` shorthand of an expression, if it declares one.
    fn def_shorthand(
        &mut self,
        context: &FieldContext<'_>,
        parsed: &Expr,
    ) -> Option<(TypeId, Option<Symbol>)> {
        for alternative in &parsed.alternatives {
            let Primary::Def(argument) = alternative else {
                continue;
            };
            let segments = argument.segments()?;
            return self.lower_type_path(context, segments);
        }
        None
    }

    /// A synthetic schema standing in for an inline `list` payload. Its
    /// name is reserved (`$…`), so it can never be reached by name.
    fn inline_schema(&mut self, name: &str) -> SchemaId {
        let id = SchemaId(u32::try_from(self.schemas.len()).expect("schema overflow"));
        let name = self.strings.intern_verbatim(name);
        self.schemas.push(Schema {
            name,
            ..Schema::default()
        });
        id
    }
}
