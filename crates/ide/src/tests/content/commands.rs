use super::*;

fn script(host: &mut AnalysisHost, names: &[&str]) -> DocumentId {
    let mut source = String::new();
    for name in names {
        source.push_str(&format!(
            "defined_text = {{ name = {name} text = {{ localisation_key = {name}.result }} }}\n"
        ));
    }
    open(host, "customizable_localization/commands.txt", &source)
}

#[test]
fn unknown_commands_use_visible_names_and_only_replace_the_terminal() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = concat!(
        "l_english:\r\n first:0 \"😀prefix[Root.GetDemoTitl]suffix\"\r\n",
        " different.key:0 \"[Root.GetDemoTitl] [Root.GetNotDefinedAnywhere]\"\r\n",
    );
    let id = open(&mut host, "localisation/t_l_english.yml", text);
    let initial = diagnostics(&host.snapshot(), &id);
    assert_eq!(initial.len(), 3);
    assert!(
        initial
            .iter()
            .all(|d| d.code == DiagnosticCode::UnknownLocalisationCommand && d.fixes.is_empty())
    );
    let def = script(&mut host, &["GetDemoTitle"]);
    let snapshot = host.snapshot();
    let issues = diagnostics(&snapshot, &id);
    assert_eq!(issues.len(), 3);
    for d in &issues[..2] {
        assert_eq!(d.fixes.len(), 1);
        assert_eq!(d.fixes[0].range, d.range);
        assert_eq!(slice(text, d.range), "GetDemoTitl");
        assert_eq!(d.fixes[0].new_text, "GetDemoTitle");
        assert!(
            hover(&snapshot, &id, d.range.start() + 1)
                .unwrap()
                .contents
                .contains("GetDemoTitle")
        );
    }
    assert_eq!(issues[0].message, issues[1].message);
    assert!(issues[2].fixes.is_empty());
    host.close_document(&def).unwrap();
    script(&mut host, &["GetDemoTitl"]);
    let updated = host.snapshot();
    assert_eq!(diagnostics(&updated, &id).len(), 1);
    assert_eq!(definition(&updated, &id, at(text, "Root.GetDemo")).len(), 1);
}

#[test]
fn command_case_variants_remain_distinct_and_tied_candidates_get_no_edit() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let def = script(
        &mut host,
        &[
            "GetLabel", "GetLABEL", "GetMarkA", "GetMarkB", "GetPair", "GetPAIr",
        ],
    );
    let text = concat!(
        "l_english:\n a:0 \"[Root.GetLabel] [Root.GetLABEL] [Root.GetLAbel]\"\n",
        " b:0 \"[Root.GetMarkC] [Root.Monarch.GETNAME] [Root.GetPAir]\"\n",
    );
    let id = open(&mut host, "localisation/a_l_english.yml", text);
    let snapshot = host.snapshot();
    let issues = diagnostics(&snapshot, &id);
    assert_eq!(issues.len(), 4, "{issues:#?}");
    assert_eq!(issues[0].fixes[0].new_text, "GetLabel");
    assert!(issues[1].fixes.is_empty());
    assert_eq!(issues[2].fixes[0].new_text, "GetName");
    assert!(issues[3].fixes.is_empty());
    assert!(issues[3].message.contains("GetPair") && issues[3].message.contains("GetPAIr"));
    let lower = at(text, "Root.GetLa");
    let upper = at(text, "Root.GetLAB");
    let items = complete(&snapshot, &id, lower).items;
    assert!(items.iter().any(|c| c.label == "GetLabel"));
    assert!(items.iter().any(|c| c.label == "GetLABEL"));
    let a = definition(&snapshot, &id, lower);
    let b = definition(&snapshot, &id, upper);
    assert_eq!(a.len(), 1);
    assert_eq!(b.len(), 1);
    assert_eq!(a[0].document.as_ref(), Some(&def));
    assert_ne!(a[0].range, b[0].range);
    let uses = references(&snapshot, &id, lower, false);
    assert_eq!(uses.len(), 1, "{uses:?}");
    assert_eq!(slice(text, uses[0].range), "GetLabel");
    assert!(definition(&snapshot, &id, at(text, "Root.GetLAb")).is_empty());
}

#[test]
fn native_lookup_falls_back_to_script_on_a_different_receiver() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = "l_french:\n key:0 \"[Root.Owner.GetAdm] [Root.Monarch.GetAdm] [Root.Leader.GetTitle] [Root.NativeCulture]\"";
    let id = open(&mut host, "localisation/a_l_french.yml", text);
    let before = diagnostics(&host.snapshot(), &id);
    assert_eq!(before.len(), 3, "{before:#?}");
    assert_eq!(before[0].code, DiagnosticCode::LocalisationScopeMismatch);
    let script = script(&mut host, &["GetAdm"]);
    let snapshot = host.snapshot();
    let issues = diagnostics(&snapshot, &id);
    assert_eq!(issues.len(), 2, "{issues:#?}");
    assert_eq!(slice(text, issues[0].range), "GetTitle");
    assert_eq!(
        issues[1].code,
        DiagnosticCode::MalformedLocalisationExpression
    );
    let owner = at(text, "Owner.GetA");
    let monarch = at(text, "Monarch.GetA");
    assert_eq!(
        definition(&snapshot, &id, owner)[0].document.as_ref(),
        Some(&script)
    );
    assert!(definition(&snapshot, &id, monarch).is_empty());
    assert!(
        hover(&snapshot, &id, owner)
            .unwrap()
            .contents
            .contains("Scripted localisation")
    );
    assert!(
        hover(&snapshot, &id, monarch)
            .unwrap()
            .contents
            .contains("administrative skill")
    );
    assert_eq!(references(&snapshot, &id, owner, false).len(), 1);
    host.close_document(&script).unwrap();
    assert_eq!(diagnostics(&host.snapshot(), &id).len(), 3);
}

#[test]
fn estate_properties_are_language_specific_and_follow_active_translations() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = concat!(
        "l_german:\n a:0 \"[Root.GetVaishyasName] [Root.GetVaishyaName] [Root.Capital.GetVaishyaName]\"\n",
        "l_english:\n b:0 \"[Root.GetVaishyasName] [Root.GetVaishyaName]\"\n",
    );
    let id = open(&mut host, "localisation/example_l_english.yml", text);
    let initial = host.snapshot();
    let english = at(text, "b:0 \"[Root.GetVa");
    let german = at(text, "a:0 \"[Root.GetVa");
    let offers = |snapshot: &engine::AnalysisSnapshot, pos, name: &str| {
        complete(snapshot, &id, pos)
            .items
            .iter()
            .any(|item| item.label == name)
    };
    assert!(offers(&initial, english, "GetVaishyasName"));
    assert!(!offers(&initial, german, "GetVaishyasName"));
    open(
        &mut host,
        "common/estates/estates.txt",
        "estate_vaisyas = { icon = 1 }",
    );
    let data =
        "l_english:\n estate_vaisyas:0 \"Vaishyas\"\nl_german:\n estate_vaisyas:0 \"Vaishya\"\n";
    let names = open(&mut host, "localisation/estates_l_english.yml", data);
    let snapshot = host.snapshot();
    let issues = diagnostics(&snapshot, &id);
    assert_eq!(issues.len(), 3, "{issues:#?}");
    assert_eq!(issues[0].fixes[0].new_text, "GetVaishyaName");
    assert_eq!(issues[1].code, DiagnosticCode::LocalisationScopeMismatch);
    assert_eq!(issues[2].fixes[0].new_text, "GetVaishyasName");
    assert!(offers(&snapshot, german, "GetVaishyaName"));
    assert!(!offers(&snapshot, german, "GetVaishyasName"));
    assert_eq!(
        definition(&snapshot, &id, english)[0].document.as_ref(),
        Some(&names)
    );
    host.apply_document_changes(
        &names,
        2,
        &[engine::TextChange::full(
            data.replace("Vaishyas", "Merchant"),
        )],
    )
    .unwrap();
    let changed = host.snapshot();
    assert!(!offers(&changed, english, "GetVaishyasName"));
    let issues = diagnostics(&changed, &id);
    assert!(
        issues
            .iter()
            .any(|d| d.fixes.iter().any(|fix| fix.new_text == "GetMerchantName"))
    );
}

#[test]
fn ambiguous_estate_translation_does_not_choose_a_foreign_command() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/estates/estates.txt",
        "estate_a = { icon = 1 } estate_b = { icon = 2 }",
    );
    open(
        &mut host,
        "localisation/estates_l_english.yml",
        "l_english:\n estate_a:0 \"Guilds\"\n estate_b:0 \"Guilds\"\nl_german:\n estate_a:0 \"Gilde\"\n estate_b:0 \"Haus\"\n",
    );
    let id = open(
        &mut host,
        "localisation/example_l_german.yml",
        "l_german:\n x:0 \"[Root.GetGuildsName]\"",
    );
    let issues = diagnostics(&host.snapshot(), &id);
    assert_eq!(issues.len(), 1);
    assert!(issues[0].fixes.is_empty(), "{issues:#?}");
}
