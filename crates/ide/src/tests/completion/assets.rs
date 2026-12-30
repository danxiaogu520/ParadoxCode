use super::*;

#[test]
fn localisation_prose_headers_and_keys_stay_quiet() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/localisation/test.yml");
    let text = "l_english:\nfoo_name:0 \"中文正文 [ROOT.Get]\"\nbar:0 \"\"\nfo";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let positions = [
        "l_english:".len(),
        text.find("正文").expect("prose") + "正文".len(),
        text.len(),
    ];
    for position in positions {
        let result = complete(
            &host.snapshot(),
            &id,
            u32::try_from(position).expect("position"),
        );
        assert!(
            result.items.is_empty(),
            "localisation completion must stay empty at byte offset {position}: {:?}",
            result.items
        );
    }
}

#[test]
fn texturefile_value_completes_from_the_workspace_catalog() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-texture-completion-{nonce}"));
    let gfx_dir = root.join("gfx/interface");
    std::fs::create_dir_all(root.join("interface")).expect("interface directory");
    std::fs::create_dir_all(&gfx_dir).expect("gfx directory");
    std::fs::write(gfx_dir.join("health.dds"), b"").expect("texture");
    std::fs::write(gfx_dir.join("shield.dds"), b"").expect("texture");
    std::fs::create_dir_all(root.join("gfx/map")).expect("map directory");
    std::fs::write(root.join("gfx/map/terrain.dds"), b"").expect("texture");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan texture roots");

    let text = "spriteTypes = {\n\tspriteType = {\n\t\tname = \"GFX_test\"\n\t\ttexturefile = \"gfx/interface/h\"\n\t}\n}\n";
    let id = DocumentId::new("file:///interface/test.gfx");
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&root.join("interface/test.gfx"))),
    )
    .expect("open gfx document");
    let position = u32::try_from(text.find("h\"").expect("prefix")).expect("offset");
    let items = complete(&host.snapshot(), &id, position).items;
    let labels = items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"gfx/interface/health.dds"),
        "catalog hit under the typed prefix: {items:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.starts_with("gfx/interface/shield")),
        "sibling catalog entries share the prefix: {items:?}"
    );
    assert!(
        labels.iter().all(|label| !label.starts_with("gfx/map/")),
        "entries outside the typed prefix are filtered: {items:?}"
    );
    let health = items
        .iter()
        .find(|item| item.label == "gfx/interface/health.dds")
        .expect("health completion");
    assert_eq!(health.kind, CompletionKind::Value);
    assert_eq!(health.detail, "texture path");

    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn texturefile_value_browses_catalog_directories() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-texture-browse-{nonce}"));
    std::fs::create_dir_all(root.join("interface")).expect("interface directory");
    std::fs::create_dir_all(root.join("gfx/interface")).expect("gfx directory");
    std::fs::create_dir_all(root.join("gfx/map")).expect("map directory");
    std::fs::write(root.join("gfx/interface/health.dds"), b"").expect("texture");
    std::fs::write(root.join("gfx/map/terrain.dds"), b"").expect("texture");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan texture roots");

    fn open(
        host: &mut AnalysisHost,
        root: &std::path::Path,
        tag: &str,
        text: String,
    ) -> DocumentId {
        let id = DocumentId::new(format!("file:///interface/{tag}.gfx"));
        host.open_document(
            id.clone(),
            1,
            text,
            Some(AbsPath::normalize(
                &root.join(format!("interface/{tag}.gfx")),
            )),
        )
        .expect("open gfx document");
        id
    }

    // An empty prefix lists the top-level directory instead of an alphabetical
    // head of every catalog file.
    let text = "spriteTypes = {\n\tspriteType = {\n\t\ttexturefile = \"\n\t}\n}\n".to_owned();
    let id = open(&mut host, &root, "browse-root", text.clone());
    let position = u32::try_from(text.find("\"\n").expect("empty value")).expect("offset") + 1;
    let result = complete(&host.snapshot(), &id, position);
    let folder = result
        .items
        .iter()
        .find(|item| item.label == "gfx/")
        .expect("top-level directory entry: {result:?}");
    assert_eq!(folder.kind, CompletionKind::Folder);
    assert_eq!(folder.detail, "directory");
    assert_eq!(folder.insert_text, "gfx/");

    // One level in: the subdirectories of gfx/.
    let text = "spriteTypes = {\n\tspriteType = {\n\t\ttexturefile = \"gfx/\n\t}\n}\n".to_owned();
    let id = open(&mut host, &root, "browse-gfx", text.clone());
    let position = u32::try_from(text.find("gfx/\n").expect("gfx prefix")).expect("offset") + 4;
    let result = complete(&host.snapshot(), &id, position);
    let labels = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    for label in ["gfx/interface/", "gfx/map/"] {
        assert!(
            labels.contains(&label),
            "gfx/ must offer `{label}` for drilling: {labels:?}"
        );
    }
    assert!(
        result
            .items
            .iter()
            .all(|item| !item.label.ends_with(".dds")),
        "files in subdirectories stay behind their directory entries: {labels:?}"
    );

    // The final level lists the files of the browsed directory.
    let text = "spriteTypes = {\n\tspriteType = {\n\t\ttexturefile = \"gfx/interface/\n\t}\n}\n"
        .to_owned();
    let id = open(&mut host, &root, "browse-interface", text.clone());
    let position = u32::try_from(text.find("gfx/interface/\n").expect("interface prefix"))
        .expect("offset")
        + 14;
    let result = complete(&host.snapshot(), &id, position);
    let file = result
        .items
        .iter()
        .find(|item| item.label == "gfx/interface/health.dds")
        .expect("file entry: {result:?}");
    assert_eq!(file.kind, CompletionKind::Value);
    assert_eq!(file.detail, "texture path");

    std::fs::remove_dir_all(root).expect("cleanup");
}
