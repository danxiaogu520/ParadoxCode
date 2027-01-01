//! End-to-end locale selection through the same initialize request VS Code sends.
use super::*;
use serde_json::{Value, json};
use std::io::Cursor;
use text::UiLanguage;

#[test]
fn language_tags_select_chinese_only_for_zh() {
    for tag in ["zh", "zh-cn", "zh-Hans", "ZH_TW", "zh-Hant-HK"] {
        assert_eq!(
            crate::initialize::ui_language(Some(tag)),
            UiLanguage::Chinese
        );
    }
    for tag in [
        None,
        Some(""),
        Some("en-US"),
        Some("de"),
        Some("zhang"),
        Some("en-zh"),
    ] {
        assert_eq!(crate::initialize::ui_language(tag), UiLanguage::English);
    }
}

fn session(locale: Option<&str>) -> (Value, Value) {
    let root = tempfile::tempdir().unwrap();
    let root_uri = canonical_uri(root.path());
    let uri = format!("{root_uri}/localisation/inline_l_english.yml");
    let line = " test:0 \"🃏中文[Root.Monarch.GetNmae]\"";
    let start = line.split_once("GetNmae").unwrap().0.encode_utf16().count();
    let range = json!({"start":{"line":1,"character":start},"end":{"line":1,"character":start+7}});
    let mut init = json!({"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{"window":{"workDoneProgress":true}},
        "initializationOptions":{"preferredLocalisationLanguages":["french"]}});
    if let Some(tag) = locale {
        init["locale"] = json!(tag);
    }
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":init}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/textDiagnostics","params":{"files":[
            {"path":"events/invalid.txt","text":"country_event = { id = ir.1 is_triggered_only = maybe mystery = yes }"},
            {"path":"events/broken.txt","text":"country_event = { id = broken.1"},
            {"path":"missions/invalid.txt","text":"my_series = { slot = 1 my_mission = { required_missions = { missing_mission } } }"}
        ]}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"localisation","version":1,"text":format!("l_english:\r\n{line}\r\n")}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"textDocument/codeAction","params":{"textDocument":{"uri":uri},"range":range,"context":{"diagnostics":[]}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":start-3}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":start+3}}}),
        json!({"jsonrpc":"2.0","id":7,"method":"pdc/ruleSearch","params":{"key":"add_prestige","limit":2}}),
        json!({"jsonrpc":"2.0","id":6,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).unwrap();
    server
        .run_transport(Cursor::new(input), &mut output)
        .unwrap();
    assert_eq!(server.snapshot().localisation_preview_language(), "french");
    let responses = decode_frames(&output);
    let result = |id| responses.iter().find(|r| r["id"] == id).unwrap()["result"].clone();
    let lang = crate::initialize::ui_language(locale);
    let rules = result(7);
    assert!(
        rules["rules"].as_array().unwrap().iter().any(|rule| {
            rule["key"] == "add_prestige"
                && rule["documentation"]
                    .as_str()
                    .unwrap()
                    .contains(lang.pick("Adds prestige", "增加当前作用域的威望"))
        }),
        "{rules}"
    );
    assert!(responses.iter().any(|r| r["method"] == "$/progress"
        && r["params"]["value"]["message"] == lang.pick("Starting pdc…", "正在启动 pdc…")));
    let hover = &result(4)["contents"]["value"];
    assert!(
        hover
            .as_str()
            .unwrap()
            .contains(lang.pick("Ruler of the selected country.", "所选国家的统治者。")),
        "{hover}"
    );
    assert!(
        hover
            .as_str()
            .unwrap()
            .contains(lang.pick("Scope `Monarch`", "作用域 `Monarch`")),
        "{hover}"
    );
    let completion = result(5);
    let item = completion["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "GetName")
        .unwrap();
    assert!(
        item["documentation"].as_str().unwrap().contains(lang.pick(
            "For a monarch this is the given name.",
            "对于君主，此命令只显示名字。"
        )),
        "{item}"
    );
    assert!(
        item["detail"]
            .as_str()
            .unwrap()
            .contains(lang.pick("Text command", "文本命令")),
        "{item}"
    );
    assert_eq!(item["textEdit"], json!({"range":range,"newText":"GetName"}));
    let action = result(3)[0].clone();
    assert_eq!(
        action["edit"]["changes"][&uri][0],
        json!({"range":range,"newText":"GetName"})
    );
    (result(2), action)
}

#[test]
fn chinese_diagnostics_and_actions_preserve_protocol_and_script_data() {
    let (mut zh, zh_action) = session(Some("zh-cn"));
    let (en, en_action) = session(None);
    assert_eq!(en, session(Some("fr-FR")).0);
    assert!(en.to_string().contains("unknown key `mystery`"));
    assert!(zh.to_string().contains("未知的键 `mystery`"), "{zh}");
    assert!(
        zh.to_string()
            .contains("`is_triggered_only` 的值 `maybe` 无效\\n应为：yes 或 no"),
        "{zh}"
    );
    assert!(zh.to_string().contains("脚本块缺少 `}`"));
    assert!(
        zh.to_string().contains("前置任务 `missing_mission` 不存在"),
        "{zh}"
    );
    assert_eq!(zh_action["title"], "替换为 `GetName`");
    assert_eq!(en_action["title"], "Replace with `GetName`");
    assert!(
        zh_action["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("未知的本地化命令 `GetNmae`")
    );
    assert_eq!(
        zh_action["diagnostics"][0]["data"]["fixes"][0]["title"],
        zh_action["title"]
    );
    for (index, file) in zh.as_array_mut().unwrap().iter_mut().enumerate() {
        for (slot, diag) in file["diagnostics"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            let english = &en[index]["diagnostics"][slot];
            diag["message"] = english["message"].clone();
            // Only presentation fields may differ. Compare every edit and its range.
            if let Some(fixes) = diag
                .get_mut("data")
                .and_then(|data| data.get_mut("fixes"))
                .and_then(Value::as_array_mut)
            {
                for (i, fix) in fixes.iter_mut().enumerate() {
                    assert!(!fix["title"].as_str().unwrap().is_empty());
                    fix["title"] = english["data"]["fixes"][i]["title"].clone();
                }
            }
            if let Some(related) = diag
                .get_mut("relatedInformation")
                .and_then(Value::as_array_mut)
            {
                for (i, site) in related.iter_mut().enumerate() {
                    site["message"] = english["relatedInformation"][i]["message"].clone();
                }
            }
        }
    }
    assert_eq!(zh, en);
}

#[test]
fn same_cached_syntax_can_be_rendered_in_both_languages() {
    let source = "sample_key =";
    let parsed = parser::parse(parser::FileFormat::Script, source);
    let cached = parser::ParsedFile::from_cache_data(parsed.cache_data(), source);
    let error = &cached.errors()[0];
    assert_eq!(
        error.localized_message(UiLanguage::Chinese),
        "`sample_key` 缺少值"
    );
    assert_eq!(
        error.localized_message(UiLanguage::English),
        "`sample_key` is missing a value"
    );
}

#[test]
fn existing_snapshots_keep_their_own_language() {
    let mut host = first_party_host();
    let en = host.snapshot();
    host.set_ui_language(UiLanguage::Chinese);
    let zh = host.snapshot();
    let path = text::LogicalPath::parse("events/test.txt").unwrap();
    let messages = |snapshot: &engine::AnalysisSnapshot| {
        ide::text_diagnostics_with_cancellation(
            snapshot,
            &path,
            "country_event = { id = x.1 trigger = { always = maybe } }",
            &CancellationToken::new(),
        )
        .unwrap()
        .into_iter()
        .find(|d| d.code == ide::DiagnosticCode::InvalidBoolean)
        .unwrap()
        .message
    };
    assert_eq!(messages(&zh), "`always` 的值 `maybe` 无效");
    assert_eq!(messages(&en), "invalid value `maybe` for `always`");
    assert_eq!(messages(&zh), "`always` 的值 `maybe` 无效");
}
