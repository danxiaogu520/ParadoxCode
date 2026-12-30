//! Check block forms, reader roles and default values against declared fields.

use super::{At, Checker, first_name, join_pointer, parse_card, report_parse};
use crate::expr::{self, Primary};
use crate::source::{EnumSpec, FieldOverloads, FieldSpec, SchemaSpec};
use std::collections::BTreeSet;

impl<'a> Checker<'a> {
    /// Validate cross-field constraints after mixins and aliases are available.
    pub(super) fn check_blocks(&mut self) {
        for (file, source) in self.sources {
            for (name, schema) in &source.schemas {
                if let SchemaSpec::Block(block) = schema {
                    let at = At {
                        file: file.clone(),
                        pointer: join_pointer("/schemas", name),
                    };
                    self.check_block(&at, block);
                }
            }
        }
    }

    fn check_block(&mut self, at: &At, block: &crate::source::BlockSchema) {
        self.check_member_docs(
            &at.child("unmatched_key_docs"),
            &block.unmatched_key_docs,
            true,
            None,
        );
        // The schema's own declaration takes precedence over an included field.
        let lookup = |key: &str| {
            block
                .fields
                .iter()
                .chain(
                    block
                        .include
                        .iter()
                        .filter_map(|name| self.mixins.get(name))
                        .flat_map(|mixin| &mixin.value.fields),
                )
                .find(|(name, _)| name.eq_ignore_ascii_case(key))
                .map(|(_, field)| field)
        };
        if let Some(reader) = block.reader.as_deref() {
            let mut names = BTreeSet::new();
            let resolved = reader.bind(
                |role, key| {
                    if !names.insert(key.to_ascii_lowercase()) {
                        return Err((role, "reader roles must use distinct fields"));
                    }
                    let field = match lookup(key) {
                        Some(FieldOverloads::One(f)) => f.as_ref(),
                        Some(FieldOverloads::Many(fields)) if fields.len() == 1 => &fields[0],
                        _ => {
                            return Err((
                                role,
                                "reader requires one declared, non-overloaded field",
                            ));
                        }
                    };
                    field
                        .value
                        .is_some()
                        .then_some(field)
                        .ok_or((role, "reader requires a scalar field"))
                },
                |role, index| {
                    block
                        .patterns
                        .get(index)
                        .filter(|f| f.value.is_some())
                        .ok_or((role, "reader requires an existing scalar pattern"))
                },
            );
            if let Err((role, message)) = resolved.and_then(|r| {
                self.check_reader(r)?;
                if matches!(reader, crate::reader::BlockReader::Operand { .. })
                    && block.patterns.iter().filter(|p| p.value.is_some()).count() > 1
                {
                    return Err((
                        "shorthand",
                        "operand shorthand must be the only scalar pattern",
                    ));
                }
                Ok(())
            }) {
                report_parse(
                    &mut self.diagnostics,
                    &at.child("reader").child(role),
                    None,
                    message.into(),
                );
            }
        }
        for (index, form) in block.forms.iter().enumerate() {
            let at = at.child("forms").index(index);
            if form.fields.is_empty() && form.patterns.is_empty() && form.values.is_empty() {
                report_parse(
                    &mut self.diagnostics,
                    &at,
                    None,
                    "a block form must constrain at least one field or pattern".into(),
                );
            }
            let mut seen = BTreeSet::new();
            for (key, expected) in &form.values {
                let path = at.child("values").child(key);
                let error = if !seen.insert(key.to_ascii_lowercase()) {
                    Some("duplicate form selector")
                } else if let Some(overloads) = lookup(key) {
                    let bounds = form
                        .fields
                        .iter()
                        .filter(|(name, _)| name.eq_ignore_ascii_case(key))
                        .filter_map(|(_, raw)| parse_card(raw).ok());
                    self.check_form_value(overloads, expected, bounds)
                } else {
                    Some("form value names an undeclared field")
                };
                if let Some(message) = error {
                    report_parse(
                        &mut self.diagnostics,
                        &path,
                        None,
                        format!("{message}: `{key}` = `{expected}`"),
                    );
                }
            }
            for (key, card) in &form.fields {
                let at = at.child("fields").child(key);
                if lookup(key).is_none() {
                    report_parse(
                        &mut self.diagnostics,
                        &at,
                        None,
                        format!("block form names undeclared field `{key}`"),
                    );
                }
                if let Err(message) = parse_card(card) {
                    report_parse(&mut self.diagnostics, &at, None, message);
                }
            }
            for (index, card) in &form.patterns {
                let at = at.child("patterns").child(index);
                if index
                    .parse::<usize>()
                    .ok()
                    .is_none_or(|index| index >= block.patterns.len())
                {
                    report_parse(
                        &mut self.diagnostics,
                        &at,
                        None,
                        format!("block form names undeclared pattern {index}"),
                    );
                }
                if let Err(message) = parse_card(card) {
                    report_parse(&mut self.diagnostics, &at, None, message);
                }
            }
        }
    }

    fn check_reader(
        &self,
        reader: crate::reader::BlockReader<&FieldSpec, &FieldSpec>,
    ) -> Result<(), (&'static str, &'static str)> {
        use crate::expr::ScalarKind;
        use crate::reader::BlockReader;
        let parsed = |spec: Option<&str>| {
            spec.and_then(|s| self.aliases.parse(s).ok())
                .map(|e| e.alternatives)
                .unwrap_or_default()
        };
        let scalar = |f: &FieldSpec| parsed(f.value.as_deref());
        let number = |f: &FieldSpec| {
            matches!(
                scalar(f).as_slice(),
                [Primary::Scalar {
                    kind: ScalarKind::Int | ScalarKind::Float | ScalarKind::Decimal,
                    ..
                }]
            )
        };
        let boolean = |f: &FieldSpec| {
            matches!(
                scalar(f).as_slice(),
                [Primary::Scalar {
                    kind: ScalarKind::Bool,
                    ..
                }]
            )
        };
        let mut seen = BTreeSet::new();
        let mut unique = |s: &str| {
            !s.trim().is_empty() && !s.contains('$') && seen.insert(s.to_ascii_lowercase())
        };
        match reader {
            BlockReader::BaseValue {
                value,
                multiples,
                unit,
                fixed_point,
                post_multiplier,
            } => {
                let last = Some(crate::source::RepeatPolicy::Last);
                let integer = |f: &FieldSpec| {
                    matches!(
                        scalar(f).as_slice(),
                        [Primary::Scalar {
                            kind: ScalarKind::Int,
                            ..
                        }]
                    )
                };
                if !number(value) || value.repeat != last {
                    return Err((
                        "value",
                        "base value requires a numeric field with repeat last",
                    ));
                }
                if unit.is_some_and(|s| s.trim().is_empty()) {
                    return Err(("unit", "a display unit cannot be empty"));
                }
                if let Some(multiplier) = post_multiplier {
                    if !integer(value) {
                        return Err(("value", "a separate multiplier requires an integer base"));
                    }
                    if !number(multiplier) || multiplier.repeat != last {
                        return Err((
                            "post_multiplier",
                            "expected a numeric multiplier with repeat last",
                        ));
                    }
                }
                if let Some(bounds) = fixed_point {
                    let scale = post_multiplier
                        .unwrap_or(value)
                        .decimal_places
                        .and_then(|places| 10i32.checked_pow(places.into()));
                    if !(bounds.min..=bounds.max).contains(&bounds.fallback)
                        || !scale.is_some_and(|scale| {
                            bounds.min.checked_mul(scale).is_some()
                                && bounds.max.checked_mul(scale).is_some()
                        })
                    {
                        return Err((
                            "fixed_point",
                            "expected decimal_places, signed 32-bit scaled bounds and an in-range fallback",
                        ));
                    }
                }
                if multiples.is_empty() {
                    return Err(("multiples", "expected at least one alternative base input"));
                }
                for input in multiples {
                    if input.multiplier == 0
                        || input.field.repeat != last
                        || input.field.default.is_some()
                        || !integer(input.field)
                    {
                        return Err((
                            "multiples",
                            "expected integer fields with repeat last, no default and a positive multiplier",
                        ));
                    }
                }
            }
            BlockReader::Threshold {
                value,
                use_alternative,
                alternative,
                less_than,
            } => {
                if !number(value) {
                    return Err(("value", "threshold requires a numeric field"));
                }
                if !boolean(use_alternative) {
                    return Err(("use_alternative", "threshold switch must be boolean"));
                }
                if !boolean(less_than) {
                    return Err(("less_than", "comparison switch must be boolean"));
                }
                if alternative.trim().is_empty() {
                    return Err(("alternative", "an alternative threshold needs a label"));
                }
            }
            BlockReader::Operand {
                name,
                value,
                shorthand,
                scopes,
            } => {
                if !name.repeat_as_reference {
                    return Err(("name", "operand name must use repeat_as_reference"));
                }
                if !number(value) || value.repeat != Some(crate::source::RepeatPolicy::Last) {
                    return Err(("value", "numeric operand must select the last occurrence"));
                }
                if parsed(shorthand.key.as_deref()) != scalar(name)
                    || scalar(value) != scalar(shorthand)
                    || value.decimal_places != shorthand.decimal_places
                    || value.auto_radix != shorthand.auto_radix
                    || shorthand.def.is_some()
                {
                    return Err((
                        "shorthand",
                        "shorthand needs the same name definition and numeric reader",
                    ));
                }
                if !scopes.iter().all(|s| unique(s)) {
                    return Err(("scopes", "scope tokens must be distinct nonempty literals"));
                }
            }
            BlockReader::Sample {
                entry,
                amount,
                mode,
                distinct,
                repeating,
                ..
            } => {
                if entry.trim().is_empty() || entry.contains('$') {
                    return Err(("entry", "entry must name a literal block key"));
                }
                if !matches!(
                    scalar(amount).as_slice(),
                    [Primary::Scalar {
                        kind: ScalarKind::Int,
                        ..
                    }]
                ) {
                    return Err(("amount", "sample size must be an integer"));
                }
                if !unique(&distinct)
                    || !unique(&repeating)
                    || self.literal_matches(mode, &distinct, false) != Some(true)
                    || self.literal_matches(mode, &repeating, false) != Some(true)
                {
                    return Err((
                        "mode",
                        "sampling modes must be distinct members of the mode field",
                    ));
                }
            }
            BlockReader::Export {
                target,
                value,
                retained_prefix,
                unary,
                binary,
                ..
            } => {
                if !matches!(scalar(target).as_slice(), [Primary::Def(_)])
                    || !matches!(parsed(target.key.as_deref()).as_slice(), [Primary::Enum(_)])
                {
                    return Err((
                        "target",
                        "export target must define a symbol under an enum key",
                    ));
                }
                let values = scalar(value);
                let has_prefix = values.iter().any(|item| {
                    let Primary::Literal(parts) = item else {
                        return false;
                    };
                    matches!(parts.as_slice(),
                        [expr::LiteralPart::Text(prefix), expr::LiteralPart::Hole(_), ..]
                        if prefix == &retained_prefix)
                });
                if retained_prefix.trim().is_empty() || !has_prefix {
                    return Err((
                        "retained_prefix",
                        "expected a literal prefix of the value matcher",
                    ));
                }
                if value.decimal_places.is_none()
                    || !values.iter().any(|item| {
                        matches!(
                            item,
                            Primary::Scalar {
                                kind: ScalarKind::Float | ScalarKind::Decimal,
                                ..
                            }
                        )
                    })
                {
                    return Err((
                        "value",
                        "export constants need a numeric branch with decimal_places",
                    ));
                }
                for (role, keys) in [("unary", unary), ("binary", binary)] {
                    for key in keys {
                        if !unique(&key)
                            || !values.iter().any(|item| match item {
                                Primary::Enum(arg) => first_name(arg)
                                    .and_then(|name| self.enums.get(&name))
                                    .is_some_and(|e| e.value.members().contains(&key)),
                                _ => false,
                            })
                        {
                            return Err((
                                role,
                                "export arities must name distinct members of the value enum",
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn check_form_value(
        &self,
        overloads: &FieldOverloads,
        expected: &str,
        bounds: impl Iterator<Item = (u32, Option<u32>)>,
    ) -> Option<&'static str> {
        let field = match overloads {
            FieldOverloads::One(field) => field.as_ref(),
            FieldOverloads::Many(fields) if fields.len() == 1 => &fields[0],
            FieldOverloads::Many(_) => return Some("form selector cannot be overloaded"),
        };
        let (mut min, mut max) = parse_card(&field.card).ok()?;
        if field.repeat.is_none() && max != Some(1) {
            return Some("a repeated form selector requires an explicit repeat policy");
        }
        min = min.max(1);
        for (lower, upper) in bounds {
            min = min.max(lower);
            if let Some(upper) = upper {
                max = Some(max.map_or(upper, |limit| limit.min(upper)));
            }
        }
        if max.is_some_and(|limit| limit < min) {
            return Some("form value conflicts with the occurrence bounds");
        }
        match self.literal_matches(field, expected, false) {
            Some(true) => None,
            Some(false) => Some("invalid form literal"),
            None => Some("form selector requires a bool, enum or literal field"),
        }
    }

    // Both features use closed scalar domains. Forms additionally exclude numbers.
    pub(super) fn literal_matches(
        &self,
        field: &FieldSpec,
        expected: &str,
        allow_numbers: bool,
    ) -> Option<bool> {
        let expr = self.aliases.parse(field.value.as_ref()?).ok()?;
        let valid = match expr.alternatives.as_slice() {
            [
                Primary::Scalar {
                    kind: expr::ScalarKind::Int,
                    range,
                },
            ] if allow_numbers => {
                let min = range.and_then(|r| r.min).map(|n| n.0 as i64);
                let max = range.and_then(|r| r.max).map(|n| n.0 as i64);
                crate::ir::int_matches(expected, min, max)
            }
            [
                Primary::Scalar {
                    kind: kind @ (expr::ScalarKind::Float | expr::ScalarKind::Decimal),
                    range,
                },
            ] if allow_numbers => crate::ir::float_matches(
                expected,
                *kind == expr::ScalarKind::Decimal,
                range.and_then(|r| r.min).map(|n| n.0),
                range.and_then(|r| r.max).map(|n| n.0),
            ),

            [
                Primary::Scalar {
                    kind: expr::ScalarKind::Bool,
                    ..
                },
            ] => expected.eq_ignore_ascii_case("yes") || expected.eq_ignore_ascii_case("no"),
            [Primary::Enum(arg)] => first_name(arg)
                .and_then(|name| self.enums.get(&name))
                .is_some_and(|info| {
                    let exact =
                        matches!(info.value, EnumSpec::Localised(spec) if spec.case_sensitive);
                    info.value.members().iter().any(|member| {
                        if exact {
                            member == expected
                        } else {
                            member.eq_ignore_ascii_case(expected)
                        }
                    })
                }),
            [Primary::Literal(parts)] => {
                matches!(parts.as_slice(), [expr::LiteralPart::Text(lit)] if lit.eq_ignore_ascii_case(expected))
            }
            _ => return None,
        };
        Some(valid)
    }
}
