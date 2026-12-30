//! Conservative rebasing of base facts when one scalar changes.
use crate::*;
use parser::{FileFormat, ParsedFile};
use std::sync::Arc;
use text::TextRange;

#[derive(Clone, Copy)]
pub(crate) struct Shift {
    pub(crate) token: TextRange,
    pub(crate) delta: i64,
}
impl Shift {
    fn point(&self, p: u32) -> Option<u32> {
        if p <= self.token.start() {
            Some(p)
        } else if p >= self.token.end() {
            u32::try_from(i64::from(p) + self.delta).ok()
        } else {
            None
        }
    }
    pub(crate) fn range(&self, r: TextRange) -> Option<TextRange> {
        TextRange::new(self.point(r.start())?, self.point(r.end())?)
    }
}
fn contains(outer: TextRange, inner: TextRange) -> bool {
    outer.start() <= inner.start() && inner.end() <= outer.end()
}

/// Reuses a full, no-workspace-facts base under the same rules/path/profile.
/// An unknown block must isolate the edited scalar from semantic dispatch;
/// every structural property and every retained source range is checked.
/// Anything less certain returns `None` for ordinary full lowering.
pub fn rebase_ignored_quoted_scalar(
    previous: &HirFile,
    syntax: Arc<ParsedFile>,
) -> Option<HirFile> {
    rebase_ignored_scalar_impl(previous, syntax, None)
}

/// Reuses structural facts only with the parser's exact previous-tree proof.
pub fn rebase_ignored_quoted_edit(
    previous: &HirFile,
    edit: &parser::QuotedScriptEdit<'_>,
) -> Option<HirFile> {
    if edit
        .original_token()
        .is_some_and(|token| token.kind() != parser::TokenKind::Quoted)
    {
        return None;
    }
    rebase_ignored_token_edit(previous, edit)
}

/// Rebase only values below an unselected block in the original base.
/// Recheck workspace reads separately, even when the CST is unchanged.
pub fn rebase_ignored_token_edit(
    previous: &HirFile,
    edit: &parser::ScriptTokenEdit<'_>,
) -> Option<HirFile> {
    if !edit.is_from(previous.syntax()) {
        return None;
    }
    rebase_ignored_scalar_impl(previous, edit.parsed(), edit.original_token())
}

/// Reuse lexical facts for a single value proven by the parser. Recheck
/// all semantics unless the same rules allocation and independent schema
/// also prove which top-level properties can keep their semantic facts.
pub fn rebase_script_value_edit(
    previous: &HirFile,
    edit: &parser::ScriptTokenEdit<'_>,
    path: &text::LogicalPath,
    profile: &GameProfile,
    ir: &rules::ir::RulesIr,
) -> Option<HirFile> {
    if !edit.is_from(previous.syntax()) || !previous.parameter_conditionals.is_empty() {
        return None;
    }
    let token = edit.original_token()?;
    let value = value_token(previous, token)?;
    let syntax = edit.parsed();
    let shift = Shift {
        token: value.range,
        delta: syntax.source().len() as i64 - previous.syntax.source().len() as i64,
    };
    let plan = lowering::replay::Plan::edited(previous, ir, path, shift);
    let collected = rebase_collected(previous, &syntax, &shift, value.quoted)?;
    if !collected.parameter_conditionals.is_empty()
        || collected.properties.len() != previous.properties.len()
    {
        return None;
    }
    Some(lower_shared_recorded(
        syntax,
        Some(path),
        Some(profile),
        Some(ir),
        None,
        true,
        collected,
        plan.map(Reuse::Edit),
    ))
}

fn value_token(previous: &HirFile, token: parser::SyntaxToken) -> Option<&HirScalar> {
    // Property keys, block headers and parameter condition names also
    // have scalar tokens. Only a value occurrence is eligible.
    let offset = previous
        .bare_values
        .partition_point(|value| value.range.start() < token.range().start());
    let scalar = previous.bare_values.get(offset)?;
    if scalar.range != token.range()
        || scalar.quoted != (token.kind() == parser::TokenKind::Quoted)
        || previous
            .parameter_conditionals
            .iter()
            .any(|p| contains(p.condition_range, scalar.range))
    {
        return None;
    }
    Some(scalar)
}

fn rebase_ignored_scalar_impl(
    previous: &HirFile,
    syntax: Arc<ParsedFile>,
    token: Option<parser::SyntaxToken>,
) -> Option<HirFile> {
    if !previous.uses_ir
        || previous.has_workspace_reads()
        || syntax.format() != FileFormat::Script
        || !previous.facts.dynamic_templates.is_empty()
        || previous
            .analysis_coverage
            .limits
            .contains(&analysis::AnalysisLimit::UnavailableTemplate)
        || !previous.facts.parameter_definitions.is_empty()
        || !previous.facts.parameter_references.is_empty()
    {
        return None;
    }
    let old = previous.syntax.source();
    let new = syntax.source();
    let proven = token.is_some();
    let scalar = if let Some(token) = token {
        value_token(previous, token)?
    } else {
        let prefix = text::common_prefix_bytes(old, new);
        if prefix == old.len() && prefix == new.len() {
            let mut result = previous.clone();
            result.syntax = syntax;
            return Some(result);
        }
        previous
            .properties
            .iter()
            .filter_map(|p| p.scalar.as_ref())
            .find(|s| {
                s.quoted
                    && s.range.start() as usize <= prefix
                    && prefix <= s.range.end() as usize
                    && old
                        .as_bytes()
                        .get(s.range.end() as usize..)
                        .is_some_and(|tail| new.as_bytes()[prefix..].ends_with(tail))
            })?
    };
    // A complete unknown block has no selected child schema. Its siblings can
    // observe only its unchanged block shape/key, never this nested scalar.
    // In pre-order the last enclosing property is the innermost one.
    let limit = previous
        .properties
        .partition_point(|p| p.key_range.start() < scalar.range.start());
    let ignored = previous.properties[..limit].iter().rfind(|p| {
        p.scalar.is_none()
            && p.value_range
                .is_some_and(|value| contains(value, scalar.range))
            && previous
                .field_fact_at(p.key_range)
                .is_none_or(|f| f.fields.is_empty())
    })?;
    let ignored_text = previous.syntax.text(ignored.value_range?)?.trim();
    if !ignored_text.starts_with('{') || !ignored_text.ends_with('}') {
        return None;
    }
    if previous
        .facts
        .overload_facts
        .iter()
        .any(|fact| contains(fact.container, scalar.range))
        || previous
            .facts
            .field_facts
            .iter()
            .any(|fact| contains(ignored.range, fact.range) && fact.range != ignored.key_range)
        || previous
            .facts
            .scope_facts
            .iter()
            .any(|fact| contains(ignored.range, fact.range) && fact.range != ignored.key_range)
        || previous
            .facts
            .schema_facts
            .iter()
            .any(|fact| contains(ignored.range, fact.range))
        || previous
            .facts
            .definitions
            .iter()
            .any(|d| contains(ignored.range, d.selection_range))
        || previous
            .facts
            .references
            .iter()
            .chain(&previous.facts.binding_references)
            .any(|r| contains(ignored.range, r.range))
    {
        return None;
    }
    let shift = Shift {
        token: scalar.range,
        delta: new.len() as i64 - old.len() as i64,
    };
    if !proven {
        let target = shift.range(scalar.range)?;
        // The lexer must still recognize exactly one closed quoted carrier.
        for (parsed, range) in [(&*previous.syntax, scalar.range), (&*syntax, target)] {
            if !parsed
                .tokens()
                .iter()
                .any(|token| token.kind() == parser::TokenKind::Quoted && token.range() == range)
                || parsed
                    .errors()
                    .iter()
                    .any(|error| contains(range, error.range))
            {
                return None;
            }
        }
    }
    let collected = if proven {
        rebase_collected(previous, &syntax, &shift, scalar.quoted)?
    } else {
        crate::collector::collect(&syntax)
    };
    if previous.properties.len() != collected.properties.len() {
        return None;
    }
    if !proven {
        for (old, new) in previous.properties.iter().zip(collected.properties.iter()) {
            if old.key != new.key
                || old.operator != new.operator
                || old.path != new.path
                || old.top_level != new.top_level
                || shift.range(old.key_range) != Some(new.key_range)
                || shift.range(old.range) != Some(new.range)
                || old.value_range.map(|r| shift.range(r)).transpose_option()? != new.value_range
            {
                return None;
            }
            match (&old.scalar, &new.scalar) {
                (None, None) => {}
                (Some(a), Some(b))
                    if a.quoted == b.quoted
                        && shift.range(a.range) == Some(b.range)
                        && (a.range == scalar.range || a.value == b.value) => {}
                _ => return None,
            }
        }
    }
    let mut result = previous.clone();
    if shift.delta != 0 || !proven {
        rebase_ranges(Arc::make_mut(&mut result.facts), &shift)?;
    }
    result.syntax = syntax;
    result.properties = collected.properties;
    result.localisation_entries = collected.localisation_entries;
    result.bare_values = collected.bare_values;
    result.unknown_constructs = collected.unknown_constructs;
    result.parameter_conditionals = collected.parameter_conditionals;
    Some(result)
}
fn rebase_ranges(result: &mut model::SemanticFacts, shift: &Shift) -> Option<()> {
    for fact in &mut result.field_facts {
        fact.range = shift.range(fact.range)?;
    }
    for fact in &mut result.scope_facts {
        fact.range = shift.range(fact.range)?;
    }
    for fact in &mut result.schema_facts {
        fact.range = shift.range(fact.range)?;
    }
    for fact in &mut result.definitions {
        fact.range = shift.range(fact.range)?;
        fact.selection_range = shift.range(fact.selection_range)?;
    }
    for fact in result
        .references
        .iter_mut()
        .chain(&mut result.binding_references)
    {
        fact.range = shift.range(fact.range)?;
    }
    for fact in &mut result.definition_attributes {
        fact.definition_range = shift.range(fact.definition_range)?;
    }
    for fact in &mut result.overload_facts {
        fact.range = shift.range(fact.range)?;
        fact.container = shift.range(fact.container)?;
    }
    for (container, guard) in &mut result.runtime_parameter_guards {
        *container = shift.range(*container)?;
        *guard = guard.map(|r| shift.range(r)).transpose_option()?;
    }
    Some(())
}

// Unchanged CST kinds/edges and unchanged bytes outside one scalar prove
// identical collector traversal, key paths, ordering, and decoded siblings.
fn rebase_collected(
    previous: &HirFile,
    syntax: &ParsedFile,
    shift: &Shift,
    quoted: bool,
) -> Option<crate::collector::CollectedFacts> {
    let raw = syntax.text(shift.range(shift.token)?)?.trim();
    // The collector scans quoted text for conditional parameter spans.
    // Inserting or removing them need not change a single CST edge.
    if raw.contains("[[") || previous.syntax.text(shift.token)?.contains("[[") {
        return Some(crate::collector::collect(syntax));
    }
    let decoded = if quoted {
        Arc::<str>::from(parser::decode_quoted_script_text(raw)?)
    } else {
        if raw.is_empty() {
            return None;
        }
        Arc::<str>::from(raw)
    };
    if !previous.localisation_entries.is_empty() {
        return None;
    }
    let mut collected = previous.collected_facts();
    let values = Arc::make_mut(&mut collected.bare_values);
    let pos = values.partition_point(|v| v.range.start() < shift.token.start());
    let edited = values.get_mut(pos)?;
    if edited.range != shift.token {
        return None;
    }
    edited.value = decoded;

    // A directly assigned scalar belongs to the immediately preceding
    // property in pre-order. A list item has no second occurrence to edit.
    let properties = &mut collected.properties;
    let limit = properties.partition_point(|p| p.key_range.start() < shift.token.start());
    if let Some(owner) = properties[..limit].last()
        && owner
            .scalar
            .as_ref()
            .is_some_and(|s| s.range == shift.token)
    {
        Arc::make_mut(properties)[limit - 1].scalar = Some(edited.clone());
    }
    if shift.delta == 0 {
        return Some(collected);
    }
    for value in &mut values[pos..] {
        value.range = shift.range(value.range)?;
    }
    for p in Arc::make_mut(properties) {
        // Earlier ancestors still need their end offsets updated.
        if p.range.end() <= shift.token.start() {
            continue;
        }
        p.key_range = shift.range(p.key_range)?;
        p.range = shift.range(p.range)?;
        p.value_range = p.value_range.map(|r| shift.range(r)).transpose_option()?;
        if let Some(value) = &mut p.scalar {
            value.range = shift.range(value.range)?;
        }
    }
    for value in Arc::make_mut(&mut collected.unknown_constructs) {
        value.range = shift.range(value.range)?;
    }
    for value in Arc::make_mut(&mut collected.parameter_conditionals) {
        value.range = shift.range(value.range)?;
        value.condition_range = shift.range(value.condition_range)?;
        value.name_range = shift.range(value.name_range)?;
    }
    Some(collected)
}
trait TransposeOption<T> {
    fn transpose_option(self) -> Option<Option<T>>;
}
impl<T> TransposeOption<T> for Option<Option<T>> {
    fn transpose_option(self) -> Option<Option<T>> {
        match self {
            None => Some(None),
            Some(value) => value.map(Some),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_preserves_an_earlier_workspace_dependency_and_rechecks_later_locals() {
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = game::eu4::runtime_rules().unwrap();
        let profile = game::eu4::profile();
        let path = text::LogicalPath::parse("events/inputs.txt").unwrap();
        let lower = |source: &str| {
            crate::lower_shared_with_ir(
                Arc::new(parser::parse(FileFormat::Script, source)),
                &path,
                &rules,
                &profile,
                &ir,
            )
        };
        let mut source = format!(
            "country_event = {{ id = first.1 immediate = {{ {} }} }}\n",
            "unknown_call = { ARG = yes } ".repeat(70)
        );
        source.push_str("country_event = { id = middle.1 immediate = { set_country_flag = local_flag add_stability = 1 } }\n");
        source.push_str("country_event = { id = final.1 immediate = { if = { limit = { has_country_flag = local_flag } add_stability = 2 } } }");
        let mut base = lower(&source);
        assert!(base.depends_on_symbol_facts());
        assert!(base.symbol_reads.is_none());
        assert!(!base.facts.runtime_parameter_guards.is_empty());
        let edit = parser::prepare_script_token_edit(
            base.syntax(),
            Arc::from(source.replacen("first.1", "first.2", 1)),
        )
        .unwrap();
        let shift = Shift {
            token: edit.original_token().unwrap().range(),
            delta: 0,
        };
        assert!(lowering::replay::Plan::edited(&base, &ir, &path, shift).is_none());
        let relowered = rebase_script_value_edit(&base, &edit, &path, &profile, &ir).unwrap();
        assert!(relowered == lower(&source.replacen("first.1", "first.2", 1)));
        assert!(Arc::ptr_eq(
            &relowered.properties()[0].path,
            &base.properties()[0].path
        ));
        for (old, new) in [
            ("add_stability = 1", "add_stability = -2"),
            ("local_flag", "another_flag"),
            ("middle.1", "x.1"),
        ] {
            source = source.replacen(old, new, 1);
            let edit = parser::prepare_script_token_edit(base.syntax(), Arc::from(source.as_str()))
                .unwrap();
            let next = rebase_script_value_edit(&base, &edit, &path, &profile, &ir).unwrap();
            assert!(next == lower(&source), "changed {old}");
            assert!(next.depends_on_symbol_facts());
            assert!(next.symbol_reads.is_none());
            base = next;
        }
    }

    #[test]
    fn edits_without_independent_roots_recompute_scripted_parameters() {
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = game::eu4::runtime_rules().unwrap();
        let profile = game::eu4::profile();
        let path = text::LogicalPath::parse("common/scripted_effects/test.txt").unwrap();
        let lower = |source: &str| {
            crate::lower_shared_with_ir(
                Arc::new(parser::parse(FileFormat::Script, source)),
                &path,
                &rules,
                &profile,
                &ir,
            )
        };
        let mut source =
            r#"sample = { set_country_flag = "test_$ARG$" add_prestige = 1 }"#.to_owned();
        let mut base = lower(&source);
        assert!(base.root_inputs.is_none());
        for (old, new) in [("$ARG$", "$OTHER$"), ("test_$OTHER$", "中文"), ("1", "-11")] {
            source = source.replacen(old, new, 1);
            let edit = parser::prepare_script_token_edit(base.syntax(), Arc::from(source.as_str()))
                .unwrap();
            let next = rebase_script_value_edit(&base, &edit, &path, &profile, &ir).unwrap();
            assert!(Arc::ptr_eq(
                &next.properties()[0].path,
                &base.properties()[0].path
            ));
            assert!(next == lower(&source), "changed {old}");
            base = next;
        }
    }

    #[test]
    fn consecutive_known_value_edits_match_full_event_lowering() {
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = game::eu4::runtime_rules().unwrap();
        let profile = game::eu4::profile();
        let path = text::LogicalPath::parse("events/edits.txt").unwrap();
        let lower = |source: &str| {
            crate::lower_shared_with_ir(
                Arc::new(parser::parse(FileFormat::Script, source)),
                &path,
                &rules,
                &profile,
                &ir,
            )
        };
        let mut text = (0..60)
            .map(|i| format!("country_event = {{ id = sample.{i} title = \"foo_{i}\" immediate = {{ add_prestige = {i} }} }}\r\n"))
            .collect::<String>();
        let mut base = lower(&text);
        for (old, new) in [
            ("sample.0 ", "example.1000 "),
            ("foo_30\"", "中文😀\\\"foo\""),
            ("add_prestige = 31 ", "add_prestige = 42 "),
            ("sample.59 ", "e.1 "),
            ("example.1000 ", "e.0 "),
        ] {
            text = text.replacen(old, new, 1);
            let edit =
                parser::prepare_script_token_edit(base.syntax(), Arc::from(text.as_str())).unwrap();
            let next = rebase_script_value_edit(&base, &edit, &path, &profile, &ir).unwrap();
            let cold = lower(&text);
            assert!(
                next.properties()
                    .iter()
                    .zip(base.properties())
                    .all(|(p, old)| Arc::ptr_eq(&p.path, &old.path))
            );
            assert!(next == cold, "replaced {old} with {new}");
            assert_eq!(next.symbol_reads.is_some(), cold.symbol_reads.is_some());
            assert!(rebase_script_value_edit(&cold, &edit, &path, &profile, &ir).is_none());
            base = next;
        }
        for (old, new) in [("title =", "desc ="), ("foo_1\"", "[[!PARAM] yes]\"")] {
            let edit = parser::prepare_script_token_edit(
                base.syntax(),
                Arc::from(text.replacen(old, new, 1)),
            )
            .unwrap();
            assert!(rebase_script_value_edit(&base, &edit, &path, &profile, &ir).is_none());
        }
    }

    #[test]
    fn bare_edits_rebase_only_values_hidden_inside_unknown_blocks() {
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = game::eu4::runtime_rules().unwrap();
        let profile = game::eu4::profile();
        let path = text::LogicalPath::parse("events/edits.txt").unwrap();
        let lower = |source: &str| {
            crate::lower_shared_with_ir(
                Arc::new(parser::parse(FileFormat::Script, source)),
                &path,
                &rules,
                &profile,
                &ir,
            )
        };
        let source = "country_event = { id = sample.1 immediate = { missing_effect = { list_value key = assigned [[PARAM] option = yes] } add_prestige = 1 } } country_event = { id = sample.2 }";
        let base = lower(source);
        for before in [
            "list_value",
            "assigned",
            "key",
            "missing_effect",
            "PARAM",
            "sample.1",
            "add_prestige",
        ] {
            for after in [
                "v",
                "abc.def",
                "新值😀",
                "$VALUE$",
                "zzzzzzzz",
                "0123456789",
            ] {
                let edited = source.replace(before, after);
                let edit =
                    parser::prepare_script_token_edit(base.syntax(), Arc::from(edited.as_str()))
                        .unwrap();
                assert!(rebase_ignored_quoted_edit(&base, &edit).is_none());
                let reused = rebase_ignored_token_edit(&base, &edit);
                if matches!(before, "list_value" | "assigned") {
                    let current = reused.unwrap();
                    assert_eq!(
                        Arc::ptr_eq(&base.facts, &current.facts),
                        before.len() == after.len()
                    );
                    assert_eq!(
                        Arc::ptr_eq(&base.properties, &current.properties),
                        before == "list_value" && before.len() == after.len()
                    );
                    assert_eq!(
                        Arc::ptr_eq(
                            &base.parameter_conditionals,
                            &current.parameter_conditionals
                        ),
                        before.len() == after.len()
                    );
                    assert_eq!(current, lower(&edited), "{edited}");
                    assert_eq!(base, lower(source));
                } else {
                    assert!(reused.is_none(), "{edited}");
                }
            }
        }
    }

    #[test]
    fn isolated_quoted_edits_match_full_base_lowering_and_reject_semantic_edits() {
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = game::eu4::runtime_rules().unwrap();
        let profile = game::eu4::profile();
        let path = text::LogicalPath::parse("events/quoted.txt").unwrap();
        let source = r#"country_event = { id = sample.1 title = "title_key" immediate = { for = { BODY = "spawn_rebels = { size = 1 }" } add_stability = 1 } } country_event = { id = sample.2 immediate = { set_country_flag = after } }"#;
        let lower = |source: &str| {
            crate::lower_shared_with_ir(
                Arc::new(parser::parse(FileFormat::Script, source)),
                &path,
                &rules,
                &profile,
                &ir,
            )
        };
        let base = lower(source);
        for value in [
            "spawn = { size = 1 }",
            " = { size = 1 }",
            "中😀 = yes",
            "[[!ARG]spawn = yes]",
            r#"a = \"quoted\""#,
        ] {
            let edited = source.replace("spawn_rebels = { size = 1 }", value);
            let syntax = Arc::new(parser::parse(FileFormat::Script, &edited));
            let actual =
                rebase_ignored_quoted_scalar(&base, syntax).expect("isolated unknown invocation");
            assert_eq!(actual, lower(&edited), "{value}");
            let edit =
                parser::prepare_script_quoted_edit(base.syntax(), Arc::from(edited.as_str()))
                    .unwrap();
            let incremental = rebase_ignored_quoted_edit(&base, &edit).unwrap();
            assert_eq!(incremental, actual, "proven structure: {value}");
            let other = lower(source);
            assert!(rebase_ignored_quoted_edit(&other, &edit).is_none());
        }
        for edited in [
            source.replace("title_key", "new_title"),
            source.replace("spawn_rebels = { size = 1 }", "\" } add_prestige = 2 #"),
            source.replace("for =", "capital ="),
        ] {
            assert!(
                rebase_ignored_quoted_scalar(
                    &base,
                    Arc::new(parser::parse(FileFormat::Script, &edited))
                )
                .is_none(),
                "{edited}"
            );
        }
        let with_facts = crate::lower_shared_with_ir_and_facts(
            Arc::new(parser::parse(FileFormat::Script, source)),
            &path,
            &rules,
            &profile,
            &ir,
            &rules::ir::NoSymbolFacts,
        );
        assert!(rebase_ignored_quoted_scalar(&with_facts, base.syntax.clone()).is_none());
    }
}
