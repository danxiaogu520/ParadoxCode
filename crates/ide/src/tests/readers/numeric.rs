//! Storage and precision checks from the scalar readers used in scripts.
use super::*;
use crate::Severity;

#[test]
fn thousandths_truncate_digits_and_keep_the_sign_only_for_nonzero_values() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let script = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        trigger = {
            prestige = 0.0009 prestige = ROOT treasury = 1e3
            average_autonomy = 30.5000 army_professionalism = 0.12345
        }
        immediate = {
            add_reform_desire = 0.0025 add_prestige = -0.0009
            add_treasury = -1.02599 add_prestige = 1.125000
            add_sailors = 0.9991 add_sailors = 20000
            add_army_professionalism = 0.12345
        }
    }
    province_event = {
        id = 2 hidden = yes is_triggered_only = yes
        trigger = { base_tax = 0.0019 current_institution_growth = 2.5678 }
    }";
    let id = open(&mut host, "events/fixed.txt", script);
    let ds = diagnostics(&host.snapshot(), &id);
    let expected = [
        ("0.0009", "reads `0`"),
        ("1e3", "exponent notation"),
        ("0.0025", "reads `0.002`"),
        ("-0.0009", "reads `0`"),
        ("-1.02599", "reads `-1.025`"),
        ("0.9991", "reads `0.999`"),
        ("0.0019", "reads `0.001`"),
        ("2.5678", "reads `2.567`"),
    ];
    assert_eq!(ds.len(), expected.len(), "{ds:?}");
    for (d, (token, message)) in ds.iter().zip(expected) {
        assert_eq!(d.code, DiagnosticCode::InvalidValue);
        assert_eq!(d.severity, Severity::Warning);
        assert_eq!(
            &script[d.range.start() as usize..d.range.end() as usize],
            token
        );
        assert!(d.message.contains(message), "{d:?}");
    }
}

#[test]
fn auto_radix_applies_to_the_integer_part_of_selected_readers_only() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let script = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        trigger = {
            treasury = .5 prestige = -010.125 adm_power = 010
            treasury = 007.089 prestige = 0.008 prestige = ROOT
        }
        immediate = {
            add_treasury = 08.01 add_sailors = 012 add_prestige = -.25
            add_treasury = 0.01 add_adm_power = 010 add_prestige = +0.5
        }
    }
    province_event = {
        id = 2 hidden = yes is_triggered_only = yes
        trigger = { development = 010 current_institution_growth = 010.125 }
    }";
    let id = open(&mut host, "events/radix.txt", script);
    let ds = diagnostics(&host.snapshot(), &id);
    let expected = [
        (".5", "integer part"),
        ("-010.125", "`010` as `8`"),
        ("08.01", "`08` as `0`"),
        ("012", "`012` as `10`"),
        ("-.25", "integer part"),
        ("010", "`010` as `8`"),
    ];
    assert_eq!(ds.len(), expected.len(), "{ds:?}");
    for (d, (token, message)) in ds.iter().zip(expected) {
        assert_eq!(d.severity, Severity::Warning);
        assert_eq!(
            &script[d.range.start() as usize..d.range.end() as usize],
            token
        );
        assert!(d.message.contains(message), "{d:?}");
    }
}

#[test]
fn signed_storage_bounds_depend_on_the_reader_even_for_integer_inputs() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let script = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        trigger = {
            treasury = -2147483.648 treasury = 2147483.647 treasury = 2147483.648
            adm_power = 2147483647 adm_power = 2147483648
            adm_power = -2147483648 adm_power = -2147483649
            adm_power_cost = 2147483 adm_power_cost = 2147484
            army_size = ROOT army_size = -2147483 army_size = -2147484
            years_since_dismantle_revolution = 245146
            years_since_dismantle_revolution = 245147
        }
        immediate = {
            add_treasury = -2147483.649 add_treasury = -2147483.648
            add_adm_power = -2147483 add_adm_power = -2147484
            add_sailors = -2147483 add_sailors = -2147484
        }
    }
    province_event = {
        id = 2 hidden = yes is_triggered_only = yes
        trigger = {
            development = 2147483 development = 2147484
            native_size = 2147483 native_size = 2147484
        }
    }";
    let id = open(&mut host, "events/bounds.txt", script);
    let ds = diagnostics(&host.snapshot(), &id);
    let rejected = ds
        .iter()
        .map(|d| {
            assert_eq!(d.code, DiagnosticCode::InvalidValue);
            assert_eq!(d.severity, Severity::Error);
            &script[d.range.start() as usize..d.range.end() as usize]
        })
        .collect::<Vec<_>>();
    assert_eq!(
        rejected,
        [
            "2147483.648",
            "2147483648",
            "-2147483649",
            "2147484",
            "-2147484",
            "245147",
            "-2147483.649",
            "-2147484",
            "-2147484",
            "2147484",
            "2147484"
        ]
    );
}

#[test]
fn literal_precision_is_checked_once_and_bound_precision_points_to_the_argument() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let definition = open(
        &mut host,
        "common/scripted_effects/fixed.txt",
        "probe = {
            add_reform_desire = 0.0025
            ; ignored = $UNUSED$
            ! [[BAD] ignored = $GHOST$ ]
            [[!EXTRA] add_treasury = 4 ]
            add_prestige = $AMOUNT$
        }",
    );
    let script = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            probe = { AMOUNT = 0.1239 }
            probe = { AMOUNT = 0.125 }
        }
    }";
    let call = open(&mut host, "events/probe.txt", script);
    let direct = diagnostics(&host.snapshot(), &definition);
    assert_eq!(direct.len(), 1, "{direct:?}");
    assert!(direct[0].message.contains("reads `0.002`"));
    let ds = diagnostics(&host.snapshot(), &call);
    assert_eq!(ds.len(), 1, "{ds:?}");
    let d = &ds[0];
    assert!(d.message.contains("reads `0.123`"), "{d:?}");
    assert_eq!(
        &script[d.range.start() as usize..d.range.end() as usize],
        "0.1239"
    );
}
