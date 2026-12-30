use super::scope::property_children;
use super::{
    HirParameterReferenceKind, HirReferenceOrigin, ScopeState, ScopeValue, TemplateFragment,
    TemplateItem, TemplateValue, is_ir_scope_link, lower, lower_shared_with_ir,
    transition_ir_scope,
};
use game::eu4::{bootstrap_rules, first_party_ir, profile, runtime_rules};
use parser::{FileFormat, parse};
use rules::{GameProfile, RuleSet};
use std::sync::Arc;
use text::{LogicalPath, TextRange};

#[test]
fn range_properties_match_full_scan_for_repeated_and_nested_blocks() {
    let source = "root = { child = yes root = { child = no } } root = { child = maybe } broken = {";
    let hir = lower(parse(FileFormat::Script, source), &RuleSet::empty());
    for property in hir.properties() {
        for range in [
            property.range,
            property.key_range,
            property.value_range.unwrap_or(property.range),
        ] {
            let expected = hir
                .properties()
                .iter()
                .filter(|candidate| {
                    range.start() <= candidate.range.start() && candidate.range.end() <= range.end()
                })
                .map(|candidate| candidate.key_range)
                .collect::<Vec<_>>();
            let actual = hir
                .properties_in_range(range)
                .map(|candidate| candidate.key_range)
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "{range:?}");
            assert_eq!(
                hir.property_at_key_range(range).map(std::ptr::from_ref),
                hir.properties()
                    .iter()
                    .find(|property| property.key_range == range)
                    .map(std::ptr::from_ref),
                "exact key {range:?}"
            );
        }
    }
}

#[test]
fn ir_schema_fragment_keeps_its_root_schema_fact() {
    let ir = first_party_ir().expect("first-party IR");
    let schema = ir.schema_by_name("trigger").expect("trigger schema");
    let parsed = Arc::new(parse(FileFormat::Script, "always = yes"));
    let range = parsed.root().range();
    let hir = super::lower_ir_schema(
        Arc::clone(&parsed),
        &ir,
        schema,
        rules::ir::SubtypeSet::default(),
        ScopeState::initial(ScopeValue::Unknown),
        &rules::ir::NoSymbolFacts,
    );
    assert!(
        hir.schema_facts()
            .iter()
            .any(|fact| { fact.range == range && fact.schema == schema })
    );
    assert!(
        hir.schema_at(range.start())
            .is_some_and(|fact| fact.schema == schema)
    );
}

#[test]
fn shared_type_paths_use_the_top_level_key_filter() {
    let ir = first_party_ir().unwrap();
    let catalog = RuleSet::from_ir_catalog(&ir);
    let path = LogicalPath::parse("common/estate_crown_land/00_interactions.txt").unwrap();
    let hir = lower_shared_with_ir(
        Arc::new(parse(
            FileFormat::Script,
            "interaction = { test_interaction = {} } bonus = { test_bonus = {} }",
        )),
        &path,
        &catalog,
        &ir.game.profile,
        &ir,
    );
    let names: Vec<_> = hir
        .schema_facts()
        .iter()
        .map(|fact| ir.strings().resolve(ir.schema(fact.schema).name))
        .collect();
    assert!(
        names.iter().any(|name| name.contains("interaction")),
        "{names:?}"
    );
    assert!(names.iter().any(|name| name.contains("bonus")), "{names:?}");
}

#[test]
fn property_adjacency_preserves_duplicate_siblings_and_nested_children() {
    let hir = lower(
        parse(
            FileFormat::Script,
            concat!(
                "root = { ",
                "duplicate = { child = one } ",
                "duplicate = { child = two nested = { leaf = three } } ",
                "tail = yes",
                " }\n",
            ),
        ),
        &RuleSet::empty(),
    );
    let children = property_children(hir.properties());
    let root = hir
        .properties()
        .iter()
        .position(|property| property.top_level && property.key.as_ref() == "root")
        .expect("root property");
    let root_keys = children[root]
        .iter()
        .map(|index| hir.properties()[*index].key.as_ref())
        .collect::<Vec<_>>();
    assert_eq!(root_keys, ["duplicate", "duplicate", "tail"]);

    let second_duplicate = children[root][1];
    let duplicate_keys = children[second_duplicate]
        .iter()
        .map(|index| hir.properties()[*index].key.as_ref())
        .collect::<Vec<_>>();
    assert_eq!(duplicate_keys, ["child", "nested"]);
    let nested = children[second_duplicate][1];
    assert_eq!(children[nested].len(), 1);
    assert_eq!(hir.properties()[children[nested][0]].key.as_ref(), "leaf");
}

#[test]
fn lowering_retains_localisation_definition_ranges() {
    let parsed = parse(
        FileFormat::Localisation,
        "l_english:\n example_key:0 \"Example\"\n",
    );
    let hir = lower(parsed, &RuleSet::empty());

    assert_eq!(hir.localisation_entries().len(), 1);
    assert_eq!(hir.localisation_entries()[0].name, "example_key");
    let entry = &hir.localisation_entries()[0];
    assert!(entry.range.start() <= entry.name_range.start());
    assert!(entry.name_range.end() <= entry.range.end());
}

#[test]
fn localisation_bindings_use_the_achievement_field_and_nested_definition_keys() {
    let rules = runtime_rules().expect("first-party rules");
    for (path, source, kind, name, keys) in [
        (
            "common/achievements.txt",
            "test_achievement = { localization = TEST_PREFIX }",
            "achievement_loc",
            "TEST_PREFIX",
            &["TEST_PREFIX_NAME", "TEST_PREFIX_DESC"][..],
        ),
        (
            "common/ages/test.txt",
            "test_age = { objectives = { test_objective = { } } }",
            "game_age_objective",
            "test_objective",
            &["test_objective", "test_objective_desc"][..],
        ),
        (
            "common/governments/test.txt",
            "test_government = { reform_levels = { test_level = { reforms = { } } } }",
            "government_reform_level",
            "test_level",
            &["test_level"][..],
        ),
    ] {
        let hir = lower_with_profile(
            parse(FileFormat::Script, source),
            &LogicalPath::parse(path).unwrap(),
            &rules,
            &profile(),
        );
        let definition = hir
            .definitions()
            .iter()
            .find(|definition| definition.kind.as_ref() == kind && definition.name == name)
            .unwrap_or_else(|| panic!("missing {kind} definition for {name}"));
        let derived = hir
            .references()
            .iter()
            .filter(|reference| {
                reference.origin == HirReferenceOrigin::DerivedLocalisation
                    && reference.range == definition.selection_range
            })
            .map(|reference| reference.name.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(derived, keys.iter().copied().collect(), "{path}");
    }
}

#[test]
fn ir_display_bindings_do_not_depend_on_structural_flags() {
    let path = LogicalPath::parse("common/ideas/all.txt").unwrap();
    let ir = first_party_ir().unwrap();
    let rules = RuleSet::from_ir_catalog(&ir);
    let hir = lower_shared_with_ir(
        Arc::new(parse(
            FileFormat::Script,
            "country_idea = { free = yes } other_idea = { free = no }",
        )),
        &path,
        &rules,
        &profile(),
        &ir,
    );
    let display = hir
        .binding_references_for_hover()
        .iter()
        .map(|reference| reference.name.as_str())
        .collect::<Vec<_>>();
    let required = hir
        .references()
        .iter()
        .map(|reference| reference.name.as_str())
        .collect::<Vec<_>>();
    for name in ["country_idea_start", "other_idea_start"] {
        assert!(display.contains(&name), "{display:?}");
        assert!(
            !required.contains(&name),
            "optional display bindings must not become mandatory: {required:?}"
        );
    }
}

#[test]
fn required_self_bindings_reach_the_diagnostics_set() {
    // Cultures and their groups carry required self bindings: the instance
    // name is the localisation key the game shows, so a missing key is a
    // diagnostic, not just a silent hover miss.
    let path = LogicalPath::parse("common/cultures/cultures.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(
            FileFormat::Script,
            "nordic = { male_names = { } swedish = { } }\n",
        ),
        &path,
        &runtime_rules().expect("first-party rules"),
        &profile(),
    );
    let required = hir
        .references()
        .iter()
        .filter(|reference| reference.origin == HirReferenceOrigin::DerivedLocalisation)
        .map(|reference| reference.name.as_ref())
        .collect::<Vec<_>>();
    assert!(
        required.contains(&"swedish") && required.contains(&"nordic"),
        "culture and culture_group self bindings reach diagnostics: {required:?}"
    );
    assert!(!required.contains(&"male_names"));
}

#[test]
fn unbound_types_carry_no_implicit_localisation() {
    // The same-name convention exists only where a type declares it: an
    // unbound type has neither hover previews nor diagnostics from its
    // instance names.
    let path = LogicalPath::parse("common/on_action/a.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(FileFormat::Script, "on_startup = { effect = { } }\n"),
        &path,
        &runtime_rules().expect("first-party rules"),
        &profile(),
    );
    let derived = hir
        .references()
        .iter()
        .filter(|reference| reference.origin == HirReferenceOrigin::DerivedLocalisation)
        .map(|reference| reference.name.as_ref())
        .collect::<Vec<_>>();
    assert!(
        !derived.contains(&"on_startup"),
        "no implicit same-name reference for the unbound on_action type: {derived:?}"
    );
}

#[test]
fn profile_aware_lowering_produces_shared_typed_definitions_and_references() {
    let rules = bootstrap_rules();
    let path = LogicalPath::parse("events/profile_hir.txt").expect("logical path");
    let source = "country_event = { id = profile.1 title = profile_title immediate = { set_country_flag = seen } }\n";

    let hir = lower_with_profile(parse(FileFormat::Script, source), &path, &rules, &profile());

    assert!(hir.definitions().iter().any(|definition| {
        definition.kind.as_ref() == "event"
            && definition.name == "profile.1"
            && definition.selection_range != definition.range
    }));
    assert!(
        hir.definitions()
            .iter()
            .any(|definition| definition.kind.as_ref() == "country_flag"
                && definition.name == "seen")
    );
    assert!(hir.references().iter().any(|reference| {
        reference.kind.as_ref() == "localisation" && reference.name == "profile_title"
    }));
}

#[test]
fn first_party_semantic_localisation_rules_produce_references_without_profile_shorthand() {
    let rules = runtime_rules().expect("first-party rules");
    let path = LogicalPath::parse("events/semantic_hir.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(
            FileFormat::Script,
            "country_event = { id = semantic.1 title = semantic_title }\n",
        ),
        &path,
        &rules,
        &GameProfile::empty(rules.game_id()),
    );

    assert!(hir.references().iter().any(|reference| {
        reference.origin == HirReferenceOrigin::SemanticTyped
            && reference.kind.as_ref() == "localisation"
            && reference.name == "semantic_title"
    }));
}

#[test]
fn first_party_typed_values_produce_workspace_symbol_references() {
    let rules = runtime_rules().expect("first-party rules");
    let path = LogicalPath::parse("events/typed_reference.txt").expect("logical path");
    let source = concat!(
        "country_event = { id = declared.1 }\n",
        "country_event = { id = caller.1 immediate = { ",
        "country_event = { id = declared.1 } } }\n",
    );
    let hir = lower_with_profile(parse(FileFormat::Script, source), &path, &rules, &profile());

    let typed = hir
        .references()
        .iter()
        .filter(|reference| reference.origin == HirReferenceOrigin::SemanticTyped)
        .collect::<Vec<_>>();
    assert_eq!(typed.len(), 1, "typed references: {typed:?}");
    assert_eq!(typed[0].kind.as_ref(), "event");
    assert_eq!(typed[0].name, "declared.1");
    let reference_start =
        u32::try_from(source.rfind("declared.1").expect("call id")).expect("reference offset");
    assert_eq!(typed[0].range.start(), reference_start);
}

#[test]
fn identity_only_profile_does_not_create_game_specific_typed_facts() {
    let rules = bootstrap_rules();
    let path = LogicalPath::parse("events/profile_hir.txt").expect("logical path");
    let source = "country_event = { id = profile.1 title = profile_title }\n";
    let profile = GameProfile::empty(rules.game_id());

    let hir = super::lower_with_profile(parse(FileFormat::Script, source), &path, &rules, &profile);

    assert!(hir.definitions().is_empty());
    assert!(
        !hir.references()
            .iter()
            .any(|reference| reference.kind.as_ref() == "localisation")
    );
}

#[test]
fn equivalent_rule_alternatives_share_one_cached_transition() {
    let rules = runtime_rules().expect("embedded rules");
    let path = LogicalPath::parse("events/alternative_scope_hir.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(
            FileFormat::Script,
            concat!(
                "country_event = { immediate = { ",
                "multiply_variable = { which = amount value = 2 }",
                " } }\n",
            ),
        ),
        &path,
        &rules,
        &profile(),
    );

    let which = hir
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "which")
        .expect("alternative child");
    let fact = hir
        .scope_facts()
        .iter()
        .find(|fact| fact.range == which.key_range)
        .expect("equivalent alternatives should continue lowering");
    assert_eq!(
        fact.state.current.first(),
        Some(&ScopeValue::known(vec!["country".to_owned()]))
    );
}

#[test]
fn mission_trigger_boolean_containers_still_extract_scripted_references() {
    let rules = runtime_rules().expect("embedded rules");
    let path = LogicalPath::parse("missions/probe_scratch.txt").expect("logical path");
    // Real-world shape from a mod missions file: the scripted trigger sits under
    // trigger > OR > num_of_owned_provinces_with. Boolean containers (AND/OR/NOT)
    // must keep the trigger-context descent alive so the reference is extracted.
    let source = "series = { mission_one = { trigger = { OR = { num_of_owned_provinces_with = { value = 3 has_fort_building_trigger = yes } } } } }\n";
    let hir = lower_with_profile(parse(FileFormat::Script, source), &path, &rules, &profile());
    assert!(
        hir.references()
            .iter()
            .any(|reference| reference.kind.as_ref() == "scripted_trigger"
                && reference.name == "has_fort_building_trigger"),
        "scripted trigger reference must be extracted from mission trigger blocks"
    );

    let and_not = "series = { mission_one = { trigger = { AND = { has_fort_building_trigger = yes } NOT = { has_fort_building_trigger = yes } } } } }\n";
    let hir = lower_with_profile(
        parse(FileFormat::Script, and_not),
        &path,
        &rules,
        &profile(),
    );
    assert_eq!(
        hir.references()
            .iter()
            .filter(|reference| reference.kind.as_ref() == "scripted_trigger"
                && reference.name == "has_fort_building_trigger")
            .count(),
        2,
        "AND and NOT containers must keep extracting scripted trigger references"
    );
}

#[test]
fn profile_lowering_skips_substitutions_inside_condition_ranges() {
    let source = "block = { [[!$guard$] inner = $guard$ ] }\n";
    let path = LogicalPath::parse("common/scripted_effects/parameters.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(FileFormat::Script, source),
        &path,
        &bootstrap_rules(),
        &profile(),
    );

    // The `!$guard$` head keeps only its conditional reference; the nested substitution is
    // represented by it, so references stay ordered and non-overlapping.
    let references = hir.parameter_references();
    assert_eq!(references.len(), 2);
    assert_eq!(references[0].kind, HirParameterReferenceKind::Conditional);
    assert_eq!(references[1].name, "guard");
    assert_eq!(references[1].range, TextRange::new(30, 37).unwrap());
    assert!(
        references
            .windows(2)
            .all(|items| items[0].range.end() <= items[1].range.start())
    );

    // Inside the `!$guard$` head: the conditional reference must resolve instead of the
    // nested-substitution gap that overlapping ranges previously produced.
    assert!(matches!(
        hir.parameter_reference_at(13),
        Some(reference) if reference.kind == HirParameterReferenceKind::Conditional
    ));
}

#[test]
fn empty_and_whitespace_sources_lower_to_construct_free_trees() {
    for format in [FileFormat::Script, FileFormat::Localisation] {
        let hir = lower(parse(format, " \n\t\n"), &RuleSet::empty());
        assert!(
            hir.syntax().errors().is_empty(),
            "blank input must stay error-free"
        );
        assert!(hir.properties().is_empty());
        assert!(hir.definitions().is_empty());
        assert!(hir.unknown_constructs().is_empty());
    }
}

#[test]
fn unterminated_block_cascades_keep_nested_properties_and_bounded_errors() {
    let source = "intact = yes\nouter = {\n inner = {\n deep = yes\n";
    let hir = lower(parse(FileFormat::Script, source), &RuleSet::empty());

    // Both unterminated blocks are reported exactly once each.
    assert_eq!(hir.syntax().errors().len(), 2);
    let keys = hir
        .properties()
        .iter()
        .map(|property| property.key.as_ref())
        .collect::<Vec<_>>();
    for key in ["intact", "outer", "inner", "deep"] {
        assert!(
            keys.contains(&key),
            "property `{key}` must survive the cascade: {keys:?}"
        );
    }
    assert!(
        hir.unknown_constructs()
            .iter()
            .all(|unknown| unknown.range.end() <= u32::try_from(source.len()).unwrap_or(u32::MAX)),
        "no recovery construct may point past the source"
    );
}

fn lower_with_profile(
    parsed: parser::ParsedFile,
    path: &LogicalPath,
    catalog: &RuleSet,
    profile: &GameProfile,
) -> super::HirFile {
    if profile.game_id == "eu4" {
        let ir = first_party_ir().unwrap();
        super::lower_shared_with_ir_and_facts(
            Arc::new(parsed),
            path,
            catalog,
            profile,
            &ir,
            &FixtureMembers { ir: &ir },
        )
    } else {
        super::lower_with_profile(parsed, path, catalog, profile)
    }
}

fn ir_schema_name(schema: rules::ir::SchemaId) -> String {
    let ir = first_party_ir().unwrap();
    ir.strings().resolve(ir.schema(schema).name).to_owned()
}

struct FixtureMembers<'a> {
    ir: &'a rules::ir::RulesIr,
}
impl rules::ir::SymbolFacts for FixtureMembers<'_> {
    fn type_member(&self, ty: rules::ir::TypeId, name: &str) -> bool {
        match self.ir.strings().resolve(self.ir.type_info(ty).name) {
            "scripted_effect" => ["apply_effect", "on_mercenary_recruited_effect"].contains(&name),
            "scripted_trigger" => matches!(name, "has_fort_building_trigger" | "apply_trigger"),
            _ => false,
        }
    }
}

#[test]
fn nested_ambiguous_branches_share_preceding_but_not_speculative_declarations() {
    let source = serde_json::from_value(serde_json::json!({
        "files": {"sample": {"path":"sample","root":"root"}},
        "types":{"entity":{"subtypes":{"special":{}}}, "speculative":{}},
        "schemas":{
            "root":{"fields":{
                "declare":{"value":"def<entity.special>","card":"0..*"},
                "pick":[{"body":"a","card":"0..*"},{"body":"b","card":"0..*"}]
            },"patterns":[{"key":"ref<entity.special>","value":"bool","card":"0..*"}]},
            "a":{"fields":{
                "a":{"value":"bool","card":"1"},
                "private":{"value":"def<entity.special>","card":"0..1"},
                "inner":{"body":"root","card":"0..1"}
            }},
            "b":{"fields":{
                "b":{"value":"bool","card":"1"},
                "private":{"value":"def<speculative>","card":"0..1"},
                "inner":{"body":"root","card":"0..1"}
            }}
        }
    }))
    .unwrap();
    let ir = rules::lower::lower(&[("branches.json".into(), source)], Default::default()).unwrap();
    let text = "declare = before pick = { private = hidden inner = { declare = shared \
        pick = { inner = { before = yes shared = yes hidden = no } } } } \
        before = yes shared = yes hidden = no";
    let hir = lower_shared_with_ir(
        Arc::new(parse(FileFormat::Script, text)),
        &LogicalPath::parse("sample/test.txt").unwrap(),
        &RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    assert_eq!(
        hir.definitions()
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["before", "shared"]
    );
    assert_eq!(
        hir.references()
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["before", "shared", "before", "shared"]
    );
}

#[test]
fn ambiguous_branches_keep_preceding_local_subtype_attributes() {
    let ir=rules::lower::lower(&[("branches.json".into(),serde_json::from_value(serde_json::json!({
        "files":{"sample":{"path":"sample","root":"root"}},
        "types":{"entity":{"subtypes":{"special":{}}}},
        "schemas":{
            "root":{"fields":{"declare":{"value":"def<entity.special>","card":"0..*"},"choice":[
                {"body":"child_a","card":"0..*"},{"body":"child_b","card":"0..*"}]}},
            "child_a":{"fields":{"a":{"value":"bool","card":"1"}},"patterns":[{"key":"ref<entity.special>","value":"bool","card":"0..*"}]},
            "child_b":{"fields":{"b":{"value":"bool","card":"1"}},"patterns":[{"key":"ref<entity.special>","value":"bool","card":"0..*"}]}
        }
    })).unwrap())],Default::default()).unwrap();
    let hir = lower_shared_with_ir(
        Arc::new(parse(
            FileFormat::Script,
            "declare = present choice = { present = yes }",
        )),
        &LogicalPath::parse("sample/test.txt").unwrap(),
        &RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    let property = hir
        .properties()
        .iter()
        .find(|p| p.key.as_ref() == "present")
        .unwrap();
    assert!(
        hir.references()
            .iter()
            .any(|reference| reference.name == "present" && reference.range == property.key_range)
    );
    assert!(
        hir.overload_facts()
            .iter()
            .any(|fact| fact.validation == super::analysis::Validation::Invalid)
    );
    assert_eq!(
        hir.definition_attributes()
            .iter()
            .filter(|d| d.name == "present")
            .count(),
        1
    );
}

mod templates;

mod syntax;

mod scopes;
