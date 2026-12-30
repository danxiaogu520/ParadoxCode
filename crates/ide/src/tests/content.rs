mod branches;
mod commands;

use super::support::*;
use crate::{SemanticTokenType as Ty, semantic_tokens, semantic_tokens_in_range_with_cancellation};

fn open(host: &mut AnalysisHost, path: &str, text: &str) -> DocumentId {
    let id = DocumentId::new(format!("file:///tmp/{path}"));
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .unwrap();
    id
}
fn at(source: &str, marker: &str) -> u32 {
    u32::try_from(source.find(marker).unwrap() + marker.len()).unwrap()
}
fn slice(source: &str, range: TextRange) -> &str {
    &source[range.start() as usize..range.end() as usize]
}

#[test]
fn scope_commands_and_partial_slots_replace_one_segment() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = "l_english:\n 1.key:\"😀[Root.Monarch.GetName] [Root.Capital.Get] [From.Ge\"\n a:0 \"[Root.] [] §Y §! $1.k\" # [From.Get]\n";
    let id = open(&mut host, "localisation/t_l_english.yml", text);
    let snapshot = host.snapshot();
    let items = |marker| complete(&snapshot, &id, at(text, marker)).items;
    let links = items("[Root.Mo");
    let monarch = links.iter().find(|i| i.label == "Monarch").unwrap();
    assert_eq!(slice(text, monarch.replacement_range), "Monarch");
    assert_eq!(monarch.insert_text, "Monarch");
    let next = items("Monarch.");
    assert!(next.iter().any(|i| i.label == "Dynasty"));
    assert!(
        !next
            .iter()
            .any(|i| i.label == "Capital" || i.label == "Monarch")
    );
    let commands = items("Monarch.Get");
    let name = commands.iter().find(|i| i.label == "GetName").unwrap();
    assert_eq!(name.insert_text, "GetName");
    assert_eq!(slice(text, name.replacement_range), "GetName");
    assert!(
        name.documentation
            .as_deref()
            .unwrap()
            .contains("given name")
    );
    assert!(commands.iter().any(|i| i.label == "GetTitle"));
    assert!(!commands.iter().any(|i| i.label == "GetTradeGoodsName"));
    assert!(
        items("Capital.Get")
            .iter()
            .any(|i| i.label == "GetTradeGoodsName")
    );
    assert!(items("From.Ge").iter().any(|i| i.insert_text == "GetName]"));
    assert!(
        items("a:0 \"[Root.")
            .iter()
            .any(|i| i.insert_text == "Monarch.")
    );
    assert!(items("Root.] [").iter().any(|i| i.insert_text == "Root."));
    let colours = items("§");
    assert_eq!(colours.len(), 15);
    for code in ["Y", "b", "B", "g", "G", "!"] {
        assert!(colours.iter().any(|i| i.label == code));
    }
    assert!(items("$1.k").iter().any(|i| i.insert_text == "1.key$"));
    assert!(items("# [From.Get").is_empty());
    assert!(items("😀").is_empty());
    assert!(items("§Y").iter().all(|i| i.label == "Y"));
}

#[test]
fn scripted_branches_and_references_follow_overlays() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let script = "defined_text = { name = GetTarotCardId1 text = { localisation_key = card.shown } text = { localisation_key = card.hidden } }";
    let def = open(&mut host, "customizable_localization/cards.txt", script);
    let text = "l_english:\r\n card.shown:0 \"魔术师\"\r\n card.hidden:0 \"背面\"\r\n 1.tt:0 \"🃏§O[From.GetTarotCardId1]§! $card.shown$ $WHO$\" # [Ignored.GetBad]\r\n";
    let id = open(&mut host, "localisation/replace/cards_l_english.yml", text);
    let snapshot = host.snapshot();
    let pos = at(text, "From.GetTarot");
    assert!(diagnostics(&snapshot, &id).is_empty());
    assert!(
        complete(&snapshot, &id, pos)
            .items
            .iter()
            .any(|i| i.label == "GetTarotCardId1")
    );
    let hover = hover(&snapshot, &id, pos).unwrap();
    assert_eq!(slice(text, hover.range.unwrap()), "GetTarotCardId1");
    assert!(
        hover.contents.contains("魔术师") && hover.contents.contains("背面"),
        "{hover:#?}"
    );
    let target = definition(&snapshot, &id, pos);
    assert_eq!(target[0].document.as_ref(), Some(&def));
    assert_eq!(slice(script, target[0].range), "GetTarotCardId1");
    let refs = references(&snapshot, &def, at(script, "GetTarot"), false);
    assert_eq!(refs.len(), 1);
    assert_eq!(slice(text, refs[0].range), "GetTarotCardId1");
    assert_eq!(
        rename(&snapshot, &id, pos, "GetTarotCardId2")
            .unwrap()
            .edits
            .len(),
        2
    );
    assert_eq!(definition(&snapshot, &id, at(text, "$card.s")).len(), 1);
    let tokens = semantic_tokens(&snapshot, &id);
    assert!(
        tokens
            .windows(2)
            .all(|t| t[0].range.end() <= t[1].range.start())
    );
    for (spelling, ty) in [
        ("From", Ty::Type),
        ("GetTarotCardId1", Ty::Function),
        ("§O", Ty::Keyword),
        ("§!", Ty::Keyword),
        ("$card.shown$", Ty::Property),
        ("$WHO$", Ty::Parameter),
    ] {
        assert!(
            tokens
                .iter()
                .any(|t| t.token_type == ty && slice(text, t.range) == spelling),
            "{spelling}: {tokens:?}"
        );
    }
    let range = TextRange::new(pos - 1, pos + 1).unwrap();
    let visible = semantic_tokens_in_range_with_cancellation(
        &snapshot,
        &id,
        Some(range),
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(slice(text, visible[0].range), "GetTarotCardId1");
    host.apply_document_changes(
        &def,
        2,
        &[engine::TextChange::full(script.replace("Id1", "Id2"))],
    )
    .unwrap();
    let updated = host.snapshot();
    assert_eq!(
        diagnostics(&updated, &id)[0].code,
        DiagnosticCode::UnknownLocalisationCommand
    );
    assert!(definition(&updated, &id, pos).is_empty());
    let revised = complete(&updated, &id, pos).items;
    assert!(!revised.iter().any(|i| i.label == "GetTarotCardId1"));
    assert!(revised.iter().any(|i| i.label == "GetTarotCardId2"));
}

#[test]
fn references_follow_the_editor_owner_and_restore_the_disk_copy_on_close() {
    use text::AbsPath;
    let root = temp_root("localisation-owner");
    let dir = root.join("localisation");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("cards_l_english.yml");
    let text = "l_english:\n card:0 \"[From.GetMyCard]\"";
    std::fs::write(&file, text).unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let script = "defined_text = { name = GetMyCard text = { localisation_key = card } }";
    let def = open(&mut host, "customizable_localization/cards.txt", script);
    let refs = |host: &AnalysisHost| references(&host.snapshot(), &def, at(script, "GetMy"), false);
    assert_eq!(refs(&host).len(), 1);
    let id = DocumentId::new("file:///tmp/localisation/cards_l_english.yml");
    host.open_document(
        id.clone(),
        1,
        text.replace("GetMyCard", "GetName"),
        Some(AbsPath::normalize(&file)),
    )
    .unwrap();
    assert!(
        refs(&host).is_empty(),
        "the disk use was replaced by an unsaved edit"
    );
    let decoded = DocumentId::new("pdcloc:///tmp/localisation/cards_l_english.yml");
    host.open_document(
        decoded.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&file)),
    )
    .unwrap();
    let found = refs(&host);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].document.as_ref(), Some(&decoded));
    host.close_document(&decoded).unwrap();
    assert!(refs(&host).is_empty());
    host.close_document(&id).unwrap();
    assert_eq!(refs(&host).len(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn translated_name_commands_follow_language_and_unsaved_estates() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let estate = open(
        &mut host,
        "common/estates/01_council.txt",
        "estate_council = { icon = 1 }",
    );
    let translations = "l_german:\n estate_council:0 \"Rat\"\nl_english:\n estate_council:0 \"议会\"\n Card:0 \"one\"\n card:0 \"two\"\n";
    let loc = open(
        &mut host,
        "localisation/council_l_english.yml",
        translations,
    );
    let text = "l_german:\n desc:0 \"[Root.GetRatName]\"\nl_english:\n tip:0 \"[Root.Get议会Name] $Car\"\n";
    let id = open(&mut host, "localisation/other_l_english.yml", text);
    let snapshot = host.snapshot();
    assert!(
        diagnostics(&snapshot, &id).is_empty(),
        "{:?}",
        diagnostics(&snapshot, &id)
    );
    let pos = at(text, "tip:0 \"[Root.Get");
    let items = complete(&snapshot, &id, pos).items;
    assert!(items.iter().any(|i| i.label == "Get议会Name"));
    assert!(!items.iter().any(|i| i.label == "GetRatName"));
    let definition = definition(&snapshot, &id, pos);
    assert_eq!(definition[0].document.as_ref(), Some(&loc));
    assert_eq!(
        definition[0].range.start(),
        at(translations, "l_english:\n ")
    );
    assert!(
        hover(&snapshot, &id, pos)
            .unwrap()
            .contents
            .contains("estate_council")
    );
    let keys = complete(&snapshot, &id, at(text, "$Car")).items;
    assert!(keys.iter().any(|i| i.label == "Card"));
    assert!(keys.iter().any(|i| i.label == "card"));
    host.apply_document_changes(
        &loc,
        2,
        &[engine::TextChange::full(
            translations.replace("议会", "枢密院"),
        )],
    )
    .unwrap();
    let changed = host.snapshot();
    assert_eq!(diagnostics(&changed, &id).len(), 1);
    assert!(
        complete(&changed, &id, pos)
            .items
            .iter()
            .any(|i| i.label == "Get枢密院Name")
    );
    host.close_document(&estate).unwrap();
    assert_eq!(diagnostics(&host.snapshot(), &id).len(), 2);
}

#[test]
fn flags_complete_and_link_only_inside_localisation_values() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let tags = open(
        &mut host,
        "common/country_tags/tags.txt",
        "FRA = \"countries/France.txt\"",
    );
    let text = "l_english:\n a:0 \"§Y@FRA§! @FR @ 邮件 user@FRA.org\" # @FR";
    let id = open(&mut host, "localisation/flags_l_english.yml", text);
    let snapshot = host.snapshot();
    for prefix in ["§! @FR", "@FR @"] {
        let items = complete(&snapshot, &id, at(text, prefix)).items;
        let tag = items.iter().find(|i| i.label == "FRA").unwrap();
        assert_eq!(tag.insert_text, "FRA");
        assert_eq!(
            slice(text, tag.replacement_range),
            prefix.split('@').next_back().unwrap()
        );
    }
    let flag = at(text, "§Y@F");
    assert_eq!(
        definition(&snapshot, &id, flag)[0].document.as_ref(),
        Some(&tags)
    );
    assert!(
        hover(&snapshot, &id, flag)
            .unwrap()
            .contents
            .contains("FRA")
    );
    for prefix in ["user@F", "# @FR"] {
        assert!(complete(&snapshot, &id, at(text, prefix)).items.is_empty());
        assert!(definition(&snapshot, &id, at(text, prefix)).is_empty());
    }
}

#[test]
fn resolves_caller_variables_and_both_kinds_of_saved_target() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let script = "country_event = { id = demo.1 immediate = { save_event_target_as = local_friend save_global_event_target_as = global_friend set_variable = { which = local_count value = 1 } } }";
    let def = open(&mut host, "events/targets.txt", script);
    let text = "l_english:\n t:0 \"[local_friend.GetName] [global_friend.GetName] [Root.local_count.GetValue]\"";
    let id = open(&mut host, "localisation/targets_l_english.yml", text);
    let snapshot = host.snapshot();
    for name in ["local_friend", "global_friend", "local_count"] {
        let pos = at(text, name) - 2;
        assert!(
            complete(&snapshot, &id, pos)
                .items
                .iter()
                .any(|i| i.label == name),
            "no completion for {name}"
        );
        assert!(hover(&snapshot, &id, pos).unwrap().contents.contains(name));
        let found = definition(&snapshot, &id, pos);
        assert_eq!(found.len(), 1, "definition of {name}");
        assert_eq!(found[0].document.as_ref(), Some(&def));
        assert_eq!(slice(script, found[0].range), name);
        let refs = references(&snapshot, &def, at(script, name) - 2, false);
        assert!(
            refs.iter().any(|r| r.document.as_ref() == Some(&id)),
            "references to {name}: {refs:?}"
        );
    }
}

#[test]
fn diagnoses_actions_without_guessing_runtime_scopes() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = concat!(
        "l_english:\n a:0 \"[Root.Monarch.GetNmae] [Root.Capital.GetAdm] [Root..GetName] [Root.GetName\"\n",
        " b:0 \"[saved_target.GetName] [Root.my_var.GetValue] [Root.Monarch.Dynasty.GetName] [GetYear] [7] [literal] $WHO$\" # [Foo.GetBad]\n",
        " c:0 \"[Root.GetName] [Root.Monarch.Capital.GetAdm] [6.Capital.GetName] [8.GetAdjective]\" # $unrelated$\n"
    );
    let id = open(&mut host, "localisation/a_l_english.yml", text);
    let snapshot = host.snapshot();
    let issues = diagnostics(&snapshot, &id);
    assert_eq!(issues.len(), 5, "{issues:#?}");
    assert_eq!(issues[4].code, DiagnosticCode::LocalisationScopeMismatch);
    assert_eq!(slice(text, issues[4].range), "Capital");
    assert_eq!(issues[0].code, DiagnosticCode::UnknownLocalisationCommand);
    assert_eq!(slice(text, issues[0].range), "GetNmae");
    assert_eq!(issues[0].fixes[0].new_text, "GetName");
    assert_eq!(issues[1].code, DiagnosticCode::LocalisationScopeMismatch);
    assert_eq!(
        issues[2].code,
        DiagnosticCode::MalformedLocalisationExpression
    );
    assert_eq!(issues[3].fixes[0].new_text, "[Root.GetName]");
    let info = hover(&snapshot, &id, at(text, "Dynasty.Get")).unwrap();
    assert!(
        info.contents.contains("family name") && info.contents.contains("dynasty"),
        "{info:?}"
    );
    assert!(hover(&snapshot, &id, at(text, "$unrel")).is_none());
    assert!(
        hover(&snapshot, &id, at(text, "$WH"))
            .unwrap()
            .contents
            .contains("placeholder")
    );
}
