//! Resolve arguments and intern expression matchers.

use super::{At, FieldContext, Lowering, float_bound, int_bound, matcher_key};
use crate::compile::{Actual, SchemaRef, first_name};
use crate::expr::{self, Argument, Expr, LiteralPart, Param, Primary, ScalarKind, Segment};
use crate::ir::{Matcher, MatcherId, PatternPart, RefTarget, Symbol, TypeId, ValueType};

impl<'a> Lowering<'a> {
    // ---- expressions -----------------------------------------------------

    pub(super) fn opaque(&mut self) -> MatcherId {
        self.intern_matcher(Matcher::Opaque)
    }

    pub(super) fn intern_matcher(&mut self, matcher: Matcher) -> MatcherId {
        let key = matcher_key(&matcher);
        if let Some(existing) = self.matcher_index.get(&key) {
            return *existing;
        }
        let id = MatcherId(u32::try_from(self.matchers.len()).expect("matcher overflow"));
        self.matchers.push(matcher);
        self.matcher_index.insert(key, id);
        id
    }

    pub(super) fn lower_expr_text(&mut self, context: &FieldContext<'_>, raw: &str) -> MatcherId {
        match self.aliases.parse(raw) {
            Ok(parsed) => self.lower_expr(context, &parsed),
            Err(_) => self.opaque(),
        }
    }

    pub(super) fn lower_scalar_value(
        &mut self,
        context: &FieldContext<'_>,
        raw: &str,
    ) -> (MatcherId, Box<[ValueType]>) {
        let Ok(source) = expr::parse(raw) else {
            return (self.opaque(), Box::default());
        };
        if !source
            .alternatives
            .iter()
            .any(|part| matches!(part, Primary::Alias(_)))
        {
            let matcher = match self.aliases.expand(source) {
                Ok(parsed) => self.lower_expr(context, &parsed),
                Err(_) => self.opaque(),
            };
            return (matcher, Box::default());
        }

        let mut alternatives = Vec::new();
        let mut value_types = Vec::with_capacity(source.alternatives.len());
        for part in source.alternatives {
            if let Primary::Alias(name) = part {
                let Ok(target) = self.aliases.resolve(&name).cloned() else {
                    return (self.opaque(), Box::default());
                };
                alternatives.extend(
                    target
                        .alternatives
                        .iter()
                        .map(|part| self.lower_primary(context, part)),
                );
                value_types.push(ValueType::Alias(self.strings.intern_folded(&name)));
            } else {
                let Ok(parsed) = self.aliases.expand(Expr {
                    alternatives: vec![part],
                }) else {
                    return (self.opaque(), Box::default());
                };
                let matcher = self.lower_expr(context, &parsed);
                alternatives.push(matcher);
                value_types.push(ValueType::Matcher(matcher));
            }
        }
        (
            self.intern_union(alternatives),
            value_types.into_boxed_slice(),
        )
    }

    fn lower_expr(&mut self, context: &FieldContext<'_>, parsed: &Expr) -> MatcherId {
        if parsed.alternatives.len() == 1 {
            return self.lower_primary(context, &parsed.alternatives[0]);
        }
        let mut alternatives = Vec::with_capacity(parsed.alternatives.len());
        for alternative in &parsed.alternatives {
            alternatives.push(self.lower_primary(context, alternative));
        }
        self.intern_union(alternatives)
    }

    fn intern_union(&mut self, alternatives: Vec<MatcherId>) -> MatcherId {
        if let [only] = alternatives.as_slice() {
            return *only;
        }
        self.intern_matcher(Matcher::Union(alternatives.into_boxed_slice()))
    }

    fn lower_primary(&mut self, context: &FieldContext<'_>, primary: &Primary) -> MatcherId {
        let matcher = match primary {
            Primary::Scalar { kind, range } => match kind {
                ScalarKind::Scalar => Matcher::Scalar,
                ScalarKind::Int => Matcher::Int {
                    min: int_bound(*range, |range| range.min),
                    max: int_bound(*range, |range| range.max),
                },
                ScalarKind::Float | ScalarKind::Decimal => Matcher::Float {
                    decimal: *kind == ScalarKind::Decimal,
                    min: float_bound(*range, |range| range.min),
                    max: float_bound(*range, |range| range.max),
                },
                ScalarKind::Bool => Matcher::Bool,
                ScalarKind::Date => Matcher::Date,
                ScalarKind::Loc => Matcher::Loc,
                ScalarKind::Link => Matcher::Link,
            },
            Primary::Ref(argument) => self.lower_ref_argument(context, argument),
            Primary::Def(argument) => match argument.segments() {
                Some(segments) => match self.lower_type_path(context, segments) {
                    Some((type_id, subtype)) => Matcher::Def { type_id, subtype },
                    None => Matcher::Opaque,
                },
                None => Matcher::Opaque,
            },
            Primary::Enum(argument) => {
                let name = first_name(argument).unwrap_or_default();
                let symbol = self.strings.intern_folded(&name);
                match self.enum_ids.get(&symbol).copied() {
                    Some(id) => Matcher::Enum { id },
                    None => Matcher::Opaque,
                }
            }
            Primary::Scope(argument) => {
                let name = first_name(argument).unwrap_or_default();
                let scope = (name != "any").then(|| self.strings.intern_folded(&name));
                if let Some([_, Segment::Name(operands)]) = argument.segments() {
                    let symbol = self.strings.intern_folded(operands);
                    Matcher::ScopedEnum {
                        scope,
                        id: self.enum_ids[&symbol],
                    }
                } else {
                    Matcher::Scope(scope)
                }
            }
            Primary::Path { category } => Matcher::Path(
                category
                    .as_deref()
                    .map(|category| self.strings.intern_folded(category)),
            ),
            Primary::Literal(parts) => {
                let mut lowered = Vec::with_capacity(parts.len());
                for part in parts {
                    lowered.push(match part {
                        LiteralPart::Text(text) => {
                            PatternPart::Text(self.strings.intern_verbatim(text))
                        }
                        LiteralPart::Hole(hole) => {
                            PatternPart::Hole(self.lower_expr(context, hole))
                        }
                    });
                }
                match lowered.as_slice() {
                    [] => Matcher::Literal(self.strings.intern_verbatim("")),
                    [PatternPart::Text(text)] => Matcher::Literal(*text),
                    _ => Matcher::Pattern(lowered.into_boxed_slice()),
                }
            }
            Primary::Query(query) => {
                let reference = SchemaRef {
                    name: query.schema.clone(),
                    args: Vec::new(),
                };
                let Some(schema) = self.ensure_instance(context, &reference) else {
                    return self.opaque();
                };
                Matcher::Query(crate::query::FieldQuery {
                    schema,
                    projection: match query.projection {
                        expr::QueryProjection::Keys => crate::query::QueryProjection::Keys,
                        expr::QueryProjection::Values => crate::query::QueryProjection::Values,
                    },
                    selector: query.selector.as_ref().map(|selector| match selector {
                        expr::QuerySelector::Literal(key) => {
                            crate::query::QuerySelector::Literal(self.strings.intern_folded(key))
                        }
                        expr::QuerySelector::Sibling(name) => {
                            crate::query::QuerySelector::Sibling(self.strings.intern_folded(name))
                        }
                    }),
                    exact_case: query.exact_case,
                    scope_accepts: query
                        .scope_accepts
                        .as_ref()
                        .map(|scope| self.strings.intern_folded(scope)),
                    shape: query.shape.map(|shape| match shape {
                        expr::QueryShape::Scalar => crate::ir::Shape::Scalar,
                        expr::QueryShape::Block => crate::ir::Shape::Block,
                    }),
                    value_kind_any: query
                        .value_kind_any
                        .iter()
                        .map(|kind| match kind {
                            expr::QueryValueKind::Int => crate::query::QueryValueKind::Int,
                            expr::QueryValueKind::Float => crate::query::QueryValueKind::Float,
                            expr::QueryValueKind::Bool => crate::query::QueryValueKind::Bool,
                        })
                        .collect(),
                    call_args_none: query.call_args_none,
                    capability: query
                        .capability
                        .as_ref()
                        .map(|capability| self.strings.intern_folded(capability)),
                })
            }
            Primary::Param(param) => match self.resolve_param(context, param) {
                Some(symbol) => match self.type_ids.get(&symbol).copied() {
                    Some(type_id) => Matcher::Ref(RefTarget::Type {
                        type_id,
                        subtype: None,
                        strip_prefix: None,
                    }),
                    None => Matcher::Opaque,
                },
                None => Matcher::Opaque,
            },
            Primary::Alias(_) => unreachable!("aliases expand before lowering"),
        };
        self.intern_matcher(matcher)
    }

    fn lower_ref_argument(&mut self, context: &FieldContext<'_>, argument: &Argument) -> Matcher {
        match argument {
            Argument::Path(segments) => match self.lower_type_path(context, segments) {
                Some((type_id, subtype)) => Matcher::Ref(RefTarget::Type {
                    type_id,
                    subtype,
                    strip_prefix: None,
                }),
                None => Matcher::Opaque,
            },
            Argument::Stripped {
                segments,
                strip_prefix,
            } => {
                let strip_prefix = self.strings.intern_folded(strip_prefix);
                match self.lower_type_path(context, segments) {
                    Some((type_id, subtype)) => Matcher::Ref(RefTarget::Type {
                        type_id,
                        subtype,
                        strip_prefix: Some(strip_prefix),
                    }),
                    None => Matcher::Opaque,
                }
            }
        }
    }

    /// Resolves a dotted type path, substituting formal parameters.
    pub(super) fn lower_type_path(
        &mut self,
        context: &FieldContext<'_>,
        segments: &[Segment],
    ) -> Option<(TypeId, Option<Symbol>)> {
        let mut names = Vec::with_capacity(segments.len());
        for segment in segments {
            match segment {
                Segment::Name(name) => names.push(self.strings.intern_folded(name)),
                Segment::Param(param) => names.push(self.resolve_param(context, param)?),
            }
        }
        let type_id = self.type_ids.get(names.first()?).copied()?;
        Some((type_id, names.get(1).copied()))
    }

    /// The concrete name a `$name` formal parameter stands for.
    fn resolve_param(&mut self, context: &FieldContext<'_>, param: &Param) -> Option<Symbol> {
        let name = self.strings.intern_folded(&param.name);
        context
            .formals
            .iter()
            .find(|(formal, _)| *formal == name)
            .and_then(|(_, value)| *value)
    }

    pub(super) fn resolve_actual(
        &mut self,
        context: &FieldContext<'_>,
        actual: &Actual,
    ) -> Option<Symbol> {
        match actual {
            Actual::Name(name) => Some(self.strings.intern_folded(name)),
            Actual::Param { name } => self.resolve_param(context, &Param { name: name.clone() }),
        }
    }

    pub(super) fn lower_template(
        &mut self,
        context: &FieldContext<'_>,
        parts: &[LiteralPart],
        at: &At,
    ) -> Box<[PatternPart]> {
        let _ = at;
        let mut lowered = Vec::with_capacity(parts.len());
        for part in parts {
            lowered.push(match part {
                LiteralPart::Text(text) => PatternPart::Text(self.strings.intern_verbatim(text)),
                LiteralPart::Hole(hole) => {
                    let matcher = match self.aliases.expand(hole.clone()) {
                        Ok(parsed) => self.lower_expr(context, &parsed),
                        Err(_) => self.opaque(),
                    };
                    PatternPart::Hole(matcher)
                }
            });
        }
        lowered.into_boxed_slice()
    }
}
