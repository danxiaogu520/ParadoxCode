use std::path::{Path, PathBuf};

fn watch(directory: &Path) {
    println!("cargo:rerun-if-changed={}", directory.display());
    for entry in std::fs::read_dir(directory).expect("rules directory") {
        let path = entry.expect("rule entry").path();
        let metadata = std::fs::symlink_metadata(&path).expect("rule metadata");
        assert!(
            !metadata.file_type().is_symlink(),
            "rules directory must not contain symlinks: {}",
            path.display()
        );
        if metadata.is_dir() {
            watch(&path);
        } else {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn main() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules/eu4");
    watch(&source);
    let ir = rules::bake::compile_arena(&source)
        .expect("first-party rule checks must pass before embedding");
    let profile = &ir.game.profile;
    let install = profile
        .install
        .as_ref()
        .expect("game.json must declare install data");
    let output = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    embed_documentation(&ir, &output);
    std::fs::write(output.join("eu4.ir.hash"), ir.rule_hash().as_bytes())
        .expect("write compiled rule identity");
    std::fs::write(
        output.join("eu4.install.rs"),
        install_declaration(&profile.game_id, install),
    )
    .expect("write installation descriptor");
    let parts = ir.into_embedded_parts().expect("encode built-in arena");
    for (name, bytes) in [
        ("fields", parts.fields),
        ("schemas", parts.schemas),
        ("strings", parts.strings),
        ("catalog", parts.catalog),
    ] {
        std::fs::write(output.join(format!("eu4.ir.{name}.json")), bytes)
            .expect("write compiled arena");
    }
}

/// Compile the translation files against this exact interner. Only the Chinese
/// text goes into the side table. An empty slot falls back to the original.
fn embed_documentation(ir: &rules::ir::RulesIr, output: &Path) {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules/i18n/eu4/zh-CN");
    watch(&directory);
    // Context headings use schema names, not the English prose used as note keys.
    let contexts: std::collections::BTreeMap<String, String> = serde_json::from_slice(
        &std::fs::read(directory.join("contexts.json")).expect("read rule context labels"),
    )
    .expect("decode rule context labels");
    std::fs::write(
        output.join("eu4.zh-CN.contexts.rs"),
        format!("&{:?}", contexts.into_iter().collect::<Vec<_>>()),
    )
    .expect("write sorted rule context labels");
    let mut notes = vec![String::new(); ir.strings().len()];
    for file in std::fs::read_dir(directory.join("docs")).expect("rule translations") {
        let path = file.expect("translation file").path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let bytes = std::fs::read(&path).expect("read translations");
        let pairs: Vec<(String, String)> = serde_json::from_slice(&bytes)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        for (source, translated) in pairs {
            assert!(
                !translated.trim().is_empty() && !translated.contains('\0'),
                "{}: invalid translation for {source:?}",
                path.display()
            );
            // Notes in unused schemas are present in the sources but aren't
            // necessarily interned in the reachable rule graph.
            let Some(symbol) = ir.strings().lookup_verbatim(&source) else {
                continue;
            };
            let slot = &mut notes[symbol.index()];
            assert!(slot.is_empty(), "duplicate rule translation for {source:?}");
            *slot = translated;
        }
    }
    std::fs::write(output.join("eu4.zh-CN.txt"), notes.join("\0"))
        .expect("write rule documentation translations");
}

fn install_declaration(game_id: &str, install: &rules::ProfileInstallSpec) -> String {
    format!(
        "/// Installation recognition facts compiled from game.json.\n\
         pub const INSTALL_DESCRIPTOR: crate::GameInstallDescriptor = crate::GameInstallDescriptor {{\n\
             game_id: {game_id:?},\n\
             display_name: {display_name:?},\n\
             executable_paths: crate::PlatformExecutablePaths {{\n\
                 windows: &{windows:?}, linux: &{linux:?}, macos: &{macos:?},\n\
             }},\n\
             validation_directories: &{directories:?},\n\
             installation_directory_names: &{names:?},\n\
             steam_app_id: {steam_app_id:?},\n\
         }};\n",
        display_name = install.display_name,
        windows = install.executable_paths.windows,
        linux = install.executable_paths.linux,
        macos = install.executable_paths.macos,
        directories = install.validation_directories,
        names = install.installation_directory_names,
        steam_app_id = install.steam_app_id,
    )
}
