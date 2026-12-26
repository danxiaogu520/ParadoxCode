//! Literal-only checks for rules using the Lua table parser. The rule's enum
//! spellings preserve Lua's case sensitivity even though script enums are folded.
use crate::support::logical_path;
use crate::types::*;
use engine::{AnalysisSnapshot, DocumentId, SourceFileId};
use hir::Scope;
use parser::lua::{Key, Value};
use rules::ir::{DocumentParser, Field, FieldValue, Matcher, RootRule, RulesIr, SchemaId};
use std::collections::{HashMap, HashSet};
use text::{LogicalPath, TextRange};

pub(crate) enum Input<'a> {
    Document(&'a DocumentId),
    File(SourceFileId),
    Text(&'a LogicalPath, &'a str),
}

pub(crate) fn analyze(
    snapshot: &AnalysisSnapshot,
    input: Input<'_>,
    cancel: &CancellationToken,
) -> Result<Option<FileAnalysis>, Cancelled> {
    let (path, source, document, file) = match input {
        Input::Document(id) => {
            let Some(doc) = snapshot.document(id) else {
                return Ok(None);
            };
            let Some(path) = doc
                .path()
                .and_then(|p| logical_path(snapshot, p))
                .or_else(|| snapshot.rules().logical_path_for_uri(id.as_str()))
            else {
                return Ok(None);
            };
            let file = doc.path().and_then(|p| snapshot.source_file_id_for_path(p));
            (path, doc.text(), Some(id.clone()), file)
        }
        Input::File(id) => {
            let (Some(file), Some(state)) =
                (snapshot.source_files().get(&id), snapshot.file_state(id))
            else {
                return Ok(None);
            };
            (file.logical_path.clone(), state.source(), None, Some(id))
        }
        Input::Text(path, source) => (path.clone(), source, None, None),
    };
    let ir = snapshot.ir();
    let Some(schema) = schema(ir, &path) else {
        return Ok(None);
    };
    let catalog = Catalog::new(ir, schema);
    let mut diagnostics = Vec::new();
    parser::lua::visit_assignments(source, |keys, value, range| {
        cancel.checkpoint()?;
        if let Some(d) = catalog.check(keys, value, range)
            && diagnostics.last().is_none_or(|previous: &Diagnostic| {
                previous.range != d.range || previous.code != d.code
            })
        {
            diagnostics.push(d);
        }
        Ok::<_, Cancelled>(())
    })?;
    Ok(Some(FileAnalysis {
        coverage: Default::default(),
        revision: snapshot.revision(),
        document,
        file,
        format: None,
        scope: Scope::Unknown,
        diagnostics,
        symbols: Vec::new(),
        references: Vec::new(),
    }))
}

fn schema(ir: &RulesIr, path: &LogicalPath) -> Option<SchemaId> {
    let (_, rule) = ir.file_rule(path)?;
    match (rule.parser, &rule.root) {
        (DocumentParser::LuaTable, RootRule::Schema(schema)) => Some(*schema),
        _ => None,
    }
}

struct Catalog<'a> {
    ir: &'a RulesIr,
    fields: HashMap<&'a str, &'a Field>,
    tables: HashSet<&'a str>,
    roots: HashSet<&'a str>,
}

impl<'a> Catalog<'a> {
    fn new(ir: &'a RulesIr, schema: SchemaId) -> Self {
        let mut result = Self {
            ir,
            fields: HashMap::new(),
            tables: HashSet::new(),
            roots: HashSet::new(),
        };
        for &id in &ir.schema(schema).patterns {
            let field = ir.field(id);
            let Matcher::Enum { id } = ir.matcher(field.key) else {
                continue;
            };
            for row in &ir.enum_info(*id).rows {
                let path = ir.strings().resolve(row.spelling);
                result.fields.insert(path, field);
                for (end, _) in path.match_indices('.') {
                    result.tables.insert(&path[..end]);
                }
                result.roots.insert(path.split('.').next().unwrap_or(path));
            }
        }
        result
    }

    fn check(&self, keys: &[Key<'_>], value: Value<'_>, range: TextRange) -> Option<Diagnostic> {
        let first = keys.first()?;
        if !self
            .roots
            .iter()
            .any(|root| root.eq_ignore_ascii_case(first.name))
        {
            return None;
        }
        let mut path = String::new();
        for (index, key) in keys.iter().enumerate() {
            if index > 0 {
                path.push('.');
            }
            path.push_str(key.name);
            let leaf = index + 1 == keys.len();
            if !key.name.contains('.') && self.tables.contains(path.as_str()) {
                if leaf && !matches!(value, Value::Table | Value::Unknown) {
                    return Some(invalid(
                        &path,
                        range,
                        Severity::Error,
                        "expected a Lua table",
                    ));
                }
                continue;
            }
            if let Some(field) = self
                .fields
                .get(path.as_str())
                .filter(|_| !key.name.contains('.'))
            {
                if !leaf {
                    return Some(invalid(
                        &path,
                        key.range,
                        Severity::Error,
                        "this value is not a table",
                    ));
                }
                let FieldValue::Scalar(id) = field.value else {
                    return None;
                };
                let (severity, reason) =
                    check_value(self.ir.matcher(id), field.decimal_places, value)?;
                return Some(invalid(&path, range, severity, reason));
            }
            // A misspelled table in a constructor already has a diagnostic
            // on its own assignment. Report it only once for all descendants.
            let expected = self
                .tables
                .iter()
                .chain(self.fields.keys())
                .find(|k| k.eq_ignore_ascii_case(&path));
            let suffix = expected.map_or_else(String::new, |k| {
                format!(". Lua names are case-sensitive. Use `{k}`")
            });
            return Some(Diagnostic::new(
                DiagnosticCode::UnknownKey,
                Severity::Warning,
                key.range,
                format!("The game does not read the Lua key `{path}`{suffix}"),
            ));
        }
        None
    }
}

fn invalid(path: &str, range: TextRange, severity: Severity, reason: &str) -> Diagnostic {
    Diagnostic::new(
        DiagnosticCode::InvalidValue,
        severity,
        range,
        format!("`{path}` {reason}"),
    )
}

fn check_value(
    matcher: &Matcher,
    places: Option<u8>,
    value: Value<'_>,
) -> Option<(Severity, &'static str)> {
    if value == Value::Unknown {
        return None;
    }
    let reason = match (matcher, value) {
        (Matcher::Int { min, max }, Value::Number(n)) => {
            if !n.is_finite()
                || min.is_some_and(|m| n.trunc() < m as f64)
                || max.is_some_and(|m| n.trunc() > m as f64)
            {
                "exceeds the integer range"
            } else if n.fract() != 0.0 {
                return Some((
                    Severity::Warning,
                    "loses its fractional part when read as an integer",
                ));
            } else {
                return None;
            }
        }
        (Matcher::Float { min, max, .. }, Value::Number(n)) => {
            if !(n as f32).is_finite() || min.is_some_and(|m| n < m) || max.is_some_and(|m| n > m) {
                "exceeds the numeric range"
            } else {
                let scaled = n * 10f64.powi(i32::from(places?));
                if (scaled - scaled.round()).abs() > f64::EPSILON * scaled.abs().max(1.) * 2. {
                    return Some((
                        Severity::Warning,
                        "is rounded to the reader's fixed-point precision",
                    ));
                }
                return None;
            }
        }
        (Matcher::Int { .. } | Matcher::Float { .. }, _) => "requires a Lua number",
        (Matcher::Date, Value::String(Some(s))) if !date(s) => {
            "requires a date string such as 1444.11.11"
        }
        (Matcher::Date | Matcher::Scalar, Value::String(_)) => return None,
        (Matcher::Date | Matcher::Scalar, _) => "requires a Lua string",
        _ => return None,
    };
    Some((Severity::Error, reason))
}

fn date(text: &str) -> bool {
    let mut parts = text.split('.');
    let Some(year) = parts.next() else {
        return false;
    };
    if year.parse::<i32>().is_err() {
        return false;
    }
    let Some(month) = parts.next() else {
        return true;
    };
    let Some(day) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && (month.parse::<u8>().is_ok_and(|m| (1..=12).contains(&m))
            || matches!(
                month,
                "jan"
                    | "feb"
                    | "mar"
                    | "apr"
                    | "may"
                    | "jun"
                    | "jul"
                    | "aug"
                    | "sep"
                    | "oct"
                    | "nov"
                    | "dec"
            ))
        && day.parse::<u8>().is_ok_and(|d| (1..=31).contains(&d))
}
