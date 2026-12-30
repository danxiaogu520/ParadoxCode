//! Parse schema keys, cardinalities, definition names and parameter references.

use super::{Actual, SchemaRef};
use crate::expr::{self, Expr, Param, Primary, Segment};

/// The first named segment of a constructor argument.
pub(crate) fn first_name(argument: &expr::Argument) -> Option<String> {
    match argument {
        expr::Argument::Path(segments) | expr::Argument::Stripped { segments, .. } => {
            segments.iter().find_map(|segment| match segment {
                Segment::Name(name) => Some(name.clone()),
                Segment::Param(_) => None,
            })
        }
    }
}

/// All formal parameters appearing in a parsed expression.
pub(super) fn expr_params(parsed: &Expr) -> Vec<Param> {
    fn walk(parsed: &Expr, out: &mut Vec<Param>) {
        for alternative in &parsed.alternatives {
            match alternative {
                Primary::Param(param) => out.push(param.clone()),
                Primary::Ref(argument)
                | Primary::Def(argument)
                | Primary::Enum(argument)
                | Primary::Scope(argument) => {
                    if let Some(segments) = argument.segments() {
                        for segment in segments {
                            if let Segment::Param(param) = segment {
                                out.push(param.clone());
                            }
                        }
                    }
                }
                Primary::Literal(parts) => {
                    for part in parts {
                        if let expr::LiteralPart::Hole(hole) = part {
                            walk(hole, out);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(parsed, &mut out);
    out
}

/// The first `$name` spelled in a raw string, if any.
pub(super) fn first_param(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'$' {
            continue;
        }
        let next = bytes.get(index + 1)?;
        if next.is_ascii_alphabetic() || *next == b'_' {
            let rest = &raw[index + 1..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            return Some(rest[..end].to_owned());
        }
    }
    None
}

/// Parses `Name`, `Name<F1,F2>`.
pub(crate) fn parse_schema_key(raw: &str) -> Result<(String, Vec<String>), String> {
    let raw = raw.trim();
    let Some(open) = raw.find('<') else {
        if is_ident(raw) {
            return Ok((raw.to_owned(), Vec::new()));
        }
        return Err(format!("`{raw}` is not a schema name"));
    };
    if !raw.ends_with('>') {
        return Err(format!("schema name `{raw}` is missing its closing `>`"));
    }
    let name = raw[..open].trim();
    if !is_ident(name) {
        return Err(format!("`{name}` is not a schema name"));
    }
    let mut formals = Vec::new();
    for formal in raw[open + 1..raw.len() - 1].split(',') {
        let formal = formal.trim();
        if !is_ident(formal) {
            return Err(format!("`{formal}` is not a formal parameter name"));
        }
        formals.push(formal.to_owned());
    }
    if formals.is_empty() {
        return Err(format!("schema `{name}` has an empty parameter list"));
    }
    Ok((name.to_owned(), formals))
}

/// Parses `self`, `Name`, or `Name<arg, arg>`.
pub(crate) fn parse_schema_ref(raw: &str) -> Result<SchemaRef, String> {
    let raw = raw.trim();
    if raw == "self" {
        return Ok(SchemaRef {
            name: "self".to_owned(),
            args: Vec::new(),
        });
    }
    let Some(open) = raw.find('<') else {
        if is_ident(raw) {
            return Ok(SchemaRef {
                name: raw.to_owned(),
                args: Vec::new(),
            });
        }
        return Err(format!("`{raw}` is not a schema reference"));
    };
    if !raw.ends_with('>') {
        return Err(format!(
            "schema reference `{raw}` is missing its closing `>`"
        ));
    }
    let name = raw[..open].trim();
    if !is_ident(name) {
        return Err(format!("`{name}` is not a schema name"));
    }
    let mut args = Vec::new();
    for argument in raw[open + 1..raw.len() - 1].split(',') {
        let argument = argument.trim();
        if argument.is_empty() {
            return Err(format!("schema `{name}` has an empty argument"));
        }
        if let Some(parameter) = argument.strip_prefix('$') {
            if !is_ident(parameter) {
                return Err(format!("`{argument}` is not a schema argument"));
            }
            args.push(Actual::Param {
                name: parameter.to_owned(),
            });
        } else if is_ident(argument) {
            args.push(Actual::Name(argument.to_owned()));
        } else {
            return Err(format!(
                "`{argument}` is not a schema argument (only names and `$parameters` qualify)"
            ));
        }
    }
    Ok(SchemaRef {
        name: name.to_owned(),
        args,
    })
}

/// Parses `1`, `0..1`, `1..*`, `2..5`.
pub(crate) fn parse_card(raw: &str) -> Result<(u32, Option<u32>), String> {
    let raw = raw.trim();
    let (lower, upper) = raw.split_once("..").unwrap_or((raw, raw));
    let lower = lower.trim();
    let upper = upper.trim();
    let min = lower
        .parse::<u32>()
        .map_err(|_| format!("`{raw}` is not a card"))?;
    let max = if upper == "*" {
        None
    } else {
        Some(
            upper
                .parse::<u32>()
                .map_err(|_| format!("`{raw}` is not a card"))?,
        )
    };
    if max.is_some_and(|max| max < min) {
        return Err(format!(
            "card `{raw}` has a lower bound above its upper bound"
        ));
    }
    Ok((min, max))
}

/// Extract the root discriminator and separator for zero-based repeated block names.
pub(crate) fn ordinal_name_parts(raw: &str) -> Option<(&str, &str)> {
    let (field, separator) = raw.strip_prefix("ordinal:")?.split_once(':')?;
    (is_ident(field)
        && !separator.is_empty()
        && separator
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then_some((field, separator))
}

/// Checks the supported definition name sources.
pub(crate) fn parse_def_name(raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    if raw == "key" || raw == "file" || ordinal_name_parts(raw).is_some() {
        return Ok(());
    }
    if let Some(field) = raw.strip_prefix("field:")
        && is_ident(field.trim())
    {
        return Ok(());
    }
    Err(format!("`{raw}` is not a def name source"))
}

/// Parses `T` or `T.subtype`.
pub(crate) fn parse_def_type(raw: &str) -> Result<(String, Option<String>), String> {
    let raw = raw.trim();
    match raw.split_once('.') {
        Some((type_name, subtype)) if is_ident(type_name.trim()) && is_ident(subtype.trim()) => {
            Ok((type_name.trim().to_owned(), Some(subtype.trim().to_owned())))
        }
        None if is_ident(raw) => Ok((raw.to_owned(), None)),
        _ => Err(format!("`{raw}` is not a def type")),
    }
}

pub(super) fn is_ident(raw: &str) -> bool {
    let mut chars = raw.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphabetic() || first == '_')
        && chars.all(|next| next.is_ascii_alphanumeric() || next == '_')
}
