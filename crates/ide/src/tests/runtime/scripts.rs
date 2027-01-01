use super::*;

#[test]
fn scripted_arguments_are_exact_first_bound_and_selected_before_expansion() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let defs = DocumentId::new("file:///tmp/common/scripted_effects/arguments.txt");
    host.open_document(
        defs.clone(),
        1,
        concat!(
            "gain = { add_prestige = $AMT$ }\n",
            "also = { gain = { AMT = $AMT$ AMT = nope } }\n",
            "partial = { set_country_flag = pre_$NAME$_post }\n",
            "choose = { [[X] add_prestige = $AMT$ ] [[!X] add_prestige = 1 ] }\n",
            "quoted = { log = \"[[X]active]\" add_prestige = $AMT$ }\n",
            "bad_nested = { [[A] [[B] add_prestige = 1 ] ] }\n",
        )
        .to_owned(),
        None,
    )
    .unwrap();
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_triggers/arguments.txt"),
        1,
        "check_amount = { prestige = $AMT$ }\n".to_owned(),
        None,
    )
    .unwrap();
    let malformed = diagnostics(&host.snapshot(), &defs);
    assert!(
        malformed.iter().any(|d| d.message.contains("cannot nest")),
        "{malformed:?}"
    );
    for (n, (side, call, unknown, repeated, invalid, missing)) in [
        ("immediate", "gain = { amt = 1 }", 1, 0, 0, 0),
        ("immediate", "gain = { AMT = wrong EXTRA = 2 }", 1, 0, 0, 0),
        ("immediate", "gain = { AMT = 1 AMT = nope }", 0, 1, 0, 0),
        ("immediate", "gain = { AMT = nope AMT = 1 }", 0, 1, 1, 0),
        ("immediate", "gain = { }", 0, 0, 0, 1),
        ("immediate", "also = { AMT = 1 }", 0, 0, 0, 0),
        ("immediate", "partial = { }", 0, 0, 0, 0),
        ("immediate", "choose = { X = no }", 0, 0, 0, 1),
        ("immediate", "choose = { }", 0, 0, 0, 0),
        ("immediate", "quoted = { X = no AMT = 2 }", 0, 0, 0, 0),
        ("trigger", "check_amount = { amt = 1 }", 1, 0, 0, 0),
        (
            "trigger",
            "check_amount = { AMT = 1 AMT = bad }",
            0,
            1,
            0,
            0,
        ),
        (
            "trigger",
            "check_amount = { AMT = bad AMT = 1 }",
            0,
            1,
            1,
            0,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let id = DocumentId::new(format!("file:///tmp/events/args{n}.txt"));
        let script = format!(
            "country_event = {{ id = args.{n} hidden = yes is_triggered_only = yes {side} = {{ {call} }} }}"
        );
        host.open_document(id.clone(), 1, script, None).unwrap();
        let ds = diagnostics(&host.snapshot(), &id);
        let duplicate_count = ds
            .iter()
            .filter(|d| d.message.contains("provided more than once"))
            .count();
        assert_eq!(
            count(&ds, DiagnosticCode::UnknownArgument),
            unknown,
            "{call}: {ds:?}"
        );
        assert_eq!(duplicate_count, repeated, "{call}: {ds:?}");
        assert_eq!(
            count(&ds, DiagnosticCode::InvalidArgument),
            invalid,
            "{call}: {ds:?}"
        );
        assert_eq!(
            count(&ds, DiagnosticCode::MissingArgument)
                + count(&ds, DiagnosticCode::DuplicateArgument),
            repeated + missing,
            "{call}: {ds:?}"
        );
        assert_eq!(
            ds.len(),
            unknown + repeated + invalid + missing,
            "{call}: {ds:?}"
        );
    }
}

#[test]
fn lua_defines_check_literal_tables_and_overrides_without_evaluating_code() {
    let source = r#"
        NDefines = {
            NGame = {
                START_DATE = "1444.nov.11",
                END_DATE = '1821.1.2',
                MAX_RANDOM_NEW_WORLD = '1',
                MAX_COLONIAL_NATIONS = -1e2,
                GREAT_POWER_FRENZY_WARMUP_MONTHS = 3.125,
            },
            NAI = { COMBAT_PIP_IMPORTANCE = 0.125 },
            NFrontend = { CAMERA_END_X = -0.4 },
            NGovernment = { LEGACY_NATIVES_REFORM_MONARCHY_SPONSOR = "monarchy" },
        }
        NDefines.NGame.AGE_USHER_IN_TIME = math.floor(42.125)
        NDefines["NGame"].MAX_CUSTOM_COUNTRIES = 1.5 * 2
        NDefines[some_var].NOT_STATIC = nil
        Other.NDefines.NGame.NOT_A_KEY = "no"
        --[[ NDefines.NGame.BAD = 5 ]]
        --[=[ NDefines.NCountry.X = 'x' ]=]
        local msg = 'NDefines.NGame.MY_KEY = 2'
    "#;
    for path in ["common/defines.lua", "common/defines/override.lua"] {
        let ds = check(path, source);
        assert!(ds.is_empty(), "{path} {ds:#?}");
        let ds = check(
            path,
            r#"NDefines.NGame = {
            AGE_USHER_IN_TIME = 2.5,
            ["START_DATE"] = 1444,
            END_DATE = "1444.FOO.12",
            MAX_COLONIAL_NATIONS = "4",
            MAX_CLIENT_STATES = 2147483648,
            GREAT_POWER_FRENZY_WARMUP_MONTHS = 0.0001,
            age_usher_in_time = 12,
        }
        NDefines.BadTable = { A=1, B=2 }
        NDefines.NAI.COMBAT_PIP_IMPORTANCE = false
        NDefines.NFrontend.CAMERA_END_X = 1e45
        NDefines.NGovernment.LEGACY_NATIVES_REFORM_MONARCHY_SPONSOR = 3
        "#,
        );
        assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 2, "{ds:#?}");
        assert_eq!(
            ds.iter().filter(|d| d.code.matches("value.*")).count(),
            9,
            "{ds:#?}"
        );
        assert_eq!(
            ds.iter()
                .filter(|d| d.severity == crate::Severity::Warning)
                .count(),
            4
        );
        assert!(ds.iter().any(|d| d.message.contains("case-sensitive")));
    }
}

#[test]
fn lua_documentation_uses_the_exact_static_key_and_replaces_only_the_leaf() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (n, source) in [
        "NDefines.NGame.START_DATE = '1444.11.11'",
        "NDefines = { NGame = { START_DATE = '1444.11.11' } }",
        "NDefines['NGame'][\"START_DATE\"] = '1444.11.11'",
    ]
    .iter()
    .enumerate()
    {
        let id = open(&mut host, &format!("common/defines/test{n}.lua"), source);
        let snapshot = host.snapshot();
        let pos = source.find("START_DATE").unwrap() as u32;
        let doc = hover(&snapshot, &id, pos + 1).unwrap();
        assert!(
            doc.contents.contains("NDefines.NGame.START_DATE"),
            "{doc:?}"
        );
        assert!(doc.contents.contains("Date string"), "{doc:?}");
        assert!(hover(&snapshot, &id, source.find("1444").unwrap() as u32).is_none());
        let items = complete(&snapshot, &id, pos + 2).items;
        let item = items.iter().find(|it| it.label == "START_DATE").unwrap();
        assert_eq!(item.insert_text, "START_DATE");
        assert_eq!(
            item.replacement_range,
            TextRange::new(pos, pos + 10).unwrap()
        );
        assert!(item.documentation.as_ref().unwrap().contains("Date string"));
    }
    for (n, source) in [
        "-- NDefines.NGame.START_DATE = 1",
        "NDefines[dynamic].START_DATE = 1",
        "NDefines['NGame.START_DATE'] = 1",
        "NDefines.ngame.START_DATE = 1",
        "local msg = 'NDefines.NGame.START_DATE = 1'",
    ]
    .iter()
    .enumerate()
    {
        let id = open(&mut host, &format!("common/defines/skip{n}.lua"), source);
        let snapshot = host.snapshot();
        let pos = source.find("START_DATE").unwrap() as u32 + 2;
        assert!(hover(&snapshot, &id, pos).is_none(), "{source}");
        assert!(complete(&snapshot, &id, pos).items.is_empty(), "{source}");
    }
    let source = "NDefines.NGame.";
    let id = open(&mut host, "common/defines/new.lua", source);
    let items = complete(&host.snapshot(), &id, source.len() as u32).items;
    assert!(items.iter().any(|it| it.label == "START_DATE"));
    assert!(
        items
            .iter()
            .all(|it| it.detail.starts_with("NDefines.NGame."))
    );
}

#[test]
fn lua_defines_coverage_matches_the_six_native_readers_and_paths() {
    let ir = game::eu4::first_party_ir().unwrap();
    let mut names = std::collections::BTreeSet::new();
    for (kind, n) in [
        ("integer", 779),
        ("float", 239),
        ("fixed", 1380),
        ("wide_fixed", 8),
        ("date", 4),
        ("string", 4),
    ] {
        let enum_id = ir.enum_by_name(&format!("lua_define_{kind}")).unwrap();
        let info = ir.enum_info(enum_id);
        assert_eq!(info.rows.len(), n);
        for row in &info.rows {
            let key = ir.strings().resolve(row.spelling);
            assert!(names.insert(key));
            let doc = ir
                .enum_doc(enum_id, key)
                .unwrap_or_else(|| panic!("No note for {key}"));
            assert!(!doc.trim().is_empty(), "{key}");
        }
    }
    assert_eq!(names.len(), 2414);
    let profile = &ir.game.profile;
    for path in [
        "common/defines.lua",
        "common/defines/mod.lua",
        "interface/mod.gui",
        "interface/other/nested.gui",
        "interface/other/sprites.gfx",
        "events/other/nested.txt",
        "map/default.map",
        "map/random/tweaks.lua",
    ] {
        assert!(profile.allows_scan_file(path), "{path}");
    }
    for path in [
        "common/unknown.lua",
        "common/defines/sub/hidden.lua",
        "events/mod.lua",
        "map/not_default.map",
        "map/random/other.lua",
        "map/random/sub/tweaks.lua",
        "common/tradenodes/other/hidden.txt",
    ] {
        assert!(!profile.allows_scan_file(path), "{path}");
    }
}

#[test]
fn ordinary_localisation_orders_full_values_past_the_preview_limit() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let prefix = "s".repeat(1000);
    let first = DocumentId::new("file:///tmp/localisation/a_l_english.yml");
    let last = DocumentId::new("file:///tmp/localisation/z_l_english.yml");
    for (id, tail) in [(&first, "aaa"), (&last, "zzz")] {
        host.open_document(
            id.clone(),
            1,
            format!("l_english:\n same:0 \"{prefix}{tail}\"\n"),
            None,
        )
        .unwrap();
    }
    let snap = host.snapshot();
    let get = |snap: &AnalysisSnapshot| {
        let candidates = crate::resolution::symbol_candidates_for_hover(
            snap,
            "localisation",
            "same",
            &CancellationToken::new(),
        )
        .unwrap();
        crate::resolution::effective_localisation_candidate(&candidates)
            .unwrap()
            .location
            .document
            .clone()
    };
    assert_eq!(get(&snap), Some(first.clone()));
    host.apply_document_changes(
        &first,
        2,
        &[engine::TextChange::full(format!(
            "l_english:\n same:0 \"{prefix}zzzz\"\n"
        ))],
    )
    .unwrap();
    assert_eq!(get(&host.snapshot()), Some(last));
    assert_eq!(get(&snap), Some(first));
}

#[test]
fn localisation_headers_select_per_entry_before_replace_and_filename() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let ordinary = DocumentId::new("file:///tmp/localisation/a_l_german.yml");
    let replacement = DocumentId::new("file:///tmp/localisation/replace/a_l_english.yml");
    let text = "l_french:\n shared:0 \"AAA\"\nl_english:\n shared:0 \"English\"\n";
    host.open_document(ordinary.clone(), 1, text.to_owned(), None)
        .unwrap();
    host.open_document(
        replacement.clone(),
        1,
        "l_french:\n shared:0 \"Replaced\"\n".to_owned(),
        None,
    )
    .unwrap();
    let winner = |snap: &AnalysisSnapshot| {
        let candidates = crate::resolution::symbol_candidates_for_hover(
            snap,
            "localisation",
            "shared",
            &CancellationToken::new(),
        )
        .unwrap();
        let candidate = crate::resolution::effective_localisation_candidate(&candidates).unwrap();
        let (_, value) = crate::localisation::localisation_preview(snap, candidate).unwrap();
        (candidate.location.document.clone(), value)
    };
    let english = host.snapshot();
    assert_eq!(
        winner(&english),
        (Some(ordinary.clone()), "English".to_owned())
    );
    host.set_preferred_localisation_languages(vec!["french".to_owned()]);
    assert_eq!(
        winner(&host.snapshot()),
        (Some(replacement.clone()), "Replaced".to_owned())
    );
    host.apply_document_changes(
        &replacement,
        2,
        &[engine::TextChange::full("l_german:\n shared:0 \"Gone\"\n")],
    )
    .unwrap();
    assert_eq!(winner(&host.snapshot()), (Some(ordinary), "AAA".to_owned()));
    assert_eq!(winner(&english).1, "English");
}

#[test]
fn scripted_reference_warnings_belong_to_the_call_that_supplies_the_value() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let triggers = DocumentId::new("file:///tmp/common/scripted_triggers/attributes.txt");
    let definitions = r#"
        literal_attr = { OR = { has_government_attribute = missing_fixed prestige = 1 } }
        check_attr = { has_government_attribute = missing_$estate$ }
        fixed_attr = { literal_attr = yes check_attr = { estate = constant } }
        pass_attr = { check_attr = { estate = $estate$ } }
        pair_attr = { has_government_attribute = missing_$estate$ prestige = $score$ }
        mixed_attr = { pair_attr = { estate = mixed score = $n$ } }
    "#;
    host.open_document(triggers.clone(), 1, definitions.into(), None)
        .unwrap();
    let id = DocumentId::new("file:///tmp/events/attributes.txt");
    let event = r#"
        country_event = { id = 735 hidden = yes is_triggered_only = yes trigger = {
            literal_attr = yes
            fixed_attr = yes
            pass_attr = { estate = caller }
            mixed_attr = { n = 1 }
        } }
    "#;
    host.open_document(id.clone(), 1, event.into(), None)
        .unwrap();
    let snapshot = host.snapshot();
    for (file, text, expected) in [
        (&triggers, definitions, &["missing_fixed", "constant"][..]),
        // The mixed call in the definition still has an unresolved argument.
        // Its expansion is the first place the constant can be checked.
        (&id, event, &["caller", "mixed_attr"][..]),
    ] {
        let ds = diagnostics(&snapshot, file);
        let values = ds
            .iter()
            .filter(|d| {
                matches!(
                    d.code,
                    DiagnosticCode::InvalidValue
                        | DiagnosticCode::UnresolvedReference
                        | DiagnosticCode::InvalidArgument
                )
            })
            .map(|d| {
                assert_eq!(d.severity, crate::Severity::Warning, "{ds:?}");
                &text[d.range.start() as usize..d.range.end() as usize]
            })
            .collect::<Vec<_>>();
        assert_eq!(values, expected, "{ds:?}");
    }
    host.open_document(
        DocumentId::new("file:///tmp/common/government_reforms/attributes.txt"),
        1,
        "reform = { custom_attributes = {
            missing_fixed = yes missing_constant = yes missing_caller = yes missing_mixed = yes
        } }"
        .into(),
        None,
    )
    .unwrap();
    for file in [&triggers, &id] {
        let ds = diagnostics(&host.snapshot(), file);
        assert!(!ds.iter().any(|d| d.code.is_value_issue()), "{ds:?}");
    }
}

#[test]
fn scripted_arguments_preserve_the_consuming_fields_severity() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.open_document(DocumentId::new("file:///tmp/common/scripted_triggers/attributes.txt"), 1,
        "optional_attr = { has_government_attribute = missing_$estate$ }\nstrict_attr = { has_government_attribute = missing_$estate$ prestige = $estate$ }".into(), None).unwrap();
    let id = DocumentId::new("file:///tmp/events/attributes.txt");
    host.open_document(id.clone(), 1,
        "country_event = { id = 735 hidden = yes is_triggered_only = yes trigger = { optional_attr = { estate = all } strict_attr = { estate = all } } }".into(), None).unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    for (name, code, expected) in [
        (
            "optional_attr",
            DiagnosticCode::UnresolvedReference,
            crate::Severity::Warning,
        ),
        (
            "strict_attr",
            DiagnosticCode::UnresolvedReference,
            crate::Severity::Warning,
        ),
        (
            "strict_attr",
            DiagnosticCode::InvalidArgument,
            crate::Severity::Error,
        ),
    ] {
        let d = ds
            .iter()
            .find(|d| d.code == code && d.message.contains(name))
            .unwrap_or_else(|| panic!("{ds:?}"));
        assert_eq!(d.severity, expected, "{ds:?}");
    }
}
