use super::*;

#[test]
fn localisation_hover_shows_the_resolved_short_text() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/localisation/test.yml");
    let text = "l_english:\nfoo_name:0 \"Foo\"\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open localisation");
    let position =
        u32::try_from(text.find("foo_name").expect("localisation key") + 2).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("localisation hover");
    assert!(
        hover
            .contents
            .contains("#### Localisation\n\n| Field | Text |")
    );
    assert_eq!(hover.links[0].label, "Localisation");
    assert!(hover.contents.contains("| Foo |"));
}

#[test]
fn hover_prefers_nonempty_localisation_preview_over_empty_sibling() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&std::path::PathBuf::from("/tmp")),
    )]));
    let localisation = DocumentId::new("file:///tmp/localisation/test.yml");
    host.open_document(
        localisation.clone(),
        1,
        "l_english:\nmission_one_title:0 \"Mission One Title\"\nmission_one_desc:0 \"\"\nmission_reward_tip:0 \"Mission Reward Tooltip\"\n"
            .to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/test.yml",
        ))),
    )
    .expect("open localisation");
    let mission = DocumentId::new("file:///tmp/missions/test.txt");
    let source = "series = { mission_one = { trigger = { always = yes } effect = { custom_tooltip = mission_reward_tip } } }\n";
    host.open_document(
        mission.clone(),
        1,
        source.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/missions/test.txt",
        ))),
    )
    .expect("open mission");

    let position =
        u32::try_from(source.find("mission_one").expect("mission name") + 4).expect("position");
    let hover = hover(&host.snapshot(), &mission, position).expect("mission hover");
    assert!(
        hover.contents.contains("| Mission One Title |"),
        "hover should prefer the non-empty title preview: {}",
        hover.contents
    );
    assert!(!hover.contents.contains("mission_one_desc"));
    assert!(!hover.contents.contains("Mission Reward Tooltip"));
}

#[test]
fn localisation_values_by_key_resolve_english_preferred_titles() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.open_document(
        DocumentId::new("file:///tmp/localisation/l_english/test_l_english.yml"),
        1,
        "l_english:\nmission_one_title:0 \"Mission One Title\"\nmission_two_title:0 \"\"\n"
            .to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/l_english/test_l_english.yml",
        ))),
    )
    .expect("open english localisation");
    host.open_document(
        DocumentId::new("file:///tmp/localisation/l_french/test_l_french.yml"),
        1,
        "l_french:\nmission_one_title:0 \"Titre Mission Un\"\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/l_french/test_l_french.yml",
        ))),
    )
    .expect("open french localisation");

    let snapshot = host.snapshot();
    let resolved = crate::localisation_values_by_key(
        &snapshot,
        &["mission_one_title", "mission_two_title", "missing_key"],
        &crate::CancellationToken::new(),
    )
    .expect("resolve titles");
    let (language, value) = resolved
        .get("mission_one_title")
        .expect("active title definition");
    assert_eq!(language.as_deref(), Some("l_english"));
    assert_eq!(value, "Mission One Title");
    // Empty values and unknown keys must not resolve.
    assert!(!resolved.contains_key("mission_two_title"));
    assert!(!resolved.contains_key("missing_key"));
}

#[test]
fn localisation_values_by_key_uses_index_priority_and_english_preference() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-localisation-values-{nonce}"));
    let vanilla = root.join("vanilla");
    let current = root.join("current");
    std::fs::create_dir_all(vanilla.join("localisation")).expect("Vanilla directory");
    std::fs::create_dir_all(current.join("localisation")).expect("current directory");
    std::fs::write(
        vanilla.join("localisation/l_english.yml"),
        "l_english:\nshared_title:0 \"English Vanilla\"\nmasked_title:0 \"Hidden by path\"\n",
    )
    .expect("Vanilla file shadowed by project");
    std::fs::write(
        vanilla.join("localisation/remaining_l_english.yml"),
        "l_english:\nvanilla_only_title:0 \"Vanilla Only Title\"\nlang_title:0 \"English Vanilla\"\n",
    )
    .expect("Vanilla English localisation");
    std::fs::write(
        vanilla.join("localisation/l_french.yml"),
        "l_french:\nlang_title:0 \"French Vanilla\"\n",
    )
    .expect("Vanilla French localisation");
    std::fs::write(
        current.join("localisation/l_english.yml"),
        "l_english:\nshared_title:0 \"English Mod\"\ncurrent_only_title:0 \"Current Only Title\"\n",
    )
    .expect("Project localisation");

    // Vanilla runs through the same cache-installed path the LSP uses, which is
    // what retains its localisation previews for the derived text lookup.
    let mut vanilla_host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&vanilla),
    )]));
    vanilla_host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build Vanilla cache");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&current),
    )]));
    host.install_index_cache(cache)
        .expect("install Vanilla cache");
    host.refresh_source_roots().expect("scan Project");

    let snapshot = host.snapshot();
    crate::ALL_SEMANTICS_CALLS.with(|calls| calls.set(0));
    let resolved = crate::localisation_values_by_key(
        &snapshot,
        &[
            "shared_title",
            "vanilla_only_title",
            "masked_title",
            "current_only_title",
            "lang_title",
            "missing_title",
        ],
        &crate::CancellationToken::new(),
    )
    .expect("resolve title keys");
    crate::ALL_SEMANTICS_CALLS.with(|calls| {
        assert_eq!(
            calls.get(),
            0,
            "title resolution must not rebuild the full workspace semantics"
        );
    });

    // A Project override beats the installed Vanilla definition at higher priority.
    let (_, value) = resolved.get("shared_title").expect("mod override");
    assert_eq!(value, "English Mod");
    assert!(!resolved.contains_key("masked_title"));
    // Keys defined only in one root still resolve from the index.
    let (_, value) = resolved
        .get("vanilla_only_title")
        .expect("vanilla-only title");
    assert_eq!(value, "Vanilla Only Title");
    let (_, value) = resolved
        .get("current_only_title")
        .expect("current-only title");
    assert_eq!(value, "Current Only Title");
    // With per-language candidates, the English variant wins.
    let (language, value) = resolved.get("lang_title").expect("language preference");
    assert_eq!(value, "English Vanilla");
    assert_eq!(language.as_deref(), Some("l_english"));
    // Preview retention is decided when a cache is installed, from the host's preference
    // order at that moment — mirroring the LSP, which fixes preferences at initialize
    // before the Vanilla cache install. The French pass therefore installs a second cache
    // into a host that already prefers French.
    let mut french_host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    french_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&current),
    )]));
    french_host.set_preferred_localisation_languages(vec!["french".to_owned()]);
    french_host
        .install_index_cache(
            IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("rebuild Vanilla cache"),
        )
        .expect("install Vanilla cache with French preference");
    french_host.refresh_source_roots().expect("scan Project");
    let preferred = crate::localisation_values_by_key(
        &french_host.snapshot(),
        &["lang_title"],
        &crate::CancellationToken::new(),
    )
    .expect("configured language preference");
    let (language, value) = preferred.get("lang_title").expect("French title");
    assert_eq!(value, "French Vanilla");
    assert_eq!(language.as_deref(), Some("l_french"));
    // Unknown keys remain absent.
    assert!(!resolved.contains_key("missing_title"));
    std::fs::remove_dir_all(root).expect("cleanup");
}

/// The ordinary collection sorts repeated keys by value. A separate replace
/// pass updates the winner, even if another path sorts after the replace file.
#[test]
fn localisation_values_by_key_apply_the_replace_pass_after_ordinary_entries() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-localisation-order-{nonce}"));
    let vanilla = root.join("vanilla");
    let dependency = root.join("dependency");
    let current = root.join("current");
    std::fs::create_dir_all(vanilla.join("localisation/l_english")).expect("vanilla dir");
    std::fs::create_dir_all(dependency.join("localisation")).expect("dependency dir");
    std::fs::create_dir_all(current.join("localisation/l_english")).expect("current english dir");
    std::fs::create_dir_all(current.join("localisation/replace")).expect("current replace dir");
    std::fs::create_dir_all(current.join("localisation/l_french")).expect("current french dir");
    std::fs::write(
        vanilla.join("localisation/l_english/vanilla_l_english.yml"),
        "l_english:\nlayered_title:0 \"Vanilla Layer\"\n",
    )
    .expect("vanilla english");
    // The dependency path sorts after every project path; a naive
    // path-only ordering would let it win. Layer order must dominate.
    std::fs::write(
        dependency.join("localisation/zzz_dep_l_english.yml"),
        "l_english:\nlayered_title:0 \"Dependency Layer\"\n",
    )
    .expect("dependency english");
    std::fs::write(
        current.join("localisation/l_english/aaa_cur_l_english.yml"),
        "l_english:\nlayered_title:0 \"Current Layer\"\nwithin_title:0 \"Current First\"\n",
    )
    .expect("current first-read english");
    std::fs::write(
        current.join("localisation/zzzz_l_english.yml"),
        "l_english:\nwithin_title:0 \"A Later Path\"\nlayered_title:0 \"ZZZZ\"\nWithin_title:0 \"Exact case\"\n",
    )
    .expect("ordinary localisation sorting after replace");
    std::fs::write(
        current.join("localisation/replace/zzz_cur_l_english.yml"),
        "l_english:\nwithin_title:0 \"Current Replace Override\"\n",
    )
    .expect("current replace english");
    std::fs::write(
        current.join("localisation/l_french/aaa_f_l_french.yml"),
        "l_french:\nfrench_only_title:0 \"Premier Seul\"\n",
    )
    .expect("current first-read french");
    std::fs::write(
        current.join("localisation/l_french/zzz_f_l_french.yml"),
        "l_french:\nfrench_only_title:0 \"Dernier Seul\"\n",
    )
    .expect("current last-read french");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        SourceRoot {
            id: SourceRootId::new(1),
            kind: SourceRootKind::Vanilla,
            name: None,
            path: AbsPath::normalize(&vanilla),
            order: 0,
            writable: false,
        },
        SourceRoot {
            id: SourceRootId::new(2),
            kind: SourceRootKind::Dependency,
            name: None,
            path: AbsPath::normalize(&dependency),
            order: 1,
            writable: false,
        },
        SourceRoot {
            id: SourceRootId::new(3),
            kind: SourceRootKind::Project,
            name: None,
            path: AbsPath::normalize(&current),
            order: 2,
            writable: true,
        },
    ]));
    host.refresh_source_roots().expect("scan roots");

    let snapshot = host.snapshot();
    let resolved = crate::localisation_values_by_key(
        &snapshot,
        &[
            "layered_title",
            "within_title",
            "Within_title",
            "WITHIN_TITLE",
            "french_only_title",
        ],
        &crate::CancellationToken::new(),
    )
    .expect("resolve total-order keys");

    // The first value in lexical order is returned for ordinary duplicate keys.
    let (language, value) = resolved.get("layered_title").expect("layered title");
    assert_eq!(value, "Current Layer");
    assert_eq!(language.as_deref(), Some("l_english"));
    assert_eq!(resolved["Within_title"].1, "Exact case");
    assert!(!resolved.contains_key("WITHIN_TITLE"));
    let (language, value) = resolved.get("within_title").expect("within-layer title");
    assert_eq!(value, "Current Replace Override");
    assert_eq!(language.as_deref(), Some("l_english"));
    // A key defined only outside the target language carries no value:
    // strict target filtering drops it instead of showing another language.
    assert!(
        !resolved.contains_key("french_only_title"),
        "french-only keys resolve to no value under the english target"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn typed_symbol_hover_shows_definition_localisation_preview() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&std::path::PathBuf::from("/tmp")),
    )]));
    let localisation = DocumentId::new("file:///tmp/localisation/test.yml");
    host.open_document(
        localisation,
        1,
        concat!(
            "l_english:\n",
            " event_title:0 \"Event Title\"\n",
            " event_desc:0 \"Conditional Description\"\n",
            " option_label:0 \"Option Label\"\n",
            " option_tip:0 \"Option Effect Tooltip\"\n",
            " condition_tip:0 \"Condition Tooltip\"\n",
            " modifier_desc:0 \"Modifier Effect Description\"\n",
        )
        .to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/test.yml",
        ))),
    )
    .expect("open localisation");
    let event = DocumentId::new("file:///tmp/events/test.txt");
    let text = concat!(
        "country_event = {\n",
        " id = test.1\n",
        " title = \"event_title\"\n",
        " desc = { desc = event_desc trigger = { custom_trigger_tooltip = { tooltip = condition_tip always = yes } } }\n",
        " immediate = { add_country_modifier = { name = demo_modifier duration = 365 desc = modifier_desc } }\n",
        " option = { name = option_label custom_tooltip = option_tip }\n",
        "}\n",
    );
    host.open_document(
        event.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/events/test.txt",
        ))),
    )
    .expect("open event");
    let use_id = DocumentId::new("file:///tmp/events/use.txt");
    let use_text =
        "country_event = { id = caller.1 immediate = { country_event = { id = test.1 } } }\n";
    host.open_document(
        use_id.clone(),
        1,
        use_text.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/events/use.txt",
        ))),
    )
    .expect("open event use");
    let position =
        u32::try_from(use_text.find("test.1").expect("event reference") + 1).expect("position");
    let snapshot = host.snapshot();
    for (document, position) in [
        (&use_id, position),
        (
            &event,
            u32::try_from(text.find("test.1").expect("event ID")).expect("position"),
        ),
    ] {
        let result = hover(&snapshot, document, position).expect("event hover");
        for display in ["Event Title", "Conditional Description", "Option Label"] {
            assert!(result.contents.contains(display), "{display}: {result:?}");
        }
        for script_text in [
            "Option Effect Tooltip",
            "Condition Tooltip",
            "Modifier Effect Description",
        ] {
            assert!(!result.contents.contains(script_text), "{result:?}");
        }
    }
    let tooltip = u32::try_from(text.find("option_tip").expect("tooltip key")).expect("position");
    let result = hover(&snapshot, &event, tooltip).expect("tooltip key hover");
    assert!(result.contents.contains("Option Effect Tooltip"));
}

#[test]
fn nested_definition_localisation_belongs_to_the_nested_symbol() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.open_document(
        DocumentId::new("file:///tmp/localisation/religion_hover.yml"),
        1,
        concat!(
            "l_english:\n",
            " group_crusade:0 \"Crusade Name\"\n",
            " religion_reform:0 \"Religion Reform\"\n",
        )
        .to_owned(),
        None,
    )
    .expect("open localisation");
    let id = DocumentId::new("file:///tmp/common/religions/hover.txt");
    let source = "demo_group = { crusade_name = group_crusade demo_religion = { reform_tooltip = religion_reform } }";
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .expect("open religion definitions");
    let snapshot = host.snapshot();

    let group = hover(&snapshot, &id, 1).expect("group hover");
    assert!(group.contents.contains("Crusade Name"), "{group:?}");
    assert!(!group.contents.contains("Religion Reform"), "{group:?}");
    let position =
        u32::try_from(source.find("demo_religion").expect("religion") + 1).expect("position");
    let religion = hover(&snapshot, &id, position).expect("religion hover");
    assert!(
        religion.contents.contains("Religion Reform"),
        "{religion:?}"
    );
}

#[test]
fn definition_without_a_localisation_binding_previews_an_existing_same_name_key() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let localisation = DocumentId::new("file:///tmp/localisation/unbound.yml");
    host.open_document(
        localisation.clone(),
        1,
        concat!(
            "l_english:\n",
            " grant_test_prestige:0 \"Grant Prestige\"\n",
            " unrelated_tooltip:0 \"Only inside the effect\"\n",
        )
        .to_owned(),
        None,
    )
    .expect("open localisation");
    let effect = DocumentId::new("file:///tmp/common/scripted_effects/unbound.txt");
    host.open_document(
        effect.clone(),
        1,
        "grant_test_prestige = { add_prestige = 10 custom_tooltip = unrelated_tooltip }".to_owned(),
        None,
    )
    .expect("open scripted effect");

    let result = hover(&host.snapshot(), &effect, 1).expect("scripted effect hover");
    assert!(
        result
            .contents
            .contains("### scripted_effect `grant_test_prestige`")
    );
    assert!(result.contents.contains("| Grant Prestige |"));
    assert!(!result.contents.contains("Only inside the effect"));
    assert_eq!(
        result.links[0].location.document.as_ref(),
        Some(&localisation)
    );
    assert_eq!(
        result.links.last().unwrap().location.document.as_ref(),
        Some(&effect)
    );
}

#[test]
fn vanilla_cache_localisation_hover_shows_derived_text_without_source_state() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-vanilla-hover-{nonce}"));
    let vanilla = root.join("vanilla");
    let current = root.join("current");
    std::fs::create_dir_all(vanilla.join("localisation/nested")).expect("Vanilla directory");
    std::fs::create_dir_all(current.join("events")).expect("current directory");
    std::fs::write(
        vanilla.join("localisation/nested/test_l_english.yml"),
        "l_english:\ncached_name:0 \"Cached Vanilla text\"\n",
    )
    .expect("Vanilla localisation");

    let mut vanilla_host = eu4_host(game::eu4::bootstrap_rules());
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&vanilla),
    )]));
    vanilla_host
        .refresh_source_roots()
        .expect("scan Vanilla for cache");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build Vanilla cache");
    let localisation_file = cache
        .index()
        .active_definition("localisation", "cached_name")
        .expect("cached localisation definition")
        .file_id;

    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&current),
    )]));
    host.install_index_cache(cache)
        .expect("install Vanilla cache");
    let document = DocumentId::new("file:///current/events/hover.txt");
    let text = "country_event = { title = cached_name }\n";
    host.open_document(
        document.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&current.join("events/hover.txt"))),
    )
    .expect("open current script");
    let position =
        u32::try_from(text.find("cached_name").expect("localisation reference")).expect("position");
    let hover = hover(&host.snapshot(), &document, position).expect("cached localisation hover");
    assert!(hover.contents.contains("| Cached Vanilla text |"));
    assert!(host.snapshot().file_state(localisation_file).is_none());
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn localisation_hover_shows_only_the_target_language() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/localisation/parallel.yml");
    let text = concat!(
        "l_english:\n",
        "shared_name:0 \"Earlier text\"\n",
        "shared_name:0 \"English text\"\n",
        "l_french:\n",
        "shared_name:0 \"Texte français\"\n",
        "l_german:\n",
        "shared_name:0 \"Deutscher Text\"\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open localisation");
    let position =
        u32::try_from(text.find("shared_name").expect("localisation key") + 2).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("localisation hover");
    assert!(
        hover.contents.contains("| Earlier text |")
            && !hover.contents.contains("English text")
            && !hover.contents.contains("Texte français")
            && !hover.contents.contains("Deutscher Text")
            && !hover.contents.contains("Language")
            && !hover.contents.contains("Candidates")
            && !hover.contents.contains("ambiguous"),
        "only the target language (english by default) renders: {}",
        hover.contents
    );
    let effective = u32::try_from(text.find("shared_name").unwrap())
        .expect("effective localisation key offset");
    assert_eq!(hover.links.len(), 2);
    assert!(
        hover
            .links
            .iter()
            .all(|link| link.location.range.start() == effective)
    );
    assert!(
        hover
            .contents
            .lines()
            .last()
            .unwrap()
            .starts_with("Defined in ")
    );
}

#[test]
fn localisation_hover_prefers_the_configured_language() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.set_preferred_localisation_languages(vec!["french".to_owned()]);
    let id = DocumentId::new("file:///tmp/localisation/preferred.yml");
    let text = concat!(
        "l_english:\n",
        "shared_name:0 \"English text\"\n",
        "l_french:\n",
        "shared_name:0 \"Texte français\"\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open localisation");
    let position =
        u32::try_from(text.find("shared_name").expect("localisation key") + 2).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("localisation hover");
    assert!(
        hover.contents.contains("| Texte français |") && !hover.contents.contains("English text"),
        "the first configured preference is the preview language: {}",
        hover.contents
    );
}

#[test]
fn localisation_variable_fragment_hover_resolves_keys_and_names_placeholders() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/localisation/fragments.yml");
    let text = concat!(
        "l_english:\n",
        " my_key:0 \"Resolve $nested_key$ here\"\n",
        " nested_key:0 \"Nested text\"\n",
        " other:0 \"$WHO$ will decide\"\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open localisation");
    let snapshot = host.snapshot();

    let nested = u32::try_from(text.find("$nested_key$").expect("fragment") + 2).expect("position");
    let nested_hover = hover(&snapshot, &id, nested).expect("nested key hover");
    assert!(
        nested_hover
            .contents
            .contains("### localisation `nested_key`")
            && nested_hover.contents.contains("| Nested text |"),
        "resolvable fragment hovers as its key: {}",
        nested_hover.contents
    );

    let placeholder = u32::try_from(text.find("$WHO$").expect("fragment") + 2).expect("position");
    let placeholder_hover = hover(&snapshot, &id, placeholder).expect("placeholder hover");
    assert!(
        placeholder_hover.contents.contains("### `WHO`")
            && placeholder_hover
                .contents
                .contains("Localisation variable placeholder"),
        "unresolvable fragment names itself a placeholder: {}",
        placeholder_hover.contents
    );
}
