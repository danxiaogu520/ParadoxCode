//! Behavior contracts for the maintained source bundle, independent of the legacy converter.
use std::path::Path;
use std::sync::OnceLock;

use rules::ir::{
    DefName, FieldId, FieldValue, NoSymbolFacts, RootRule, RulesIr, SchemaId, Shape, SymbolFacts,
    TypeId,
};
use rules::source::ControlKind;
use text::LogicalPath;

fn ir() -> &'static RulesIr {
    static IR: OnceLock<RulesIr> = OnceLock::new();
    IR.get_or_init(|| {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules/eu4");
        let sources = rules::bundle::load_directory(&directory).expect("first-party source bundle");
        rules::lower::lower(&sources.files, sources.game).expect("checked first-party IR")
    })
}

fn schema(ir: &RulesIr, name: &str) -> SchemaId {
    ir.schema_by_name(name)
        .unwrap_or_else(|| panic!("schema {name}"))
}

fn exact(ir: &RulesIr, schema: SchemaId, key: &str, shape: Shape) -> FieldId {
    let symbol = ir.strings().lookup_folded(key).expect("field spelling");
    let fields = ir.schema(schema).exact.get(&symbol).expect("exact field");
    let mut candidates = fields
        .iter()
        .copied()
        .filter(|field| ir.shape(*field) == Some(shape));
    let field = candidates
        .next()
        .unwrap_or_else(|| panic!("{key}: {shape:?}"));
    assert!(candidates.next().is_none(), "unexpected overload for {key}");
    field
}

fn predicates_iterators_and_weighted_branches_keep_their_behavior() {
    let ir = ir();
    let trigger = schema(ir, "trigger");
    let effect = schema(ir, "effect");
    let always = exact(ir, trigger, "always", Shape::Scalar);
    assert_eq!(
        ir.field(always).control.as_ref().unwrap().kind,
        ControlKind::Constant
    );
    assert!(
        ir.field(exact(ir, trigger, "is_capital", Shape::Scalar))
            .control
            .is_none()
    );

    let iterator = exact(ir, trigger, "any_country", Shape::Block);
    assert_eq!(ir.child(iterator, trigger), Some(trigger));
    assert_eq!(
        ir.field(iterator).scope.as_ref().unwrap().push,
        ir.strings().lookup_folded("country")
    );
    for key in ["every_country", "random_country"] {
        let field = exact(ir, effect, key, Shape::Block);
        assert_eq!(ir.field(field).card.min, 0, "optional invocation {key}");
        assert_eq!(
            ir.field(field).scope.as_ref().unwrap().push,
            ir.strings().lookup_folded("country")
        );
    }
    let any_country = ir.strings().lookup_folded("any_country").unwrap();
    assert!(!ir.schema(effect).exact.contains_key(&any_country));
    assert!(ir.scopes.link(ir.strings(), any_country).is_none());
    let owner = ir.strings().lookup_folded("owner").unwrap();
    assert!(ir.scopes.link(ir.strings(), owner).is_some());
    assert_eq!(
        ir.field(exact(ir, effect, "add_prestige", Shape::Scalar))
            .card
            .min,
        0
    );

    let weighted = schema(ir, "effect__random_list");
    let branch = ir
        .schema(weighted)
        .patterns
        .iter()
        .copied()
        .find(|field| ir.scalar_matches(ir.field(*field).key, "10", &NoSymbolFacts))
        .expect("weighted branch");
    let body = ir.child(branch, weighted).expect("weighted branch body");
    exact(ir, body, "trigger", Shape::Block);
    exact(ir, body, "modifier", Shape::Block);
    exact(ir, body, "add_prestige", Shape::Scalar);
}

fn nested_definitions_use_their_actual_body_and_name_source() {
    let ir = ir();
    let missions = schema(ir, "mission_series_body");
    let mission_type = ir.type_by_name("mission").unwrap();
    let mission = ir
        .schema(missions)
        .patterns
        .iter()
        .copied()
        .find(|field| {
            ir.field(*field)
                .def
                .as_ref()
                .is_some_and(|def| def.type_id == mission_type)
        })
        .expect("mission definition");
    assert_eq!(ir.field(mission).def.as_ref().unwrap().name, DefName::Key);
    let body = ir.child(mission, missions).expect("direct mission body");
    // These fields must be immediately inside a mission, without a synthetic map wrapper.
    exact(ir, body, "trigger", Shape::Block);
    exact(ir, body, "effect", Shape::Block);
    exact(ir, body, "icon", Shape::Scalar);

    let path = LogicalPath::parse("interface/test.gfx").unwrap();
    let RootRule::Schema(root) = ir.root_rule(&path).expect("gfx root") else {
        panic!("gfx schema root")
    };
    let container_field = exact(ir, *root, "spriteTypes", Shape::Block);
    let container = ir.child(container_field, *root).unwrap();
    let sprite = exact(ir, container, "spriteType", Shape::Block);
    let definition = ir.field(sprite).def.as_ref().expect("sprite definition");
    assert_eq!(definition.type_id, ir.type_by_name("sprite").unwrap());
    assert_eq!(
        definition.name,
        DefName::Field(ir.strings().lookup_folded("name").unwrap())
    );
    let body = ir.child(sprite, container).unwrap();
    exact(ir, body, "name", Shape::Scalar);
    exact(ir, body, "texturefile", Shape::Scalar);

    let path = LogicalPath::parse("history/wars/test.txt").unwrap();
    let RootRule::Instance {
        def: Some(def),
        body: Some(body),
        ..
    } = ir.root_rule(&path).unwrap()
    else {
        panic!("war instance root")
    };
    assert_eq!(def.type_id, ir.type_by_name("war_history").unwrap());
    assert_eq!(def.name, DefName::File);
    exact(ir, *body, "name", Shape::Scalar);
}

struct PowerFacts(TypeId);

impl SymbolFacts for PowerFacts {
    fn type_member(&self, type_id: TypeId, name: &str) -> bool {
        type_id == self.0 && name == "test_power"
    }
}

fn inherited_modifiers_and_numeric_trigger_domains_validate_values() {
    let ir = ir();
    let facts = PowerFacts(ir.type_by_name("government_mechanic_power").unwrap());
    for name in ["policy_body", "fervor_body"] {
        let body = schema(ir, name);
        let field = exact(ir, body, "global_tax_modifier", Shape::Scalar);
        let rules::ir::FieldValue::Scalar(value) = ir.field(field).value else {
            unreachable!()
        };
        assert!(ir.scalar_matches(value, "0.1", &NoSymbolFacts));
        assert!(!ir.scalar_matches(value, "invalid", &NoSymbolFacts));

        let template = ir
            .schema(body)
            .patterns
            .iter()
            .copied()
            .find(|field| ir.scalar_matches(ir.field(*field).key, "monthly_test_power", &facts))
            .expect("inherited typed modifier template");
        assert!(!ir.scalar_matches(ir.field(template).key, "monthly_unknown_power", &facts));
        let rules::ir::FieldValue::Scalar(value) = ir.field(template).value else {
            panic!("scalar modifier")
        };
        assert!(ir.scalar_matches(value, "1.5", &facts));
        assert!(!ir.scalar_matches(value, "yes", &facts));
    }

    for name in [
        "effect",
        "trigger__variable_arithmetic_trigger",
        "new_diplomatic_action_body__ai_acceptance__add_entry",
    ] {
        let parent = schema(ir, name);
        let call = exact(ir, parent, "export_to_variable", Shape::Block);
        let target = ir.child(call, parent).unwrap();
        assert_eq!(target, schema(ir, "effect__export_to_variable"));
        let field = exact(ir, target, "value", Shape::Scalar);
        let rules::ir::FieldValue::Scalar(value) = ir.field(field).value else {
            panic!("scalar export value")
        };
        for accepted in [
            "num_of_total_ports",
            "ADM",
            "war_exhaustion",
            "0123",
            "1.",
            "-0.125",
            "trigger_value:num_of_revolutionary_guard",
            "trigger_value:always",
            "trigger_value:advisor_exists",
            "trigger_value:is_advisor_employed",
            "trigger_value:capital",
            "trigger_value:trust",
            "trigger_value:has_rival",
            "trigger_value:antagonize",
            "trigger_value:mercenary_percentage",
            "modifier:immortal",
            "modifier:reduced_native_attacks",
            "trigger_value:is_core",
            "adm_tech",
        ] {
            assert!(
                ir.scalar_matches(value, accepted, &NoSymbolFacts),
                "{name}: {accepted}"
            );
        }
        for invalid in [
            "num_of_loans",
            "adm",
            "Adm",
            "WAR_EXHAUSTION",
            "variable:reserve",
            ".4",
            "+2",
            "--1",
            "2.4.1",
            "1e2",
            "NaN",
            "2147483.648",
            "trigger_value:primary_culture",
        ] {
            assert!(
                !ir.scalar_matches(value, invalid, &NoSymbolFacts),
                "{name}: {invalid}"
            );
        }
        for excluded in [
            "has_heir",
            "exists",
            "reform_level",
            "has_opinion_diff",
            "has_active_fervor",
            "has_estate",
            "is_religion_grant_colonial_claim",
            "is_incident_active",
            "has_reform_on_level",
            "empire_of_china_has_active_decree",
            "adm_tech",
            "highest_supply_limit_in_area",
            "was_never_end_game_tag_trigger",
        ] {
            assert!(
                !ir.scalar_matches(value, &format!("trigger_value:{excluded}"), &NoSymbolFacts),
                "{name}: {excluded} cannot be exported as a trigger value"
            );
        }
        assert!(!ir.scalar_matches(
            value,
            "trigger_value:test_scripted_trigger",
            &ModifierFacts(ir)
        ));
        assert!(!ir.scalar_matches(value, "trigger_value:test_scripted_trigger", &NoSymbolFacts));
        assert!(ir.scalar_matches(value, "modifier:global_tax_modifier", &NoSymbolFacts));
        assert!(ir.scalar_matches(value, "modifier:local_tax_modifier", &NoSymbolFacts));
        assert!(!ir.scalar_matches(value, "modifier:invented_modifier_name", &NoSymbolFacts));
    }
}

struct ModifierFacts<'a>(&'a RulesIr);

impl SymbolFacts for ModifierFacts<'_> {
    fn template_accepts_no_arguments(
        &self,
        type_id: TypeId,
        name: &str,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        (!checkpoint()).then(|| self.type_member(type_id, name))
    }

    fn type_member(&self, type_id: TypeId, name: &str) -> bool {
        matches!(
            (
                self.0.strings().resolve(self.0.type_info(type_id).name),
                name
            ),
            ("government_mechanic_power", "test_power")
                | ("estate", "estate_test")
                | ("faction", "test_faction")
                | ("estate_modifier", "test_estate_modifier")
                | ("scripted_trigger", "test_scripted_trigger")
        )
    }
}

fn government_power_commands_accept_fractional_values() {
    let ir = ir();
    for (root, command) in [
        ("trigger", "has_government_power"),
        ("effect", "add_government_power_scaled_to_seats"),
    ] {
        let root = schema(ir, root);
        let body = ir
            .child(exact(ir, root, command, Shape::Block), root)
            .expect("government power command body");
        let field = exact(ir, body, "value", Shape::Scalar);
        let rules::ir::FieldValue::Scalar(matcher) = ir.field(field).value else {
            panic!("expected scalar value for {command}");
        };
        for accepted in ["0.01", "-0.01", "25"] {
            assert!(
                ir.scalar_matches(matcher, accepted, &NoSymbolFacts),
                "{command} must accept {accepted}"
            );
        }
        assert!(!ir.scalar_matches(matcher, "invalid", &NoSymbolFacts));
    }
}

fn modifier_key_queries_select_the_set_independently_of_the_modifier_name() {
    let ir = ir();
    let facts = ModifierFacts(ir);
    let domain = |name| {
        let field = exact(ir, schema(ir, name), "which", Shape::Scalar);
        let rules::ir::FieldValue::Scalar(matcher) = ir.field(field).value else {
            panic!("scalar modifier selector")
        };
        matcher
    };
    let global = domain("trigger__has_global_modifier_value");
    let local = domain("trigger__has_local_modifier_value");
    assert!(ir.scalar_matches(global, "global_tax_modifier", &facts));
    assert!(ir.scalar_matches(global, "local_tax_modifier", &facts));
    assert!(ir.scalar_matches(local, "local_tax_modifier", &facts));
    assert!(ir.scalar_matches(local, "global_tax_modifier", &facts));
    for query in [global, local] {
        assert!(!ir.scalar_matches(query, "LOCAL_TAX_MODIFIER", &facts));
        assert!(!ir.scalar_matches(query, "missing_modifier", &facts));
    }
    for name in [
        "monthly_test_power",
        "test_influence_modifier",
        "test_loyalty_modifier",
        "test_privilege_slots",
        "test_faction_influence",
        "test_power_gain_modifier",
        "test_estate_modifier",
    ] {
        assert!(ir.scalar_matches(global, name, &facts), "{name}");
        assert!(ir.scalar_matches(local, name, &facts), "{name}");
        assert!(
            !ir.scalar_matches(global, name, &NoSymbolFacts),
            "missing definition: {name}"
        );
    }
}

fn typed_target_fields_validate_the_value_scope() {
    let ir = ir();
    for (schema_name, key) in [
        ("trigger", "alliance_with"),
        ("trigger", "controlled_by"),
        ("trigger", "absolutism"),
        ("trigger", "monthly_income"),
        ("trigger", "owned_by"),
        ("trigger", "total_own_and_non_tributary_subject_development"),
        ("trigger__has_trade_modifier", "who"),
        ("effect__add_trade_modifier", "who"),
    ] {
        let field = exact(ir, schema(ir, schema_name), key, Shape::Scalar);
        let FieldValue::Scalar(matcher) = ir.field(field).value else {
            panic!("expected a scalar target for {schema_name}.{key}");
        };
        assert!(
            ir.scalar_matches(matcher, "owner", &NoSymbolFacts),
            "{schema_name}.{key}"
        );
        assert!(
            !ir.scalar_matches(matcher, "capital_scope", &NoSymbolFacts),
            "{schema_name}.{key}"
        );
    }

    for name in [
        "owns",
        "owns_or_subject_of",
        "owns_or_vassal_of",
        "owns_or_non_sovereign_subject_of",
    ] {
        let owns = exact(ir, schema(ir, "trigger"), name, Shape::Scalar);
        let FieldValue::Scalar(matcher) = ir.field(owns).value else {
            panic!("expected a province ID for {name}");
        };
        assert!(!ir.scalar_matches(matcher, "capital_scope", &NoSymbolFacts));
        assert!(!ir.scalar_matches(matcher, "owner", &NoSymbolFacts));
        assert!(
            matches!(ir.matcher(matcher), rules::ir::Matcher::Ref(rules::ir::RefTarget::Type {type_id,..}) if ir.strings().resolve(ir.type_info(*type_id).name) == "province_id")
        );
    }
}

// One corpus load per test process; each helper keeps its behavior assertions.
#[test]
fn first_party_behavior_contracts() {
    predicates_iterators_and_weighted_branches_keep_their_behavior();
    nested_definitions_use_their_actual_body_and_name_source();
    inherited_modifiers_and_numeric_trigger_domains_validate_values();
    government_power_commands_accept_fractional_values();
    modifier_key_queries_select_the_set_independently_of_the_modifier_name();
    typed_target_fields_validate_the_value_scope();
}

#[test]
fn eu4_builtin_shapes_and_exports() {
    let ir = ir();
    let trigger = schema(ir, "trigger");
    let cap = ir.strings().lookup_folded("trigger_value_export").unwrap();
    let exported = ir
        .schema(trigger)
        .exact
        .values()
        .filter(|ids| {
            ids.iter()
                .any(|id| ir.field(*id).capabilities.contains(&cap))
        })
        .count();
    assert_eq!(exported, 572, "EU4 1.37.5 built-in trigger export types");

    for (context, shape, names) in [
        (
            "trigger",
            Shape::Block,
            &[
                "all_controlled_province",
                "all_owned_or_non_tributary_subject_province",
                "all_owned_or_subject_province",
                "all_owned_province_cumulative",
                "all_target_province",
                "antagonize",
                "any_controlled_province",
                "any_owned_or_non_tributary_subject_province",
                "any_owned_or_subject_province",
                "any_state",
                "any_target_province",
                "befriend",
                "hre_majority",
                "protect",
                "reverse_has_opinion_diff",
                "rival",
                "threat",
                "trader_has_active_policy",
                "vassalize",
            ][..],
        ),
        (
            "trigger",
            Shape::Scalar,
            &[
                "ai_wants_raise_rajput",
                "banner_percentage",
                "border_friction_claim",
                "can_create_marches",
                "can_release",
                "caravel_percentage",
                "carolean_percentage",
                "consort_dynasty",
                "consort_has_dynasty_of_ruler",
                "country_has_center_of_trade_of_level",
                "dominant_religion_by_provinces",
                "galleass_percentage",
                "galleon_percentage",
                "geobukseon_percentage",
                "has_hostile_troops",
                "has_not_spawned_rebels",
                "has_owner_secondary_religion_group",
                "has_professionalism_modifier",
                "has_rival",
                "has_saved_name",
                "hussars_percentage",
                "ironman_difficulty_check",
                "is_admiral",
                "leads_coalition",
                "log",
                "man_of_war_percentage",
                "mercenary_percentage",
                "musketeer_percentage",
                "negative_balance_in_two_months",
                "normal_regiment_percentage",
                "num_of_trade_companies_in_region",
                "qizilbash_percentage",
                "rajput_percentage",
                "samurai_percentage",
                "statists_vs_monarchists",
                "streltys_percentage",
                "tercio_percentage",
                "uses_religious_schools",
                "voc_indiamen_percentage",
            ][..],
        ),
        (
            "effect",
            Shape::Block,
            &[
                "any_coalition_member",
                "direction_pointer",
                "every_neighbor_sea_zone",
                "every_owned_or_non_tributary_subject_province",
                "every_owned_or_subject_province",
                "every_target_province",
                "province_highlight",
                "random_in_area",
                "random_in_region",
                "random_owned_or_non_tributary_subject_province",
                "random_owned_or_subject_province",
                "random_target_province",
                "rival_countries",
                "set_hre_status",
            ][..],
        ),
        (
            "effect",
            Shape::Scalar,
            &[
                "add_revolt_risk",
                "change_consort_adm",
                "change_consort_dip",
                "change_consort_mil",
                "convert_female_heir_to_admiral",
                "convert_female_ruler_to_admiral",
                "convert_heir_to_admiral",
                "culture_group_union",
                "lock_curia",
                "release_all_cores",
                "set_center_of_trade_level",
                "set_random_development",
                "upgrade_great_project",
            ][..],
        ),
        (
            "modifier",
            Shape::Scalar,
            &["immortal", "reduced_native_attacks"][..],
        ),
    ] {
        for &name in names {
            exact(ir, schema(ir, context), name, shape);
            if context == "effect" {
                exact(ir, schema(ir, "country_history_body"), name, shape);
                exact(ir, schema(ir, "province_history_body"), name, shape);
            }
            if context == "modifier" {
                exact(ir, schema(ir, "event_modifier_body"), name, shape);
            }
        }
    }
}

#[test]
fn modifier_labels_follow_the_registered_keys_including_nonstandard_spellings() {
    let ir = ir();
    for schema_name in ["modifier", "event_modifier_body"] {
        let schema_id = schema(ir, schema_name);
        for (name, label) in [
            ("build_cost", "BUILD_COST"),
            ("province_trade_power_value", "PROVINCE_TRADE_VALUE"),
            ("capped_by_forcelimit", "MODIFIER_CAPED_BY_FORCELIMIT"),
            ("land_morale", "LAND_MORALE"),
            ("discipline", "MODIFIER_DISCIPLINE"),
        ] {
            let field = exact(ir, schema_id, name, Shape::Scalar);
            assert_eq!(
                ir.field_localisation_keys(field, true, name),
                [(None, label.to_owned())]
            );
        }
    }
}

#[test]
fn core_fields_share_their_mixin_origins_and_overload_order() {
    let ir = ir();
    for name in ["trigger", "effect", "modifier", "modifier_rule"] {
        let core = ir.schema(schema(ir, name));
        let prefix = format!("/mixins/keys__{name}/fields/");
        assert!(!core.exact.is_empty());
        for (key, fields) in &core.exact {
            for (index, &field) in fields.iter().enumerate() {
                let origin = ir.provenance_of(field).expect("core field origin");
                let pointer = ir.strings().resolve(origin.pointer);
                let path = pointer.strip_prefix(&prefix).unwrap_or_else(|| {
                    panic!("{name} field should come from its shared mixin: {pointer}")
                });
                let (spelling, overload) = path.split_once('/').unwrap_or((path, ""));
                let spelling = spelling.replace("~1", "/").replace("~0", "~");
                assert_eq!(ir.strings().lookup_folded(&spelling), Some(*key));
                if fields.len() == 1 {
                    assert_eq!(overload, "", "{pointer}");
                } else {
                    assert_eq!(overload, index.to_string(), "{pointer}");
                }
            }
        }
    }
}

#[test]
fn random_event_tables_keep_weights_scope_and_no_event_literal() {
    use rules::ir::{Matcher, RefTarget};
    let ir = ir();
    let mut scopes = Vec::new();
    for action in ir.schema_instances("on_action_body") {
        let scope = ir.schema(action).arguments[0];
        scopes.push(ir.strings().resolve(scope));
        let field = exact(ir, action, "random_events", Shape::Block);
        let table = ir.schema(ir.child(field, action).unwrap());
        assert_eq!(table.arguments.as_ref(), &[scope]);
        let [entry] = table.patterns.as_ref() else {
            panic!("expected one weight pattern")
        };
        for id in [field, *entry] {
            let card = ir.field(id).card;
            assert_eq!((card.min, card.max), (0, None));
        }
        let entry = ir.field(*entry);
        assert!(matches!(
            ir.matcher(entry.key),
            Matcher::Int {
                min: None,
                max: None
            }
        ));
        let FieldValue::Scalar(value) = entry.value else {
            panic!("expected event reference")
        };
        let Matcher::Union(parts) = ir.matcher(value) else {
            panic!("expected event or zero")
        };
        assert_eq!(parts.len(), 2);
        assert!(
            matches!(ir.matcher(parts[0]), Matcher::Ref(RefTarget::Type{type_id,subtype:Some(actual),strip_prefix:None})
            if Some(*type_id)==ir.type_by_name("event") && *actual==scope)
        );
        assert!(ir.scalar_matches(value, "0", &NoSymbolFacts));
    }
    scopes.sort_unstable();
    assert_eq!(scopes, ["country", "province", "unit"]);
}

#[test]
fn eu4_file_categories_replace_by_relative_path() {
    let ir = ir();
    assert!(!ir.files.is_empty());
    for file in &ir.files {
        assert_eq!(
            file.resolution,
            rules::ir::FileResolution::ReplaceByPath,
            "{}",
            ir.strings().resolve(file.name)
        );
    }
}
