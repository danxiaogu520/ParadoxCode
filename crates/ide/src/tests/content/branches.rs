use super::*;
use std::fs;
use text::AbsPath;

#[test]
fn branch_hover_follows_the_cursor_header_and_labels_fallbacks_and_empty_values() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let script = concat!(
        "defined_text = { name = GetGreeting\n",
        " text = { localisation_key = salutation }\n",
        " text = { localisation_key = suffix }\n",
        " text = { localisation_key = only_english }\n",
        " text = { localisation_key = missing_key } }\n",
    );
    open(&mut host, "customizable_localization/greeting.txt", script);
    let text = concat!(
        "l_english:\n salutation:0 \"Hello\"\n only_english:0 \"Fallback\"\n",
        "l_german:\n salutation:0 \"Hallo\"\n suffix:0 \"\"\n de:0 \"[Root.GetGreeting]\"\n",
        "l_spanish:\n salutation:0 \"Hola\"\n suffix:0 \"final\"\n es:0 \"[Root.GetGreeting]\"\n",
    );
    let id = open(&mut host, "localisation/message_l_english.yml", text);
    let lookup = |host: &AnalysisHost, marker| {
        hover(&host.snapshot(), &id, at(text, marker))
            .unwrap()
            .contents
    };
    let german = "de:0 \"[Root.GetGr";
    let h = lookup(&host, german);
    assert!(
        h.contains("Hallo") && !h.contains("Hola") && !h.contains("Hello"),
        "{h}"
    );
    assert!(
        h.contains("only_english (english)") && h.contains("Fallback"),
        "{h}"
    );
    assert!(
        h.contains("empty")
            && h.contains("missing_key")
            && h.matches("Missing localisation").count() == 1,
        "{h}"
    );
    let h = lookup(&host, "es:0 \"[Root.GetGr");
    assert!(
        h.contains("Hola") && h.contains("final") && !h.contains("Hallo"),
        "{h}"
    );
    let replacement = open(
        &mut host,
        "localisation/replace/override_l_german.yml",
        "l_german:\n salutation:0 \"Guten Tag\"\n",
    );
    assert!(lookup(&host, german).contains("Guten Tag"));
    host.close_document(&replacement).unwrap();
    assert!(lookup(&host, german).contains("Hallo"));
}

#[test]
fn scripted_branch_hover_bounds_long_lists_and_shows_source_order() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let mut source = String::from("defined_text = { name = GetLongList\n");
    let mut loc = String::from("l_english:\n example:0 \"[Root.GetLongList]\"\n");
    for n in (1..=12).rev() {
        source.push_str(&format!(" text = {{ localisation_key = choice_{n} }}\n"));
        loc.push_str(&format!(" choice_{n}:0 \"Option {n}\"\n"));
    }
    source.push('}');
    open(&mut host, "customizable_localization/list.txt", &source);
    let id = open(&mut host, "localisation/list_l_english.yml", &loc);
    let h = hover(&host.snapshot(), &id, at(&loc, "Root.GetLong")).unwrap();
    assert_eq!(h.contents.matches("Option ").count(), 8);
    assert!(h.contents.find("Option 12").unwrap() < h.contents.find("Option 5").unwrap());
    assert!(
        h.contents.contains("More branches") && !h.contents.contains("Option 4"),
        "{}",
        h.contents
    );
}

#[test]
fn cached_scripts_resolve_only_their_own_branches_in_the_translation_language() {
    let root = temp_root("loc-branches");
    let vanilla = root.join("vanilla");
    let project = root.join("project");
    for dir in [
        vanilla.join("customizable_localization"),
        vanilla.join("localisation"),
        project.join("localisation"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(vanilla.join("customizable_localization/commands.txt"),concat!(
        "defined_text = { name = GetTitleEnding text = { localisation_key = ending_a } text = { localisation_key = ending_b } }\n",
        "defined_text = { name = GetOtherEnding text = { localisation_key = unrelated } }\n"
    )).unwrap();
    fs::write(vanilla.join("localisation/ending_l_german.yml"), "l_german:\n ending_a:0 \"German A\"\n ending_b:0 \"German B\"\n unrelated:0 \"Neighbour\"\n").unwrap();
    fs::write(
        vanilla.join("localisation/ending_l_english.yml"),
        "l_english:\n ending_a:0 \"English A\"\n",
    )
    .unwrap();
    let mut base = eu4_host(game::eu4::bootstrap_rules());
    base.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&vanilla),
    )]));
    base.refresh_source_roots().unwrap();
    let full = IndexCache::from_snapshot(&base.snapshot()).unwrap();
    let path = root.join("base.pdcindex");
    full.save(&path).unwrap();
    let lazy = IndexCache::load_cancellable_for_install_with_progress(
        &path,
        &engine::WorkspaceScanToken::new(),
        None,
        Some(base.snapshot().rules()),
        &[],
    )
    .unwrap();
    for cache in [full, lazy] {
        let mut host = eu4_host(game::eu4::bootstrap_rules());
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&project),
        )]));
        host.install_index_cache(cache).unwrap();
        let id = DocumentId::new("file:///project/localisation/inline_l_german.yml");
        let text = "l_german:\n example:0 \"[Root.GetTitleEnding]\"\n";
        host.open_document(
            id.clone(),
            1,
            text.to_owned(),
            Some(AbsPath::normalize(
                &project.join("localisation/inline_l_german.yml"),
            )),
        )
        .unwrap();
        let h = hover(&host.snapshot(), &id, at(text, "Root.GetTitle")).unwrap();
        assert!(
            h.contents.contains("German A") && h.contents.contains("German B"),
            "{h:?}"
        );
        assert!(!h.contents.contains("English A") && !h.contents.contains("Neighbour"));
        assert_eq!(h.links.len(), 3);
    }
    fs::remove_dir_all(root).unwrap();
}
