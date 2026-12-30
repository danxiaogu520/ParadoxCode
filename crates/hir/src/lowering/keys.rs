use super::scope::template_key_matches;
use super::*;
use rules::ir::PatternPart;

fn reference_match(ir: &RulesIr, parts: &[PatternPart], key: &str) -> bool {
    let folded = key.to_ascii_lowercase();
    let mut cursor = 0;
    for (index, part) in parts.iter().enumerate() {
        match part {
            PatternPart::Text(text) => {
                let literal = ir.strings().resolve(*text).to_ascii_lowercase();
                let Some(offset) = folded[cursor..].find(&literal) else {
                    return false;
                };
                if index == 0 && offset != 0 {
                    return false;
                }
                cursor += offset + literal.len();
            }
            PatternPart::Hole(_) => {
                if index + 1 == parts.len() {
                    cursor = key.len();
                } else if let PatternPart::Text(next) = parts[index + 1] {
                    let literal = ir.strings().resolve(next).to_ascii_lowercase();
                    let Some(offset) = folded[cursor..].find(&literal) else {
                        return false;
                    };
                    cursor += offset;
                }
            }
        }
    }
    cursor == key.len()
}

#[test]
fn borrowed_template_matching_preserves_greedy_ascii_folded_search() {
    let mut ir = (*game::eu4::first_party_ir().unwrap()).clone();
    let hole = ir
        .scopes
        .links
        .iter()
        .flat_map(|link| link.pattern.iter())
        .find_map(|part| {
            if let PatternPart::Hole(matcher) = part {
                Some(*matcher)
            } else {
                None
            }
        })
        .expect("scope template hole");
    let [empty, prefix, suffix, accented, foo, bar] =
        ["", "pre_", "_post", "é", "foo", "bar"].map(|text| ir.strings.intern_verbatim(text));
    let mut patterns = ir
        .scopes
        .links
        .iter()
        .map(|link| link.pattern.to_vec())
        .collect::<Vec<_>>();
    patterns.extend([
        vec![PatternPart::Text(foo)],
        vec![
            PatternPart::Text(prefix),
            PatternPart::Hole(hole),
            PatternPart::Text(suffix),
        ],
        vec![PatternPart::Hole(hole), PatternPart::Text(accented)],
        vec![
            PatternPart::Text(empty),
            PatternPart::Hole(hole),
            PatternPart::Text(empty),
        ],
        vec![PatternPart::Text(foo), PatternPart::Text(bar)],
        vec![
            PatternPart::Hole(hole),
            PatternPart::Text(suffix),
            PatternPart::Hole(hole),
            PatternPart::Text(accented),
        ],
    ]);
    let keys = [
        "",
        "ROOT",
        "root",
        "owner",
        "FRA",
        "foo",
        "FoO",
        "foobar",
        "foo_gap_bar",
        "pre_x_post",
        "PRE_国_POST",
        "pre_é_post_post",
        "xpre_x_post",
        "pre_x_post_tail",
        "é",
        "É",
        "国é",
        "x_posté",
        "x_post_posté",
        "event_target:test",
        "event_target:国",
        "event_target:",
        "var:foo",
        "invalid:name",
    ];
    for parts in &patterns {
        for key in keys {
            assert_eq!(
                template_key_matches(&ir, parts, key),
                reference_match(&ir, parts, key),
                "{parts:?} {key:?}"
            );
        }
    }
}
