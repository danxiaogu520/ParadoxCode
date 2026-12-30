//! Nested scripted effects and byte-accurate argument projection.
use std::collections::{BTreeMap, BTreeSet};
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use hir::template_text::{RenderedTemplate, render_expanded};
use rules::ir::{RulesIr, SymbolFacts, TypeId};
use rules::template::Template;

struct Effects {
    kind: TypeId,
    templates: BTreeMap<String, Arc<Template>>,
}

impl SymbolFacts for Effects {
    fn type_member(&self, ty: TypeId, name: &str) -> bool {
        ty == self.kind && self.templates.contains_key(name)
    }
    fn template(&self, ty: TypeId, name: &str) -> Option<Arc<Template>> {
        if ty != self.kind {
            return None;
        }
        self.templates.get(name).cloned()
    }
}

fn effects(ir: &RulesIr, count: usize, quoted: bool) -> Effects {
    let source = format!(
        "bench_leaf = {{ set_country_flag = $ARG$ }}\nbench_middle = {{ bench_leaf = {{ ARG = $ARG$ }} }}\nbench_outer = {{ {} }}",
        "bench_middle = { ARG = $ARG$ } ".repeat(count)
    );
    let source = if quoted {
        source.replace("$ARG$", "\"$ARG$\"")
    } else {
        source
    };
    let syntax = parser::parse(parser::FileFormat::Script, &source);
    assert!(syntax.errors().is_empty());
    let hir = hir::lower_shared_with_ir(
        Arc::new(syntax),
        &text::LogicalPath::parse("common/scripted_effects/benchmark.txt").unwrap(),
        &rules::RuleSet::from_ir_catalog(ir),
        &ir.game.profile,
        ir,
    );
    let templates = hir
        .dynamic_templates()
        .iter()
        .map(|template| (template.name.clone(), Arc::new(template.clone())))
        .collect();
    Effects {
        kind: ir.type_by_name("scripted_effect").unwrap(),
        templates,
    }
}

fn measure(
    ir: &RulesIr,
    facts: &Effects,
    label: &str,
    value: String,
    quoted: bool,
    repeats: usize,
) {
    let raw = if quoted {
        format!("\"{}\"", parser::encode_quoted_script_text(&value))
    } else {
        value.clone()
    };
    let raw = BTreeMap::from([("ARG".into(), raw)]);
    let bindings = BTreeMap::from([("ARG".into(), value.clone())]);
    let present = BTreeSet::from(["ARG".into()]);
    let schema = hir::template::template_body(ir, facts.kind).unwrap();
    let expand = || -> RenderedTemplate {
        render_expanded::<std::convert::Infallible>(
            ir,
            facts,
            Arc::clone(&facts.templates["bench_outer"]),
            &bindings,
            &raw,
            &present,
            schema,
            hir::ScopeState::initial(hir::ScopeValue::known_single("country")),
            1024 * 1024,
            &mut || Ok(()),
        )
        .unwrap()
    };
    let result = expand();
    assert!(result.coverage.limits.is_empty(), "{:?}", result.coverage);
    assert_eq!(
        result.text.matches("set_country_flag").count(),
        repeats,
        "{label} {:?}",
        result.text.chars().take(220).collect::<String>()
    );
    let supplied = &raw["ARG"];
    let expected = if quoted {
        &supplied[1..supplied.len() - 1]
    } else {
        supplied.as_str()
    };
    let expected_map = parser::decode_quoted_script(supplied).map(|(_, map)| map);
    let mut projected = 0;
    let mut checksum = 0u64;
    for piece in &result.pieces {
        if let Some(map) = &piece.binding_source {
            assert_eq!(map.parameter, "ARG");
            assert_eq!(
                &result.text[piece.range.start() as usize..piece.range.end() as usize],
                expected
            );
            assert_eq!(map.offsets.len(), piece.range.len() as usize + 1);
            assert!(map.offsets.windows(2).all(|w| w[0] <= w[1]));
            for (pos, &offset) in map.offsets.iter().enumerate() {
                let original = expected_map
                    .as_ref()
                    .map_or(pos as u32, |map| map.source_offset(pos as u32 + 1).unwrap());
                assert_eq!(offset, original);
                checksum = checksum.wrapping_add((pos as u64 + 1) * u64::from(offset));
            }
            projected += map.offsets.len();
        }
    }
    assert_eq!(projected, repeats * (expected.len() + 1));
    println!(
        "{label} {} bytes {projected} mapped {checksum} checksum",
        result.text.len()
    );
    let start = Instant::now();
    for _ in 0..8 {
        black_box(expand());
    }
    println!("{label}: {:.3} ms", start.elapsed().as_secs_f64() * 1000.);
}

fn main() {
    let n = std::env::var("PDC_BENCH_TEMPLATE_BYTES")
        .map_or(if cfg!(debug_assertions) { 64 } else { 8192 }, |v| {
            v.parse::<usize>().expect("positive byte count")
        });
    assert!(n > 0);
    let ir = game::eu4::first_party_ir().unwrap();
    const REPEATS: usize = 3;
    let facts = effects(&ir, REPEATS, false);
    measure(&ir, &facts, "short", "test_flag".into(), false, REPEATS);
    measure(&ir, &facts, "bare", "x".repeat(n), false, REPEATS);
    let facts = effects(&ir, REPEATS, true);
    measure(&ir, &facts, "quoted", "x".repeat(n), true, REPEATS);
    measure(
        &ir,
        &facts,
        "escaped",
        "x\"\\字😀".repeat((n / 10).max(1)),
        true,
        REPEATS,
    );
}
