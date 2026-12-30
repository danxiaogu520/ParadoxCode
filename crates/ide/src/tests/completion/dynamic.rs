use super::*;

#[test]
fn non_enumerable_dynamic_value_constraints_suppress_generic_fallback() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-unenumerable-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_unenumerable.txt"),
        concat!(
            "stable_boost = { add_stability = $AMT$ }\n",
            "flag_flip = { elector = $VALUE$ }\n",
        ),
    )
    .expect("dynamic definitions");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let id = DocumentId::new("file:///tmp/events/unenumerable.txt");
    let text =
        "country_event = { immediate = { stable_boost = { AMT =  } flag_flip = { VALUE =  } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");

    // A numeric usage site constrains the value but offers nothing; the
    // generic value items for the context (scope links) must not leak in.
    let amount_position =
        u32::try_from(text.find("AMT =  ").expect("amount value") + "AMT = ".len() + 1)
            .expect("position");
    let amount_items = complete(&host.snapshot(), &id, amount_position).items;
    assert!(
        amount_items.is_empty(),
        "non-enumerable constraints must offer nothing instead of the generic fallback: {amount_items:?}"
    );

    // Enumerable constraints keep completing.
    let value_position =
        u32::try_from(text.find("VALUE =  ").expect("flag value") + "VALUE = ".len() + 1)
            .expect("position");
    let value_items = complete(&host.snapshot(), &id, value_position).items;
    assert!(
        value_items.iter().any(|item| item.label == "yes")
            && value_items.iter().any(|item| item.label == "no"),
        "enumerable constraints keep offering members: {value_items:?}"
    );

    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_dollar_completion_marks_key_usage() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-key-complete-{nonce}"));
    let path = root.join("common/scripted_effects/00_complete.txt");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    let id = DocumentId::new("file:///tmp/common/scripted_effects/00_complete.txt");
    let text = "probe = { $EFFECT$ = yes $ = yes }\n";
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .expect("open dynamic definition");
    let position = u32::try_from(text.rfind("$ =").expect("incomplete key") + 1).expect("position");

    let item = complete(&host.snapshot(), &id, position)
        .items
        .into_iter()
        .find(|item| item.label == "$EFFECT$")
        .expect("key parameter completion");
    assert_eq!(item.kind, CompletionKind::DynamicParameter);
    assert_eq!(item.detail, "dynamic parameter (key)");
}

#[test]
fn entry_scope_memo_rechecks_changed_and_missing_callees_across_disk_updates() {
    let root = temp_root("cached-scope-replay");
    let dir = root.join("common/scripted_effects");
    std::fs::create_dir_all(&dir).unwrap();
    let child = dir.join("child.txt");
    std::fs::write(dir.join("outer.txt"), "scope_outer = { scope_child = yes }").unwrap();
    std::fs::write(&child, "scope_child = { join_trade_league = yes }").unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let before = host.snapshot();
    let kind = before
        .index()
        .definitions_iter()
        .find(|d| d.name.as_ref() == "scope_outer")
        .unwrap()
        .kind
        .clone();
    let scopes = |snapshot: &AnalysisSnapshot| {
        let facts = crate::ir::semantic::WorkspaceFacts { snapshot };
        hir::template_scope::entry_scopes(snapshot.ir(), &facts, &kind, "scope_outer", &mut || {
            Ok::<(), ()>(())
        })
        .unwrap()
        .value
        .possible
    };
    let country = scopes(&before);
    let mut change = |contents: &str| {
        std::fs::write(&child, contents).unwrap();
        host.apply_disk_file_changes(&[engine::DiskFileChange::new(
            AbsPath::normalize(&child),
            engine::DiskFileChangeKind::Changed,
        )])
        .unwrap();
        host.snapshot()
    };
    let province_view = change("scope_child = { add_base_tax = 1 }");
    assert!(std::sync::Arc::ptr_eq(
        &before.entry_scope_memo(),
        &province_view.entry_scope_memo()
    ));
    let province = scopes(&province_view);
    assert_ne!(country, province);
    let missing_view = change("# no declaration");
    let unknown = scopes(&missing_view);
    assert_ne!(unknown, province);
    let restored = change("scope_child = { join_trade_league = yes }");
    assert_eq!(scopes(&restored), country);
    assert_eq!(scopes(&province_view), province);
    assert_eq!(scopes(&missing_view), unknown);
    assert_eq!(scopes(&before), country);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn dynamic_definition_completion_filters_by_entry_contract_at_call_sites() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-contract-filter-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_complete.txt"),
        concat!(
            "prov_only = { add_base_tax = 1 }\n",
            "country_only = { join_trade_league = yes }\n",
            "anywhere = { custom_tooltip = SOME_TIP }\n",
            "broken = { add_base_tax = 1 join_trade_league = yes }\n",
        ),
    )
    .expect("dynamic definitions");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let province_id = DocumentId::new("file:///tmp/events/dynamic-contract-province.txt");
    let province_text = "country_event = { immediate = { every_owned_province = {  } } }\n";
    host.open_document(province_id.clone(), 1, province_text.to_owned(), None)
        .expect("open province call");
    let completion = complete(
        &host.snapshot(),
        &province_id,
        u32::try_from(
            province_text
                .find("every_owned_province = { ")
                .expect("anchor")
                + 25,
        )
        .expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"prov_only"),
        "province contract offered: {labels:?}"
    );
    assert!(
        labels.contains(&"anywhere"),
        "unconstrained contract stays offered: {labels:?}"
    );
    assert!(
        labels.contains(&"broken"),
        "empty contract stays offered (reported at its definition site): {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("country_only")),
        "country contract must be filtered in province scope: {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("join_trade_league")),
        "static country effect stays filtered: {labels:?}"
    );

    let country_id = DocumentId::new("file:///tmp/events/dynamic-contract-country.txt");
    let country_text = "country_event = { immediate = {  } }\n";
    host.open_document(country_id.clone(), 1, country_text.to_owned(), None)
        .expect("open country call");
    let completion = complete(
        &host.snapshot(),
        &country_id,
        u32::try_from(country_text.find("immediate = { ").expect("anchor") + 13).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"country_only"),
        "country contract offered in country scope: {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("prov_only")),
        "province contract must be filtered in country scope: {labels:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_trigger_completion_filters_by_entry_contract() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-trigger-filter-{nonce}"));
    let triggers = root.join("common/scripted_triggers");
    std::fs::create_dir_all(&triggers).expect("trigger directory");
    std::fs::write(
        triggers.join("00_complete.txt"),
        "country_check = { num_of_cities = 1 }\n",
    )
    .expect("dynamic trigger definition");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan triggers");

    let province_id = DocumentId::new("file:///tmp/events/dynamic-trigger-province.txt");
    let province_text =
        "country_event = { trigger = { every_owned_province = { limit = {  } } } }\n";
    host.open_document(province_id.clone(), 1, province_text.to_owned(), None)
        .expect("open province trigger");
    let completion = complete(
        &host.snapshot(),
        &province_id,
        u32::try_from(province_text.find("limit = { ").expect("anchor") + 11).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        !labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("country_check")),
        "country trigger contract must be filtered in province limit: {labels:?}"
    );

    let country_id = DocumentId::new("file:///tmp/events/dynamic-trigger-country.txt");
    let country_text = "country_event = { trigger = {  } }\n";
    host.open_document(country_id.clone(), 1, country_text.to_owned(), None)
        .expect("open country trigger");
    let completion = complete(
        &host.snapshot(),
        &country_id,
        u32::try_from(country_text.find("trigger = { ").expect("anchor") + 12).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"country_check"),
        "country trigger contract offered in country trigger scope: {labels:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn template_contract_report_honors_completion_cancellation() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-contract-cancel-{nonce}"));
    let triggers = root.join("common/scripted_triggers");
    std::fs::create_dir_all(&triggers).expect("trigger directory");
    std::fs::write(
        triggers.join("00_complete.txt"),
        "every_fixture_trigger = { num_of_cities = 1 }\n",
    )
    .expect("dynamic trigger definition");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan triggers");

    // Completion used to replace the request token with a fresh one here. A
    // cancelled completion therefore continued inferring every workspace
    // contract before the outer query could observe cancellation.
    let cancellation = CancellationToken::cancel_after(1);
    assert!(matches!(
        crate::template::contracts::template_contract_report_view(&host.snapshot(), &cancellation),
        Err(Cancelled)
    ));
    assert!(cancellation.is_cancelled());
    std::fs::remove_dir_all(root).expect("cleanup");
}
