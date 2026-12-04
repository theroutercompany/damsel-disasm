//! The bounds types are shared by the Itanium and the Swift readers: one
//! value passes to both without conversion, and the Itanium usage report
//! matches what the call cost.

use damsel_recon_catalog::bounds::{Limits, Stop, Usage};
use damsel_recon_catalog::{itanium, swift_reader};

const FIXTURE: &str = include_str!("data/itanium_names.tsv");

fn fixture_names() -> Vec<&'static str> {
    FIXTURE
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.split_once('\t').expect("fixture row without a tab").0)
        .collect()
}

/// Takes the shared type; both readers' errors must fit it.
fn label(stop: Stop) -> &'static str {
    match stop {
        Stop::Malformed => "malformed",
        Stop::Unsupported => "unsupported",
        Stop::Steps => "steps",
        Stop::Depth => "depth",
        Stop::Output => "output",
    }
}

#[test]
fn one_limits_value_goes_to_both_readers() {
    let limits = Limits {
        steps: 100_000,
        depth: 64,
        output_bytes: 4096,
    };
    let c = itanium::demangle_with("_Z3fooi", &limits);
    let s = swift_reader::read("$s4main3fooyyF", swift_reader::Style::NameOnly, limits);
    assert_eq!(c.as_deref(), Ok("foo(int)"));
    assert!(s.is_ok(), "{s:?}");
    // The re-exported paths are the same types.
    let a: itanium::Limits = limits;
    let b: swift_reader::Limits = a;
    let _: itanium::Stop = Stop::Steps;
    let _: swift_reader::Stop = itanium::Stop::Depth;
    let _: swift_reader::Usage = Usage::default();
    assert_eq!(a, b);
}

#[test]
fn both_readers_errors_fit_the_shared_stop() {
    let tiny = Limits {
        steps: 1,
        depth: 64,
        output_bytes: 4096,
    };
    let c = itanium::demangle_with("_ZN2ns5Klass6methodEi", &tiny).unwrap_err();
    let s = swift_reader::read("$s4main3fooyyF", swift_reader::Style::NameOnly, tiny).unwrap_err();
    assert_eq!(label(c), "steps");
    assert_eq!(label(s), "steps");
    assert_eq!(
        label(itanium::demangle_with("not a name", &tiny).unwrap_err()),
        label(Stop::Malformed)
    );
}

#[test]
fn usage_agrees_with_stats() {
    let limits = itanium::DEFAULT_LIMITS;
    for name in fixture_names() {
        let (r1, usage) = itanium::demangle_with_usage(name, &limits);
        let (r2, stats) = itanium::demangle_with_stats(name, &limits);
        assert_eq!(r1, r2, "{name}");
        assert_eq!(usage.steps, stats.steps, "{name}");
        assert_eq!(
            u64::try_from(usage.output_bytes).unwrap(),
            stats.bytes_written,
            "{name}"
        );
        if let Ok(text) = &r1 {
            assert!(usage.output_bytes >= text.len(), "{name}");
        }
    }
}

#[test]
fn exact_reported_usage_is_a_sufficient_budget() {
    let limits = itanium::DEFAULT_LIMITS;
    let mut ok = 0;
    for name in fixture_names() {
        let (first, usage) = itanium::demangle_with_usage(name, &limits);
        let exact = Limits {
            steps: usage.steps,
            output_bytes: usage.output_bytes,
            ..limits
        };
        let (again, usage2) = itanium::demangle_with_usage(name, &exact);
        if first.is_ok() {
            ok += 1;
            assert_eq!(again, first, "{name}");
            assert_eq!(usage2, usage, "{name}");
        }
    }
    assert!(ok > 100, "only {ok} names read");
}
