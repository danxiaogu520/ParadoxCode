//! Literal-only queries for rules using the Lua table parser. The rule's enum
//! spellings preserve Lua's case sensitivity even though script enums are folded.
use crate::diagnostics::{Finding, LuaIssue, Reason};
use crate::hover::{HoverModel, code_span};
use crate::support::{contains, logical_path, starts_with_ignore_ascii_case};
use crate::types::*;
use engine::{AnalysisSnapshot, DocumentId, SourceFileId};
use hir::Scope;
use parser::lua::{Key, Value};
use rules::ir::{DocumentParser, Field, FieldValue, Matcher, RootRule, RulesIr, SchemaId};
use std::collections::{HashMap, HashSet};
use text::{LogicalPath, TextRange, TextSize};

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
    let diagnostics = check(ir, schema, source, cancel)?
        .into_iter()
        .map(|f| f.render(ir, snapshot.ui_language()))
        .collect();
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

pub(crate) fn file_findings(
    snapshot: &AnalysisSnapshot,
    id: SourceFileId,
    cancel: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    let (Some(file), Some(state)) = (snapshot.source_files().get(&id), snapshot.file_state(id))
    else {
        return Ok(Vec::new());
    };
    let Some(schema) = schema(snapshot.ir(), &file.logical_path) else {
        return Ok(Vec::new());
    };
    check(snapshot.ir(), schema, state.source(), cancel)
}

fn check(
    ir: &RulesIr,
    schema: SchemaId,
    source: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    let catalog = Catalog::new(ir, schema);
    let mut findings = Vec::new();
    parser::lua::visit_assignments(source, |keys, value, range| {
        cancel.checkpoint()?;
        if let Some(finding) = catalog.check(keys, value, range) {
            findings.push(finding);
        }
        Ok::<_, Cancelled>(())
    })?;
    Ok(crate::diagnostics::policy::decide(ir, None, findings))
}

fn schema(ir: &RulesIr, path: &LogicalPath) -> Option<SchemaId> {
    let (_, rule) = ir.file_rule(path)?;
    match (rule.parser, &rule.root) {
        (DocumentParser::LuaTable, RootRule::Schema(schema)) => Some(*schema),
        _ => None,
    }
}

pub(crate) struct Document<'a> {
    lang: text::UiLanguage,
    source: &'a str,
    ir: &'a RulesIr,
    schema: SchemaId,
}

pub(crate) fn document<'a>(
    snapshot: &'a AnalysisSnapshot,
    id: &DocumentId,
) -> Option<Document<'a>> {
    let doc = snapshot.document(id)?;
    let path = doc
        .path()
        .and_then(|p| logical_path(snapshot, p))
        .or_else(|| snapshot.rules().logical_path_for_uri(id.as_str()))?;
    let ir = snapshot.ir();
    Some(Document {
        lang: snapshot.ui_language(),
        source: doc.text(),
        ir,
        schema: schema(ir, &path)?,
    })
}

/// Stop at the first matching assignment, using exactly the same static path
/// rules as diagnostics. A literal subscript containing a dot is one key.
fn assignment_at(
    source: &str,
    position: TextSize,
    cancel: &CancellationToken,
) -> Result<Option<(String, TextRange)>, Cancelled> {
    let mut result = None;
    let _ = parser::lua::visit_assignments(source, |keys, _, _| {
        if cancel.checkpoint().is_err() {
            return Err(());
        }
        if let Some(leaf) = keys.last() {
            if leaf.range.start() > position {
                return Err(());
            }
            if contains(leaf.range, position) && keys.iter().all(|k| !k.name.contains('.')) {
                let path = keys.iter().map(|k| k.name).collect::<Vec<_>>().join(".");
                result = Some((path, leaf.range));
                return Err(());
            }
        }
        Ok(())
    });
    cancel.checkpoint()?;
    Ok(result)
}

impl Document<'_> {
    fn notes(&self, field: &Field, path: &str) -> impl Iterator<Item = &str> {
        let member = self.ir.member_doc(field.key, path);
        let general = field.doc.map(|s| self.ir.strings().resolve(s));
        member
            .into_iter()
            .chain(general.filter(|&note| Some(note) != member))
    }

    pub(crate) fn hover(
        &self,
        position: TextSize,
        cancel: &CancellationToken,
    ) -> Result<Option<Hover>, Cancelled> {
        let Some((path, range)) = assignment_at(self.source, position, cancel)? else {
            return Ok(None);
        };
        let catalog = Catalog::new(self.ir, self.schema);
        let mut model = HoverModel::new(self.lang, format!("### {}", code_span(&path)));
        let Some(field) = catalog.fields.get(path.as_str()) else {
            return Ok(self.ir.unmatched_key_doc(self.schema, &path).map(|doc| {
                model.push_documentation(doc);
                model.into_hover_with_range(range)
            }));
        };
        if let FieldValue::Scalar(matcher) = field.value {
            model.push_section(code_span(&crate::ir::semantic::describe(
                self.lang, self.ir, matcher,
            )));
        }
        for note in self.notes(field, &path) {
            model.push_documentation(note);
        }
        Ok(Some(model.into_hover_with_range(range)))
    }

    pub(crate) fn complete(
        &self,
        position: TextSize,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompletionItem>, Cancelled> {
        let offset = position as usize;
        let Some(before) = self.source.get(..offset) else {
            return Ok(Vec::new());
        };
        let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let start = before.trim_end_matches(ident).len();
        let end = self.source.len() - self.source[offset..].trim_start_matches(ident).len();
        let Some(replacement_range) = TextRange::new(start as u32, end as u32) else {
            return Ok(Vec::new());
        };
        // Complete just the open token into a valid assignment for the scanner.
        // This also rejects requests inside comments, strings and dynamic tables.
        let mut probe = before[..start].to_owned();
        let quoted = probe
            .strip_suffix(['\'', '"'])
            .is_some_and(|s| s.trim_end().ends_with('['));
        let quote = probe.as_bytes().last().copied();
        probe.push('_');
        if quoted {
            probe.push(quote.unwrap() as char);
            probe.push(']');
        }
        probe.push_str(" = 0");
        let Some((path, _)) = assignment_at(&probe, start as u32, cancel)? else {
            return Ok(Vec::new());
        };
        let Some(parent) = path.strip_suffix('_') else {
            return Ok(Vec::new());
        };
        let catalog = Catalog::new(self.ir, self.schema);
        let mut items = Vec::new();
        for (name, field) in catalog
            .tables
            .iter()
            .map(|&t| (t, None))
            .chain(catalog.fields.iter().map(|(&k, &v)| (k, Some(v))))
        {
            let Some(label) = name.strip_prefix(parent) else {
                continue;
            };
            if label.contains('.') || !starts_with_ignore_ascii_case(label, &before[start..]) {
                continue;
            }
            cancel.checkpoint()?;
            items.push(CompletionItem {
                label: label.to_owned(),
                kind: CompletionKind::Key,
                detail: if field.is_some() {
                    name.to_owned()
                } else {
                    text::localized!(self.lang, "{name} (table)", "{name}（表）")
                },
                documentation: field.and_then(|f| {
                    let notes = self
                        .notes(f, name)
                        .map(|note| game::rule_documentation(self.lang, note))
                        .collect::<Vec<_>>();
                    (!notes.is_empty()).then(|| notes.join("\n\n"))
                }),
                insert_text: label.to_owned(),
                replacement_range,
                sort_score: 0,
                deprecated: field.is_some_and(|f| f.deprecated),
                is_snippet: false,
                template_evidence: None,
                resolve_data: None,
            });
        }
        items.sort_unstable_by(|a, b| a.label.cmp(&b.label));
        Ok(items)
    }
}

struct Catalog<'a> {
    ir: &'a RulesIr,
    open: bool,
    fields: HashMap<&'a str, &'a Field>,
    tables: HashSet<&'a str>,
    roots: HashSet<&'a str>,
}

impl<'a> Catalog<'a> {
    fn new(ir: &'a RulesIr, schema: SchemaId) -> Self {
        let mut result = Self {
            ir,
            open: ir.schema(schema).open,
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

    fn check(&self, keys: &[Key<'_>], value: Value<'_>, range: TextRange) -> Option<Finding> {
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
                        LuaIssue::ExpectedTable,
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
                        LuaIssue::NotTable,
                    ));
                }
                let FieldValue::Scalar(id) = field.value else {
                    return None;
                };
                let (severity, reason) =
                    check_value(self.ir.matcher(id), field.decimal_places, value)?;
                return Some(invalid(&path, range, severity, reason));
            }
            // An open catalog only describes known paths. Its sources may have
            // additional keys that are valid for the game.
            if self.open {
                return None;
            }
            // A misspelled table in a constructor already has a diagnostic
            // on its own assignment. Report it only once for all descendants.
            let expected = self
                .tables
                .iter()
                .chain(self.fields.keys())
                .find(|k| k.eq_ignore_ascii_case(&path));
            return Some(Finding::new(
                DiagnosticCode::UnknownKey,
                Severity::Warning,
                key.range,
                Reason::LuaKey {
                    path,
                    spelling: expected.map(|key| key.to_string()),
                },
            ));
        }
        None
    }
}

fn invalid(path: &str, range: TextRange, severity: Severity, issue: LuaIssue) -> Finding {
    let code = match issue {
        LuaIssue::ExpectedTable | LuaIssue::NotTable => DiagnosticCode::InvalidShape,
        LuaIssue::IntegerRange | LuaIssue::NumberRange => DiagnosticCode::OutOfRange,
        LuaIssue::Fraction | LuaIssue::Rounding => DiagnosticCode::ReaderWarning,
        LuaIssue::Number => DiagnosticCode::InvalidNumber,
        LuaIssue::Date => DiagnosticCode::InvalidDate,
        LuaIssue::String => DiagnosticCode::InvalidValue,
    };
    Finding::new(
        code,
        severity,
        range,
        Reason::LuaValue {
            path: path.to_owned(),
            issue,
        },
    )
}

fn check_value(
    matcher: &Matcher,
    places: Option<u8>,
    value: Value<'_>,
) -> Option<(Severity, LuaIssue)> {
    if value == Value::Unknown {
        return None;
    }
    let reason = match (matcher, value) {
        (Matcher::Int { min, max }, Value::Number(n)) => {
            if !n.is_finite()
                || min.is_some_and(|m| n.trunc() < m as f64)
                || max.is_some_and(|m| n.trunc() > m as f64)
            {
                LuaIssue::IntegerRange
            } else if n.fract() != 0.0 {
                return Some((Severity::Warning, LuaIssue::Fraction));
            } else {
                return None;
            }
        }
        (Matcher::Float { min, max, .. }, Value::Number(n)) => {
            if !(n as f32).is_finite() || min.is_some_and(|m| n < m) || max.is_some_and(|m| n > m) {
                LuaIssue::NumberRange
            } else {
                let scaled = n * 10f64.powi(i32::from(places?));
                if (scaled - scaled.round()).abs() > f64::EPSILON * scaled.abs().max(1.) * 2. {
                    return Some((Severity::Warning, LuaIssue::Rounding));
                }
                return None;
            }
        }
        (Matcher::Int { .. } | Matcher::Float { .. }, _) => LuaIssue::Number,
        (Matcher::Date, Value::String(Some(s))) if !date(s) => LuaIssue::Date,
        (Matcher::Date | Matcher::Scalar, Value::String(_)) => return None,
        (Matcher::Date | Matcher::Scalar, _) => LuaIssue::String,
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
