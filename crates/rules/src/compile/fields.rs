//! Collect schema fields and expression references with their declaration locations.

use super::{
    At, CallSite, Checker, DiagnosticCode, ParamCtx, RefKind, Reference, first_name, parse_card,
    parse_def_name, parse_def_type, report, report_parse,
};
use crate::expr::{self, Expr, Primary, Segment};
use crate::source::{FieldOverloads, FieldSpec, Severity};
use std::collections::BTreeMap;

impl<'a> Checker<'a> {
    pub(super) fn collect_schema_fields(
        &mut self,
        at: &At,
        name: &str,
        formals: &[String],
        block: &crate::source::BlockSchema,
    ) {
        let ctx = ParamCtx::schema(formals, name, true);
        self.collect_field_map(at, name, &ctx, &block.fields);
        for (index, pattern) in block.patterns.iter().enumerate() {
            let pattern_at = at.child("patterns").index(index);
            if pattern.key.is_none() {
                report(
                    &mut self.diagnostics,
                    &pattern_at,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "a pattern must declare a `key` type expression".to_owned(),
                );
            }
            self.collect_field_payload(&pattern_at, name, &ctx, pattern, false);
        }
        if let Some(items) = &block.items
            && let Some(parsed) = self.expr(&at.child("items"), items, &ctx)
        {
            self.collect_refs_from_expr(&at.child("items"), &parsed, Some(name));
        }
    }

    pub(super) fn collect_field_map(
        &mut self,
        at: &At,
        schema: &str,
        ctx: &ParamCtx,
        fields: &BTreeMap<String, FieldOverloads>,
    ) {
        for (key, overloads) in fields {
            self.forbid_params(&at.child("fields").child(key), key, "an exact field key");
            let (list, indexed) = match overloads {
                FieldOverloads::One(field) => (std::slice::from_ref(field.as_ref()), false),
                FieldOverloads::Many(fields) => (fields.as_slice(), true),
            };
            for (index, field) in list.iter().enumerate() {
                let mut field_at = at.child("fields").child(key);
                if indexed {
                    field_at = field_at.index(index);
                }
                self.collect_field_payload(&field_at, schema, ctx, field, list.len() == 1);
            }
        }
    }

    /// Collects one field specification's mini-syntax, references, calls,
    /// params, and def positions.
    pub(super) fn collect_field_payload(
        &mut self,
        at: &At,
        schema: &str,
        ctx: &ParamCtx,
        field: &FieldSpec,
        single_exact: bool,
    ) {
        if let Some(value) = &field.default {
            let error = if !single_exact || field.value.is_none() {
                Some("default requires one exact, non-overloaded scalar field")
            } else if value.contains('$') {
                Some("default cannot depend on a template parameter")
            } else {
                match self.literal_matches(field, value, true) {
                    Some(true)
                        if field.auto_radix && crate::ir::integer_prefix_issue(value).is_some() =>
                    {
                        Some("default must preserve its integer part under base autodetection")
                    }
                    Some(true)
                        if field.decimal_places.is_some_and(|places| {
                            !matches!(
                                crate::ir::read_decimal(value, places),
                                Some(crate::ir::DecimalRead::Exact(_))
                            )
                        }) =>
                    {
                        Some(
                            "default must be exactly representable at the declared decimal precision",
                        )
                    }
                    Some(true) => None,
                    Some(false) => Some("default does not match the field type or bounds"),
                    None => {
                        Some("default requires a bool, int, float, decimal, enum or literal field")
                    }
                }
            };
            if let Some(message) = error {
                report_parse(
                    &mut self.diagnostics,
                    &at.child("default"),
                    None,
                    message.into(),
                );
            }
        }
        if field
            .capabilities
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case(crate::source::STABLE_SELECTOR))
            && field.value.is_none()
        {
            report_parse(
                &mut self.diagnostics,
                &at.child("capabilities"),
                None,
                "stable_selector requires a scalar value".into(),
            );
        }
        if field.repeat.is_some() {
            if !single_exact || field.value.is_none() {
                report_parse(
                    &mut self.diagnostics,
                    &at.child("repeat"),
                    None,
                    "repeat requires one exact, non-overloaded scalar field".into(),
                );
            } else if field.repeat_as_reference {
                report_parse(
                    &mut self.diagnostics,
                    &at.child("repeat"),
                    None,
                    "repeat cannot be combined with repeat_as_reference".into(),
                );
            }
        }
        let owner = (!schema.is_empty()).then_some(schema);
        if let Some(control) = &field.control {
            if let Some(selector_schema) = &control.selector_schema {
                if selector_schema == "self" {
                    report(
                        &mut self.diagnostics,
                        &at.child("control").child("selector_schema"),
                        DiagnosticCode::Parse,
                        Severity::Error,
                        "selector_schema must name a schema explicitly".to_owned(),
                    );
                }
                self.collect_body_ref(
                    &at.child("control").child("selector_schema"),
                    selector_schema,
                    ctx,
                    owner,
                );
            }
            if control.kind == crate::source::ControlKind::Switch
                && (control.on.is_none() || control.selector_schema.is_none())
            {
                report(
                    &mut self.diagnostics,
                    &at.child("control"),
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "switch control requires on and selector_schema".to_owned(),
                );
            } else if control.kind != crate::source::ControlKind::Switch
                && control.selector_schema.is_some()
            {
                report(
                    &mut self.diagnostics,
                    &at.child("control"),
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "selector_schema is only valid on switch control".to_owned(),
                );
            }
        }
        if field
            .control
            .as_ref()
            .is_some_and(|control| control.kind == crate::source::ControlKind::Constant)
            && !field.value.as_deref().is_some_and(|raw| {
                self.aliases.parse(raw).is_ok_and(|expr| {
                    matches!(
                        expr.alternatives.as_slice(),
                        [Primary::Scalar {
                            kind: expr::ScalarKind::Bool,
                            range: None
                        }]
                    )
                })
            })
        {
            report(
                &mut self.diagnostics,
                &at.child("control"),
                DiagnosticCode::Parse,
                Severity::Error,
                "a constant predicate must have a scalar bool value".to_owned(),
            );
        }
        if let Some(raw) = &field.at_suffix
            && let Some(parsed) = self.expr(&at.child("at_suffix"), raw, ctx)
        {
            self.collect_refs_from_expr(&at.child("at_suffix"), &parsed, owner);
        }
        if field.at_suffix.is_some() && field.value.is_none() {
            report(
                &mut self.diagnostics,
                &at.child("at_suffix"),
                DiagnosticCode::Parse,
                Severity::Error,
                "at_suffix requires a scalar value".to_owned(),
            );
        }
        if field.repeat_as_reference
            && !field.value.as_ref().is_some_and(|raw| {
                self.aliases
                    .parse(raw)
                    .is_ok_and(|expr| matches!(expr.alternatives.as_slice(), [Primary::Def(_)]))
            })
        {
            report(
                &mut self.diagnostics,
                &at.child("repeat_as_reference"),
                DiagnosticCode::Parse,
                Severity::Error,
                "repeat_as_reference requires a single def<T> value".to_owned(),
            );
        }
        if field.min_literal_id.is_some()
            && !field.value.as_ref().is_some_and(|raw| {
                self.aliases.parse(raw).is_ok_and(|expr| {
                    expr.alternatives
                        .iter()
                        .any(|item| matches!(item, Primary::Ref(_)))
                })
            })
        {
            report(
                &mut self.diagnostics,
                &at.child("min_literal_id"),
                DiagnosticCode::Parse,
                Severity::Error,
                "min_literal_id requires a reference alternative".to_owned(),
            );
        }
        if (field.decimal_places.is_some() || field.auto_radix)
            && !field.value.as_ref().is_some_and(|raw| {
                self.aliases.parse(raw).is_ok_and(|expr| {
                    expr.alternatives.iter().any(|item| {
                        use expr::ScalarKind::{Decimal, Float, Int};
                        match item {
                            Primary::Scalar {
                                kind: Float | Decimal,
                                ..
                            } => true,
                            Primary::Scalar { kind: Int, .. } => field.decimal_places.is_none(),
                            _ => false,
                        }
                    })
                })
            })
        {
            let (key, expected) = if field.decimal_places.is_some() {
                ("decimal_places", "a float or decimal alternative")
            } else {
                ("auto_radix", "a numeric alternative")
            };
            report(
                &mut self.diagnostics,
                &at.child(key),
                DiagnosticCode::Parse,
                Severity::Error,
                format!("{key} requires {expected}"),
            );
        }
        if let Some(key) = &field.key
            && let Some(parsed) = self.expr(&at.child("key"), key, ctx)
        {
            self.collect_refs_from_expr(&at.child("key"), &parsed, owner);
        }
        let mut payload_count = 0usize;
        if let Some(value) = &field.value {
            payload_count += 1;
            if let Some(parsed) = self.expr(&at.child("value"), value, ctx) {
                self.collect_refs_from_expr(&at.child("value"), &parsed, owner);
            }
        }
        if let Some(body) = &field.body {
            payload_count += 1;
            self.collect_body_ref(&at.child("body"), body, ctx, owner);
        }
        if let Some(list) = &field.list {
            payload_count += 1;
            if let Some(parsed) = self.expr(&at.child("list"), list, &ctx.without_siblings()) {
                self.collect_refs_from_expr(&at.child("list"), &parsed, owner);
            }
        }
        if payload_count > 1 {
            report(
                &mut self.diagnostics,
                at,
                DiagnosticCode::Parse,
                Severity::Error,
                "a field must declare exactly one of `value` / `body` / `list`".to_owned(),
            );
        }
        self.forbid_params(&at.child("card"), &field.card, "a card");
        if let Err(failure) = parse_card(&field.card) {
            report_parse(&mut self.diagnostics, &at.child("card"), None, failure);
        } else {
            self.lint_card(&at.child("card"), &field.card);
        }
        if let Some(scope) = &field.scope {
            let scope_at = at.child("scope");
            for (key, scopes) in [("in", &scope.scope_in), ("entry", &scope.entry)] {
                for (index, name) in scopes.iter().flatten().enumerate() {
                    self.forbid_params(&scope_at.child(key).index(index), name, "a scope effect");
                }
            }
            if let Some(push) = &scope.push {
                self.forbid_params(&scope_at.child("push"), push, "a scope effect");
            }
            for (register, target) in &scope.set.clone().unwrap_or_default() {
                self.forbid_params(
                    &scope_at.child("set").child(register),
                    register,
                    "a scope effect",
                );
                self.forbid_params(
                    &scope_at.child("set").child(register),
                    target,
                    "a scope effect",
                );
            }
        }
        if let Some(name) = &field.value_doc_type {
            let note = at.child("value_doc_type");
            if field.value.is_none() {
                report(
                    &mut self.diagnostics,
                    &note,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "value_doc_type requires a scalar field".to_owned(),
                );
            }
            self.references.push(Reference {
                kind: RefKind::Type,
                name: name.clone(),
                subtype: None,
                owner: None,
                at: note,
            });
        }
        if let Some(def) = &field.def {
            let def_at = at.child("def");
            self.forbid_params(&def_at.child("type"), &def.type_name, "a def type");
            match parse_def_type(&def.type_name) {
                Ok((type_name, subtype)) => {
                    self.references.push(Reference {
                        kind: RefKind::Type,
                        name: type_name.clone(),
                        subtype,
                        owner: owner.map(ToOwned::to_owned),
                        at: def_at.child("type"),
                    });
                }
                Err(failure) => {
                    report_parse(&mut self.diagnostics, &def_at.child("type"), None, failure)
                }
            }
            if let Some(name) = &def.name {
                self.forbid_params(&def_at.child("name"), name, "a def name source");
                if let Err(failure) = parse_def_name(name) {
                    report_parse(&mut self.diagnostics, &def_at.child("name"), None, failure);
                }
            }
        }
    }

    /// Collects the reference and call site of one `body` string.
    pub(super) fn collect_body_ref(
        &mut self,
        at: &At,
        raw: &str,
        ctx: &ParamCtx,
        owner: Option<&str>,
    ) {
        let Some(reference) = self.schema_ref(at, raw, ctx) else {
            return;
        };
        if reference.name != "self" {
            self.references.push(Reference {
                kind: RefKind::Schema,
                name: reference.name.clone(),
                subtype: None,
                owner: owner.map(ToOwned::to_owned),
                at: at.clone(),
            });
        }
        if !reference.args.is_empty() {
            self.calls.push(CallSite {
                callee: reference.name.clone(),
                args: reference.args.clone(),
                caller: owner.unwrap_or_default().to_owned(),
            });
        }
    }

    /// Collects the type/enum/schema references of one parsed expression.
    pub(super) fn collect_refs_from_expr(&mut self, at: &At, parsed: &Expr, owner: Option<&str>) {
        for alternative in &parsed.alternatives {
            match alternative {
                Primary::Ref(argument) | Primary::Def(argument) => match argument {
                    expr::Argument::Path(segments) | expr::Argument::Stripped { segments, .. } => {
                        let names = segments
                            .iter()
                            .filter_map(|segment| match segment {
                                Segment::Name(name) => Some(name.clone()),
                                Segment::Param(_) => None,
                            })
                            .collect::<Vec<_>>();
                        if let Some(type_name) = names.first() {
                            self.references.push(Reference {
                                kind: RefKind::Type,
                                name: type_name.clone(),
                                subtype: names.get(1).cloned(),
                                owner: owner.map(ToOwned::to_owned),
                                at: at.clone(),
                            });
                        }
                    }
                },
                Primary::Scope(argument) => {
                    if let Some([Segment::Name(scope), Segment::Name(name)]) = argument.segments() {
                        if scope != "any" && !self.scope_types.contains(scope) {
                            report(
                                &mut self.diagnostics,
                                at,
                                DiagnosticCode::ScopeReferenceError,
                                Severity::Error,
                                format!("undeclared operand scope {scope}"),
                            );
                        }
                        self.references.push(Reference {
                            kind: RefKind::Enum,
                            name: name.clone(),
                            subtype: None,
                            owner: owner.map(ToOwned::to_owned),
                            at: at.clone(),
                        });
                    }
                }
                Primary::Enum(argument) => {
                    if let Some(name) = first_name(argument) {
                        self.references.push(Reference {
                            kind: RefKind::Enum,
                            name,
                            subtype: None,
                            owner: owner.map(ToOwned::to_owned),
                            at: at.clone(),
                        });
                    }
                }
                Primary::Literal(parts) => {
                    for part in parts {
                        if let expr::LiteralPart::Hole(hole) = part {
                            self.collect_refs_from_expr(at, hole, owner);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}
