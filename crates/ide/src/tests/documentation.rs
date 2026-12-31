//! End-to-end tests for authored notes in the bundled EU4 rules.

use super::support::*;
use crate::completion_resolve;

fn open(host: &mut AnalysisHost, path: &str, src: &str) -> DocumentId {
    let id = DocumentId::new(format!("file:///tmp/{path}"));
    host.open_document(id.clone(), 1, src.to_owned(), None)
        .unwrap();
    id
}

#[test]
fn rule_notes_follow_the_snapshot_on_hover_completion_resolve_and_search() {
    let src = "country_event = { id = 1 immediate = { add_prestige = 5 } }";
    let (mut host, id) = snapshot(src);
    let en = host.snapshot();
    host.set_ui_language(text::UiLanguage::Chinese);
    let zh = host.snapshot();
    assert_eq!(en.ir_fingerprint(), zh.ir_fingerprint());
    let at = src.find("add_prestige").unwrap() as u32 + 6;
    let item_for = |snap| {
        complete(snap, &id, at)
            .items
            .into_iter()
            .find(|item| item.label == "add_prestige")
            .unwrap()
    };
    let source = item_for(&en);
    let translated = item_for(&zh);
    let original = source.documentation.as_deref().unwrap();
    let chinese = translated.documentation.as_deref().unwrap();
    assert!(original.contains("Adds prestige"));
    assert!(chinese.contains("增加当前作用域的威望"));
    assert_eq!(source.insert_text, translated.insert_text);
    assert_eq!(source.resolve_data, translated.resolve_data);
    assert!(source.resolve_data.is_some());
    assert_eq!(
        completion_resolve(&zh, &source).documentation,
        translated.documentation
    );
    assert_eq!(
        completion_resolve(&en, &translated).documentation,
        source.documentation
    );
    for (snap, expected, absent) in [(&zh, chinese, original), (&en, original, chinese)] {
        let contents = hover(snap, &id, at).unwrap().contents;
        assert!(
            contents.contains(expected) && !contents.contains(absent),
            "{contents}"
        );
    }
    let find = |snap, query| {
        crate::search::editor_rule_search(
            snap,
            query,
            Some("effect"),
            None,
            &CancellationToken::new(),
        )
        .unwrap()
        .into_iter()
        .find(|rule| rule.name == "add_prestige")
        .unwrap()
    };
    let rule = find(&en, "adds prestige");
    for query in ["增加当前作用域的威望", "adds prestige", "add_prestige"] {
        let result = find(&zh, query);
        assert_eq!(result.id, rule.id);
        assert_eq!(result.documentation, chinese);
    }
}

fn assert_note(snap: &AnalysisSnapshot, id: &DocumentId, pos: u32, label: &str, text: &str) {
    let doc = hover(snap, id, pos).unwrap().contents;
    assert!(doc.contains(text), "{label}: {doc}");
    let title = snap.ui_language().pick("#### Documentation", "#### 说明");
    assert_eq!(doc.matches(title).count(), 1, "{doc}");
    let items = complete(snap, id, pos).items;
    let item = items
        .iter()
        .find(|it| it.label == label)
        .unwrap_or_else(|| panic!("missing completion {label}"));
    let resolved = completion_resolve(snap, item);
    assert!(
        resolved
            .documentation
            .as_deref()
            .is_some_and(|d| d.contains(text)),
        "{resolved:?}"
    );
}

#[test]
fn list_notes_apply_only_to_direct_items_and_keep_a_quoted_value_whole() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = r#"ex = { mechanics = {
        cardinals_spread_institution "crusades_after_age_limit"
        unknown = { cardinals_spread_institution }
        other = cardinals_spread_institution
        # cardinals_spread_institution
    } }"#;
    let id = open(&mut host, "common/golden_bulls/choices.txt", src);
    let snap = host.snapshot();
    let name = "cardinals_spread_institution";
    let mut positions = src.match_indices(name).map(|(i, _)| i as u32 + 4);
    assert_note(
        &snap,
        &id,
        positions.next().unwrap(),
        name,
        "spread through cardinals",
    );
    for pos in positions {
        assert!(
            hover(&snap, &id, pos)
                .is_none_or(|doc| !doc.contents.contains("spread through cardinals"))
        );
    }
    let name = "crusades_after_age_limit";
    let start = src.find(name).unwrap() as u32;
    let doc = hover(&snap, &id, start + 3).unwrap();
    assert!(doc.contents.contains("#### Documentation"), "{doc:?}");
    assert_eq!(
        doc.range,
        text::TextRange::new(start - 1, start + name.len() as u32 + 1)
    );
}

#[test]
fn builtins_show_pool_limits_without_claiming_an_active_country_or_a_definition() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = "country_event = { id = 123 trigger = { tag = F20 tag = T74 \
               has_global_flag = la_pleiade has_country_flag = missing_example } }";
    let id = open(&mut host, "events/builtins.txt", src);
    let snap = host.snapshot();
    for (name, expected) in [
        ("F20", "at least 21"),
        ("T74", "MAX_TRADING_CITIES = 75"),
        ("la_pleiade", "string_karadji_FR"),
    ] {
        let pos = src.find(name).unwrap() as u32 + 1;
        assert_note(&snap, &id, pos, name, expected);
        let doc = hover(&snap, &id, pos).unwrap().contents;
        assert!(doc.contains("Built-in name"), "{doc}");
        assert!(!doc.contains("unresolved"), "{doc}");
        assert!(!doc.contains("Defined in"), "{doc}");
    }
    let pos = src.find("missing_example").unwrap() as u32 + 1;
    let doc = hover(&snap, &id, pos).unwrap().contents;
    assert!(doc.contains("unresolved country_flag"), "{doc}");
}

#[test]
fn character_flag_docs_identify_the_actual_writer_and_the_later_reader() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = "country_event = { id = 124 trigger = { has_ruler_flag = divorce_25 \
               has_consort_flag = consort_has_affection_of_ruler has_heir_flag = suleiman_music } \
               immediate = { set_ruler_flag = divorce_25 set_heir_flag = suleiman_music } }";
    let id = open(&mut host, "events/characters.txt", src);
    let snap = host.snapshot();
    for (name, expected) in [
        ("divorce_25", "25 papal influence"),
        ("consort_has_affection_of_ruler", "on_queen_death"),
        ("suleiman_music", "has_ruler_flag"),
    ] {
        for (offset, _) in src.match_indices(name) {
            let doc = hover(&snap, &id, offset as u32 + 2).unwrap().contents;
            assert_eq!(doc.matches(expected).count(), 1, "{name}: {doc}");
        }
    }
}

#[test]
fn estate_regency_accepts_a_named_privilege_or_a_random_choice() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let decl = open(
        &mut host,
        "common/estate_privileges/regency.txt",
        "example_privilege = { }",
    );
    let src = "country_event = { id = 125 hidden = yes trigger = { \
        has_estate_led_regency = { estate = any duration = 2 } \
        estate_led_regency_influence = 70 } immediate = { \
        set_estate_led_regency_privilege = random \
        set_estate_led_regency_privilege = example_privilege } }";
    let id = open(&mut host, "events/regency.txt", src);
    let snap = host.snapshot();
    let offset = |s: &str| src.find(s).unwrap() as u32 + 2;
    let key = "set_estate_led_regency_privilege";
    assert_note(
        &snap,
        &id,
        offset(key),
        key,
        "must belong to the leading estate",
    );
    assert_note(&snap, &id, offset("duration"), "duration", "inauguration");
    assert_eq!(
        definition(&snap, &id, offset("example_privilege"))[0]
            .document
            .as_ref(),
        Some(&decl)
    );
    assert!(definition(&snap, &id, offset("random")).is_empty());
    let ds = diagnostics(&snap, &id);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn define_notes_distinguish_same_leaf_names_and_unregistered_vanilla_settings() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = "NDefines.NGame.MAX_CLIENT_STATES = 100\n\
               NDefines.NDiplomacy.MAX_CLIENT_STATES = 10\n\
               NDefines.NDiplomacy.PO_ANNEX_PRESTIGE = 1";
    let id = open(&mut host, "common/defines/caps.lua", src);
    let snap = host.snapshot();
    let key = "MAX_CLIENT_STATES";
    assert_note(
        &snap,
        &id,
        src.find(key).unwrap() as u32 + 2,
        key,
        "Global pool of client state tags",
    );
    assert_note(
        &snap,
        &id,
        src.rfind(key).unwrap() as u32 + 2,
        key,
        "Maximum client states for a single country",
    );

    let legacy = "PO_ANNEX_PRESTIGE";
    let pos = src.find(legacy).unwrap() as u32 + 3;
    host.set_ui_language(text::UiLanguage::Chinese);
    let zh = host.snapshot();
    assert_note(
        &zh,
        &id,
        src.find(key).unwrap() as u32 + 2,
        key,
        "默认槽位从 `K00` 到 `K99`",
    );
    assert_note(
        &zh,
        &id,
        src.rfind(key).unwrap() as u32 + 2,
        key,
        "单个国家的仆从国数量上限。`NGame.MAX_CLIENT_STATES`",
    );
    let note = hover(&zh, &id, pos).unwrap().contents;
    assert!(
        note.contains("未经验证的键") && note.contains("`0.25`"),
        "{note}"
    );
    assert!(
        hover(&snap, &id, pos)
            .unwrap()
            .contents
            .contains("no matching registered reader")
    );
    assert!(
        complete(&snap, &id, pos)
            .items
            .iter()
            .all(|it| it.label != legacy)
    );
    assert!(
        diagnostics(&snap, &id)
            .iter()
            .any(|d| d.code == DiagnosticCode::UnknownKey)
    );
}

#[test]
fn random_world_uses_the_other_lua_catalogue() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = "RandomWorld = { options = { seed = 3 } }";
    let id = open(&mut host, "map/random/tweaks.lua", src);
    assert_note(
        &host.snapshot(),
        &id,
        src.find("seed").unwrap() as u32 + 1,
        "seed",
        "positive number forces a fixed seed",
    );
}

#[test]
fn on_action_notes_resolve_per_member() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = "on_cawa_raised = {}\non_federation_leader_change = {}";
    let id = open(&mut host, "common/on_actions/notes.txt", src);
    let snap = host.snapshot();
    for (key, note) in [
        ("on_cawa_raised", "recruitment province"),
        ("on_federation_leader_change", "leadership candidate"),
    ] {
        assert_note(&snap, &id, src.find(key).unwrap() as u32 + 3, key, note);
    }
}

#[test]
fn empty_definition_files_offer_documented_engine_names_once() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (kind, expected) in [("scripted_function", 43), ("static_modifier", 375)] {
        let id = open(&mut host, &format!("common/{kind}s/notes.txt"), "\n");
        let snap = host.snapshot();
        let ir = snap.ir();
        let info = ir.type_info(ir.type_by_name(kind).unwrap());
        assert_eq!(info.definition_suggestions.len(), expected, "{kind}");
        assert!(info.builtin.is_empty(), "{kind}");
        let items = complete(&snap, &id, 0).items;
        for &name in &info.definition_suggestions {
            let name = ir.strings().resolve(name);
            let mut matches = items.iter().filter(|it| it.label == name);
            let item = matches
                .next()
                .unwrap_or_else(|| panic!("missing {kind} {name}"));
            assert!(
                matches.next().is_none(),
                "duplicate suggestion for {kind} {name}"
            );
            let resolved = completion_resolve(&snap, item);
            assert_eq!(
                resolved.documentation.as_deref(),
                ir.symbol_doc(kind, name),
                "{name}"
            );
        }
    }
    // A user library is callable only when it is actually loaded.
    let src = "country_event = { immediate = { on_change_";
    let id = open(&mut host, "events/no_library.txt", src);
    let items = complete(&host.snapshot(), &id, src.len() as u32).items;
    assert!(items.iter().all(|it| it.label != "on_change_tag_effect"));
}

#[test]
fn scripted_definitions_and_calls_use_the_same_note_and_real_definition() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (kind, block, key, note) in [
        (
            "effect",
            "immediate",
            "on_change_tag_effect",
            "swap_non_generic_missions",
        ),
        (
            "trigger",
            "trigger",
            "frloc_areas_art_pl_fem_des_des_aux_22",
            "French localisation selector",
        ),
    ] {
        let decl = open(
            &mut host,
            &format!("common/scripted_{kind}s/notes.txt"),
            &format!("{key} = {{}}"),
        );
        let src = format!("country_event = {{ id = 1 {block} = {{ {key} = yes }} }}");
        let id = open(&mut host, &format!("events/test_{kind}.txt"), &src);
        let snap = host.snapshot();
        let pos = src.find(key).unwrap() as u32 + 3;
        assert!(hover(&snap, &decl, 1).unwrap().contents.contains(note));
        assert_note(&snap, &id, pos, key, note);
        assert_eq!(
            definition(&snap, &id, pos)[0].document.as_ref(),
            Some(&decl)
        );
    }
}

#[test]
fn template_arguments_show_schema_notes_and_more_specific_value_docs() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = "add_development_from_building = { add_base_$type$ = $value$ }";
    let decl = open(&mut host, "common/scripted_effects/building.txt", src);
    let call = "province_event = { id = 3 immediate = { add_development_from_building = { type = production value = 1 } } }";
    let id = open(&mut host, "events/building.txt", call);
    let snap = host.snapshot();
    let note = "Select the base development statistic";
    assert_note(
        &snap,
        &decl,
        src.find("$type$").unwrap() as u32 + 2,
        "$type$",
        note,
    );
    assert_note(
        &snap,
        &id,
        call.find("type").unwrap() as u32 + 2,
        "type",
        note,
    );
    assert_note(
        &snap,
        &id,
        call.find("production").unwrap() as u32 + 2,
        "production",
        "Use base production",
    );
    host.set_ui_language(text::UiLanguage::Chinese);
    let zh = host.snapshot();
    assert_note(
        &zh,
        &decl,
        src.find("$type$").unwrap() as u32 + 2,
        "$type$",
        "选择要提高的基础发展度类别",
    );
    assert_note(
        &zh,
        &id,
        call.find("production").unwrap() as u32 + 2,
        "production",
        "使用基础生产作为发展度分项",
    );
}

#[test]
fn inline_parameter_notes_track_exact_names_in_the_live_definition() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = "add_or_extend_province_modifier_effect = { add_province_modifier = { name = $MODIFIER$ duration = $DURATION$ } }";
    let decl = open(&mut host, "common/scripted_effects/extension.txt", src);
    let call = "province_event = { id = 3 immediate = { add_or_extend_province_modifier_effect = { MODIFIER = local_bonus DURATION = 20 } } }";
    let id = open(&mut host, "events/extension.txt", call);
    let before = host.snapshot();
    let pos = call.find("DURATION").unwrap() as u32 + 2;
    let val = call.find("20").unwrap() as u32 + 1;
    let note = "days to add to the remaining duration";
    assert_note(&before, &id, pos, "DURATION", note);
    host.set_ui_language(text::UiLanguage::Chinese);
    assert_note(
        &host.snapshot(),
        &id,
        pos,
        "DURATION",
        "在剩余持续时间上增加的天数",
    );
    host.set_ui_language(text::UiLanguage::English);
    assert!(hover(&before, &id, val).unwrap().contents.contains(note));
    assert_note(
        &before,
        &decl,
        src.find("$DURATION$").unwrap() as u32 + 2,
        "$DURATION$",
        note,
    );
    // A mod can replace a script while an old call is still open.
    host.apply_document_changes(
        &decl,
        2,
        &[engine::TextChange::full(
            src.replace("DURATION", "duration"),
        )],
    )
    .unwrap();
    for offset in [pos, val] {
        assert!(!hover(&host.snapshot(), &id, offset).is_some_and(|h| h.contents.contains(note)));
    }
    host.apply_document_changes(
        &id,
        2,
        &[engine::TextChange::full(
            call.replace("DURATION", "duration"),
        )],
    )
    .unwrap();
    let after = host.snapshot();
    let current = hover(&after, &id, pos).unwrap().contents;
    assert!(
        current.contains("`duration`") && !current.contains(note),
        "{current}"
    );
    let item = complete(&after, &id, pos)
        .items
        .into_iter()
        .find(|item| item.label == "duration")
        .unwrap();
    assert!(
        !completion_resolve(&after, &item)
            .documentation
            .is_some_and(|s| s.contains(note))
    );
    assert!(hover(&before, &id, pos).unwrap().contents.contains(note));
}

#[test]
fn template_comments_follow_the_live_definition_and_do_not_bleed_between_blocks() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (kind, block, body) in [
        ("effect", "immediate", "add_prestige = $amount$"),
        ("trigger", "trigger", "prestige = $amount$"),
    ] {
        let name = format!("example_{kind}");
        let src = format!(
            "# Older file header\r\n\r\n  # 需要国家作用域\r\n  # [example](command:unused)\r\n  \
             {name} = {{ {body} }} # Inline text\r\nother_{kind} = {{}}"
        );
        let decl = open(
            &mut host,
            &format!("common/scripted_{kind}s/comments.txt"),
            &src,
        );
        let call =
            format!("country_event = {{ id = 1 {block} = {{ {name} = {{ amount = 2 }} }} }}");
        let id = open(&mut host, &format!("events/{kind}.txt"), &call);
        let snap = host.snapshot();
        let pos = call.find(&name).unwrap() as u32 + 1;
        for (doc, offset) in [(&decl, src.find(&name).unwrap() as u32 + 1), (&id, pos)] {
            let contents = hover(&snap, doc, offset).unwrap().contents;
            assert!(contents.contains("#### Template signature"), "{contents}");
            assert!(
                contents.contains(
                    "#### Definition comments\n\n    需要国家作用域\n    [example](command:unused)"
                ),
                "{contents}"
            );
            assert!(!contents.contains("Older file header"), "{contents}");
        }
        let other = src.find("other_").unwrap() as u32 + 2;
        assert!(
            !hover(&snap, &decl, other)
                .unwrap()
                .contents
                .contains("#### Definition comments")
        );
        let changed = src.replace("需要国家作用域", "Updated scope guidance");
        host.apply_document_changes(&decl, 2, &[engine::TextChange::full(changed)])
            .unwrap();
        let latest = hover(&host.snapshot(), &id, pos).unwrap().contents;
        assert!(
            latest.contains("Updated scope guidance") && !latest.contains("需要国家作用域"),
            "{latest}"
        );
        assert!(
            hover(&snap, &id, pos)
                .unwrap()
                .contents
                .contains("需要国家作用域")
        );
    }
}

#[test]
fn child_widget_notes_do_not_create_a_reference() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = r#"guiTypes = { windowType = { name = sample
        windowType = { name = "government_interaction_button" } } }"#;
    let id = open(&mut host, "interface/nested.gui", src);
    let snap = host.snapshot();
    let pos = src.find("government_interaction_button").unwrap() as u32 + 1;
    let doc = hover(&snap, &id, pos).unwrap().contents;
    assert!(
        doc.contains("quadTextureSprite") && doc.contains("empty string"),
        "{doc}"
    );
    assert!(definition(&snap, &id, pos).is_empty());
    assert!(diagnostics(&snap, &id).is_empty());
}

#[test]
fn template_body_notes_stop_before_implementation_or_disabled_blocks() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = concat!(
        "example_trigger = { # Province scope.\r\n",
        "    # FAITH = religion to compare\r\n",
        "    religion = $FAITH$\r\n    # Intervening reasoning\r\n}\r\n",
        "example_insider = {\n  # Country scope\n  always = yes\n}\n",
        "old_body = {\n # if = {\n #    limit = { }\n # }\n always = yes\n}\n",
        "blank_line = {\n\n  # Too far\n  always = yes\n}\n",
        "# Public header\npreferred = { # Developer details\n  always = yes\n}\n",
    );
    let decl = open(&mut host, "common/scripted_triggers/body.txt", src);
    let call = "province_event = { trigger = { example_trigger = { FAITH = catholic } } }";
    let id = open(&mut host, "events/body.txt", call);
    let snap = host.snapshot();
    let at = |name: &str| {
        hover(&snap, &decl, src.find(name).unwrap() as u32 + 1)
            .unwrap()
            .contents
    };
    for doc in [
        at("example_trigger"),
        hover(&snap, &id, call.find("example_trigger").unwrap() as u32 + 1)
            .unwrap()
            .contents,
    ] {
        assert!(
            doc.contains("Province scope.\n    FAITH = religion to compare"),
            "{doc}"
        );
        assert!(!doc.contains("Intervening reasoning"));
    }
    assert!(at("example_insider").contains("Country scope"));
    for name in ["old_body", "blank_line"] {
        assert!(!at(name).contains("Definition comments"));
    }
    let doc = at("preferred");
    assert!(doc.contains("Public header") && !doc.contains("Developer details"));
}

#[test]
fn documented_values_use_whole_spelling_for_notes_and_edits() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = r#"country_event = {
        picture = muslim_CITY_VIEW_eventPicture
        trigger = {
            has_dlc = "Art of War"
            primary_culture = new_variable:From:heir_culture
            has_country_flag = sample@PREV_PREV
        }
        immediate = {
            set_country_flag = mark@random
            export_to_variable = { which = ability value = ADM }
        }
    }"#;
    let id = open(&mut host, "events/values.txt", src);
    let snap = host.snapshot();
    for (needle, label, note) in [
        (
            "CITY_VIEW",
            "muslim_CITY_VIEW_eventPicture",
            "muslimgfx_CITY_VIEW_eventPicture",
        ),
        ("War", "Art of War", "dlc027.dlc"),
        (
            "heir_culture",
            "new_variable:From:heir_culture",
            "country supplied in `FROM`",
        ),
        ("PREV_PREV", "sample@PREV_PREV", "Flag trigger suffix"),
        ("random", "mark@random", "Flag effect suffix"),
        ("ADM", "ADM", "ruler’s administrative skill"),
    ] {
        let pos = src.find(needle).unwrap() as u32 + 1;
        assert_note(&snap, &id, pos, label, note);
        let item = complete(&snap, &id, pos)
            .items
            .into_iter()
            .find(|item| item.label == label)
            .unwrap();
        let edit = item.replacement_range;
        assert_eq!(&src[edit.start() as usize..edit.end() as usize], label);
        assert_eq!(item.insert_text, label);
        assert!(hover(&snap, &id, pos).unwrap().contents.len() < 2000);
    }
}

#[test]
fn flag_suffix_completion_keeps_the_base_and_respects_the_reader() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (field, block, offered, rejected) in [
        ("has_country_flag", "trigger", "PREV_PREV", "random"),
        ("set_country_flag", "immediate", "random", "PREV_PREV"),
    ] {
        let src = format!("country_event = {{ {block} = {{ {field} = sample@");
        let id = open(&mut host, &format!("events/{block}_flag.txt"), &src);
        let items = complete(&host.snapshot(), &id, src.len() as u32).items;
        assert!(
            items
                .iter()
                .any(|it| it.insert_text == format!("sample@{offered}"))
        );
        assert!(
            items
                .iter()
                .all(|it| it.insert_text != format!("sample@{rejected}"))
        );
    }
}

#[test]
fn a_defined_text_can_have_an_intentionally_empty_fallback() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let src = r#"defined_text = {
        name = ExampleWarLabel
        random = no
        text = { trigger = { is_at_war = yes } localisation_key = example_war_label }
        text = { localisation_key = "" }
    }"#;
    open(
        &mut host,
        "localisation/example_l_english.yml",
        "l_english:\n example_war_label:0 \"At war\"\n",
    );
    let id = open(&mut host, "customizable_localization/example.txt", src);
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert!(ds.is_empty(), "{ds:?}");
    let pos = src.rfind("localisation_key").unwrap() as u32 + 1;
    let doc = hover(&snap, &id, pos).unwrap().contents;
    assert!(doc.contains("deliberately emit nothing"), "{doc}");
    let branches = snap.document(&id).unwrap().hir().unwrap().references();
    let keys = branches
        .iter()
        .filter(|r| r.kind.as_ref() == "localisation")
        .map(|r| r.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(keys, ["example_war_label"]);
    let pos = src.find("example_war_label").unwrap() as u32 + 1;
    assert_eq!(definition(&snap, &id, pos).len(), 1);
}

#[test]
fn localisation_has_notes_for_the_header_colours_selectors_and_substitutions() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "customizable_localization/demo.txt",
        "defined_text = { name = GetReligionNoun }",
    );
    let src = "l_english:\n sample:0 \"\u{a7}G[Root.GetReligionNoun]\u{a7}! $EU3_DATE_STRING$\"\n EU3_DATE_STRING:0 \"date\"\n";
    let id = open(&mut host, "localisation/demo_l_english.yml", src);
    let snap = host.snapshot();
    assert!(hover(&snap, &id, 1).unwrap().contents.contains("EF BB BF"));
    for (key, text) in [
        ("G", "Green for beneficial effects"),
        ("GetReligionNoun", "Enumerates 26 faiths"),
        ("EU3_DATE_STRING", "Short date template"),
    ] {
        assert_note(&snap, &id, src.find(key).unwrap() as u32, key, text);
    }
}
