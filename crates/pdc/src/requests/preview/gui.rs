//! GUI metadata from the same effective workspace as the editor. The client
//! chooses a synthetic set of flags and variables. No script effects run.
use super::*;
use std::collections::BTreeSet;

pub(super) fn widget_properties(file: &ParsedFile, body: CstNode<'_>, item: &mut Value) {
    for (key, v, _) in properties(file, body) {
        if let Some(pair) = block(v) {
            if matches!(key.as_str(), "position" | "size") {
                for (axis, num, _) in properties(file, pair) {
                    if matches!(axis.as_str(), "x" | "y" | "width" | "height") {
                        item[&key][axis] = json!(scalar(file, num));
                    }
                }
            }
        } else {
            match key.as_str() {
                "name" | "orientation" | "origo" | "scale" | "maxwidth" | "maxheight"
                | "format" | "frame" | "fullscreen" | "background" | "scripted" | "visible"
                | "horizontal" | "font" | "buttonfont" | "alwaystransparent" => {
                    item[key] = json!(scalar(file, v))
                }
                "text" | "buttontext" => item["text"] = json!(scalar(file, v)),
                "spritetype" | "quadtexturesprite" | "sprite" | "upsprite" => {
                    item["sprite"] = json!(scalar(file, v))
                }
                _ => {}
            }
        }
    }
}

fn field<'a>(file: &'a ParsedFile, body: CstNode<'a>, key: &str) -> Option<&'a str> {
    properties(file, body)
        .find(|(k, value, _)| k == key && block(*value).is_none())
        .map(|(_, v, _)| scalar(file, v))
}

// Conditions are compact prefix expressions. Null is unknown, including in
// negations. Unimplemented predicates must never turn into a definitive "no".
fn condition(file: &ParsedFile, body: CstNode<'_>, op: &str, depth: u8) -> Value {
    if depth > 16 {
        return Value::Null;
    }
    let mut children = vec![json!(op)];
    for (key, v, _) in properties(file, body) {
        let test = if let Some(child) = block(v) {
            match key.as_str() {
                "or" | "and" | "not" => condition(file, child, &key, depth + 1),
                "root" | "from" | "owner" | "country" => condition(file, child, "and", depth + 1),
                "check_variable" | "is_variable_equal" => {
                    let name = field(file, child, "which");
                    let value = field(file, child, "value").and_then(|s| s.parse::<f64>().ok());
                    match (name, value) {
                        (Some(name), Some(n)) if n.is_finite() => json!([key, name, n]),
                        _ => Value::Null,
                    }
                }
                _ => Value::Null,
            }
        } else {
            let value = scalar(file, v);
            match key.as_str() {
                "always" => match value {
                    "yes" => json!(true),
                    "no" => json!(false),
                    _ => Value::Null,
                },
                "tag" if is_tag(value) => json!(["tag", value]),
                "has_building" => json!(["building", value]),
                "is_at_war" if matches!(value, "yes" | "no") => json!(["war", value == "yes"]),
                "has_country_flag" | "has_province_flag" | "has_global_flag" => {
                    json!(["flag", value])
                }
                "has_country_modifier" | "has_province_modifier" => json!(["modifier", value]),
                _ => Value::Null,
            }
        };
        children.push(test);
    }
    if children.len() == 2 && op != "not" {
        children.pop().unwrap_or_default()
    } else {
        Value::Array(children)
    }
}

fn is_tag(s: &str) -> bool {
    s.len() == 3
        && s.as_bytes()[0].is_ascii_uppercase()
        && s.bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

// Match whole identifiers, not fragments of words like "performance".
// Prefer an indexed country. An explicit GUI suffix also works in small
// standalone mods with the vanilla layer disabled.
fn name_tag<'a>(name: &'a str, countries: &HashSet<&str>) -> Option<&'a str> {
    let parts: Vec<_> = name.split(['_', '.', '-', ' ']).collect();
    let mut fallback = None;
    for (i, part) in parts.iter().enumerate() {
        let word = part.strip_suffix("GUI").unwrap_or(part);
        // A gallery of national flags or shields is a shared window.
        if i > 0
            && (parts[i - 1].eq_ignore_ascii_case("shield")
                || parts[i - 1].eq_ignore_ascii_case("flag"))
        {
            continue;
        }
        if !is_tag(word) || matches!(word, "GUI" | "GFX" | "DIP" | "ADM" | "MIL" | "HRE") {
            continue;
        }
        if countries.contains(word) {
            return Some(word);
        }
        if part.ends_with("GUI")
            || parts
                .get(i + 1)
                .is_some_and(|p| p.eq_ignore_ascii_case("gui"))
        {
            fallback = Some(word);
        }
    }
    fallback
}

#[derive(Default)]
struct Rule {
    when: Value,
    frames: Vec<Value>,
    tags: BTreeSet<String>,
}

fn tag_tests(test: &Value, tags: &mut BTreeSet<String>) {
    if let Some(items) = test.as_array() {
        match items.first().and_then(Value::as_str) {
            Some("tag") => {
                if let Some(tag) = items.get(1).and_then(Value::as_str) {
                    tags.insert(tag.to_owned());
                }
            }
            Some("and" | "or") => {
                for child in &items[1..] {
                    tag_tests(child, tags);
                }
            }
            _ => {}
        }
    }
}

fn custom_rules(file: &ParsedFile, rules: &mut HashMap<String, Rule>) {
    for (kind, v, _) in properties(file, file.root()) {
        if !kind.starts_with("custom_") {
            continue;
        }
        let Some(body) = block(v) else { continue };
        let Some(name) = field(file, body, "name") else {
            continue;
        };
        let mut rule = Rule::default();
        for (key, value, _) in properties(file, body) {
            let Some(inner) = block(value) else { continue };
            if key == "potential" {
                rule.when = condition(file, inner, "and", 0);
                tag_tests(&rule.when, &mut rule.tags);
            } else if key == "frame"
                && let Some(number) =
                    field(file, inner, "number").and_then(|s| s.parse::<u32>().ok())
            {
                let predicate = properties(file, inner)
                    .find(|(key, _, _)| key == "trigger")
                    .and_then(|(_, v, _)| block(v))
                    .map_or(json!(true), |b| condition(file, b, "and", 0));
                rule.frames.push(json!([number, predicate]));
            }
        }
        rules.insert(name.to_owned(), rule);
    }
}

fn text_key(node: &Value) -> Option<&str> {
    let text = node["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    text.or_else(|| {
        if node["kind"].as_str()?.contains("text")
            && matches!(node["scripted"].as_str(), Some("yes" | "1"))
        {
            return node["name"].as_str();
        }
        None
    })
}

pub(super) fn localise(ctx: &SnapshotRequestContext, nodes: &mut [Value]) -> Result<(), RpcError> {
    let mut keys = BTreeSet::new();
    for node in nodes.iter() {
        if let Some(key) = text_key(node) {
            keys.insert(key.to_owned());
            if !key.contains([' ', '_']) && key.is_ascii() {
                keys.insert(key.to_ascii_uppercase());
            }
        }
    }
    if keys.is_empty() {
        return Ok(());
    }
    let keys: Vec<_> = keys.iter().map(String::as_str).collect();
    let labels = localisation_values_by_key(&ctx.snapshot, &keys, &ctx.cancellation)
        .map_err(cancelled_error)?;
    for node in nodes {
        let Some(key) = text_key(node) else {
            continue;
        };
        let resolved = labels
            .get(key)
            .or_else(|| labels.get(&key.to_ascii_uppercase()));
        if let Some((_, label)) = resolved {
            node["textKey"] = json!(key);
            node["text"] = json!(label);
        } else if node["text"].as_str().is_some_and(|s| !s.trim().is_empty())
            && key.contains(['_', '.'])
            && !key.contains(' ')
        {
            node["unresolved"] = json!(true);
        }
    }
    Ok(())
}

// Reuse the indexed syntax tree when present. Evicted files retain their
// decoded source, and an editor overlay takes precedence over either.
fn visit_sources(
    ctx: &SnapshotRequestContext,
    folder: &str,
    suffix: &str,
    mut visit: impl FnMut(&str, &str, &ParsedFile),
) -> Result<(), RpcError> {
    let snapshot = &ctx.snapshot;
    let roots: HashSet<_> = snapshot
        .source_roots()
        .iter()
        .filter(|r| r.kind != SourceRootKind::Vanilla)
        .map(|r| r.id)
        .collect();
    let mut files: Vec<_> = snapshot
        .source_files()
        .values()
        .filter(|f| {
            let path = f.logical_path.as_str();
            roots.contains(&f.root_id) && path.starts_with(folder) && path.ends_with(suffix)
        })
        .collect();
    files.sort_by_key(|f| f.logical_path.as_str());
    let overlays: HashMap<_, _> = snapshot
        .documents()
        .values()
        .filter_map(|doc| {
            doc.path()
                .and_then(|p| snapshot.source_file_id_for_path(p))
                .map(|id| (id, doc))
        })
        .collect();
    for f in files {
        ctx.ensure_active()?;
        if !snapshot
            .resolve(&f.logical_path)
            .iter()
            .any(|c| c.active && c.file_id == Some(f.id))
        {
            continue;
        }
        let (text, parsed) = if let Some(doc) = overlays.get(&f.id) {
            (doc.text(), doc.parsed())
        } else if let Some(state) = snapshot.file_state(f.id) {
            (state.source(), state.parsed())
        } else {
            continue;
        };
        if text.len() > MAX_TEXT_DIAGNOSTIC_BYTES {
            continue;
        }
        let temporary;
        let file = match parsed {
            Some(ParsedSource::Text(file)) => file.as_ref(),
            None => {
                temporary = parser::parse(parser::FileFormat::Script, text);
                &temporary
            }
        };
        visit(
            &disk_file_uri(&f.physical_path)?,
            f.logical_path.as_str(),
            file,
        );
    }
    Ok(())
}

fn tags_for(
    name: &str,
    countries: &HashSet<&str>,
    rules: &HashMap<String, Rule>,
) -> BTreeSet<String> {
    if let Some(rule) = rules.get(name)
        && !rule.tags.is_empty()
    {
        return rule.tags.clone();
    }
    name_tag(name, countries)
        .map(str::to_owned)
        .into_iter()
        .collect()
}

fn catalog_tags(
    file: &ParsedFile,
    root: CstNode<'_>,
    countries: &HashSet<&str>,
    rules: &HashMap<String, Rule>,
    tags: &mut BTreeMap<String, usize>,
) {
    for (kind, value, _) in properties(file, root) {
        if (kind.ends_with("type") || matches!(kind.as_str(), "guitypes" | "layout" | "background"))
            && let Some(child) = block(value)
        {
            // Prefer a complete window with many controls to a launcher in
            // another file. Keep every match accessible from the window menu.
            if let Some(name) = field(file, child, "name") {
                for tag in tags_for(name, countries, rules) {
                    *tags.entry(tag).or_default() += if kind.contains("window") { 8 } else { 1 };
                }
            }
            catalog_tags(file, child, countries, rules, tags);
        }
    }
}

pub(super) fn preview(
    ctx: &SnapshotRequestContext,
    uri: &str,
    mut nodes: Vec<Value>,
) -> Result<Value, RpcError> {
    localise(ctx, &mut nodes)?;
    let countries: HashSet<&str> = ctx
        .snapshot
        .index()
        .definitions_for_kind_with_state("country_tag")
        .filter_map(|(def, active)| active.then_some(def.name.as_ref()))
        .collect();
    let mut rules = HashMap::new();
    visit_sources(ctx, "common/custom_gui/", ".txt", |_, _, file| {
        custom_rules(file, &mut rules)
    })?;
    let mut sources = Vec::new();
    let mut all_tags = BTreeSet::new();
    let current = FileUri::parse(uri).and_then(|u| u.to_path()).ok();
    let current_id = current
        .as_deref()
        .and_then(|p| ctx.snapshot.source_file_id_for_path(p));
    visit_sources(ctx, "interface/", ".gui", |source, path, file| {
        if source == uri
            || current_id.is_some()
                && FileUri::parse(source)
                    .and_then(|u| u.to_path())
                    .ok()
                    .and_then(|p| ctx.snapshot.source_file_id_for_path(&p))
                    == current_id
        {
            return;
        }
        let mut weights = BTreeMap::new();
        catalog_tags(file, file.root(), &countries, &rules, &mut weights);
        if !weights.is_empty() {
            let tags: Vec<_> = weights.keys().cloned().collect();
            all_tags.extend(tags.iter().cloned());
            sources.push(json!({"uri":source,"file":path,"tags":tags,"weights":weights}));
        }
    })?;
    for node in &mut nodes {
        let name = node["name"].as_str().unwrap_or_default();
        let tags = tags_for(name, &countries, &rules);
        let rule = rules.get(name);
        if !tags.is_empty() {
            all_tags.extend(tags.iter().cloned());
            node["tags"] = json!(tags);
        }
        if let Some(rule) = rule {
            if !rule.when.is_null() {
                node["when"] = rule.when.clone();
            }
            if !rule.frames.is_empty() {
                node["frames"] = json!(rule.frames);
            }
        }
    }
    let keys: Vec<_> = all_tags.iter().map(String::as_str).collect();
    let names = localisation_values_by_key(&ctx.snapshot, &keys, &ctx.cancellation)
        .map_err(cancelled_error)?
        .into_iter()
        .map(|(k, (_, v))| (k, v))
        .collect::<BTreeMap<_, _>>();
    Ok(json!({"nodes":nodes,"sources":sources,"countries":names}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_require_full_identifiers_and_skip_flag_galleries() {
        let countries = HashSet::from(["FRA", "BOH", "IR1"]);
        assert_eq!(name_tag("custom_BOH_tarot", &countries), Some("BOH"));
        assert_eq!(name_tag("IR1_building", &countries), Some("IR1"));
        assert_eq!(name_tag("FRACTION_panel", &countries), None);
        assert_eq!(name_tag("shared_shield_FRA", &countries), None);
        assert_eq!(name_tag("AAA_GUI_window", &countries), Some("AAA"));
        assert_eq!(name_tag("gfx_FRA", &HashSet::new()), None);
    }

    #[test]
    fn scripted_tags_win_and_preserve_exclusions_and_frame_conditions() {
        let rules_file = parser::parse(
            parser::FileFormat::Script,
            r#"
            custom_icon = {
                name = FRA_panel
                potential = {
                    OR = { tag = BOH tag = IR1 }
                    NOT = { tag = ENG }
                    has_building = temple
                    unknown_trigger = yes
                }
                frame = { number = 2 trigger = { check_variable = { which = page value = 2 } } }
            }"#,
        );
        let mut rules = HashMap::new();
        custom_rules(&rules_file, &mut rules);
        let rule = &rules["FRA_panel"];
        assert_eq!(
            rule.when,
            json!([
                "and",
                ["or", ["tag", "BOH"], ["tag", "IR1"]],
                ["not", ["tag", "ENG"]],
                ["building", "temple"],
                null
            ])
        );
        assert_eq!(
            rule.frames,
            vec![json!([2, ["check_variable", "page", 2.0]])]
        );
        let gui = parser::parse(
            parser::FileFormat::Script,
            "guiTypes = { windowType = { name = FRA_panel iconType = { name = FRA_icon } } }",
        );
        let mut weights = BTreeMap::new();
        catalog_tags(
            &gui,
            gui.root(),
            &HashSet::from(["FRA"]),
            &rules,
            &mut weights,
        );
        assert_eq!(weights["BOH"], 8);
        assert_eq!(weights["IR1"], 8);
        assert_eq!(weights["FRA"], 1);
        assert!(!weights.contains_key("ENG"));
    }

    #[test]
    fn text_keys_for_buttons_and_scripted_labels() {
        let nodes = outline(
            r#"guiTypes = {
            guiButtonType = { buttonText = new_label }
            instantTextBoxType = { name = dynamic_label scripted = yes text = "" }
            instantTextBoxType = { name = placeholder text = "" }
        }"#,
            PreviewKind::Gui,
        );
        assert_eq!(text_key(&nodes[0]), Some("new_label"));
        assert_eq!(text_key(&nodes[1]), Some("dynamic_label"));
        assert_eq!(text_key(&nodes[2]), None);
    }
}
