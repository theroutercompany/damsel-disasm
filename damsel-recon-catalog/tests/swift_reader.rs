//! The bounded Swift name reader (`swift_reader`) gives the text the Swift
//! project's own demangler gives, or no reading.
//!
//! * The corpus table holds names with the readings that the Swift demangler
//!   made in both styles (`tests/data/swift_reader_corpus.tsv`).
//! * The mutation test feeds the reader changed names on a 256 KB thread stack.
//! * The stop tests show each way a reading ends without text.

use damsel_recon_catalog::swift_reader::{
    DEFAULT_LIMITS, Limits, MAX_MANGLED_BYTES, Stop, Style, Usage, read, read_both,
    read_both_with_usage, read_with_usage,
};

const CORPUS: &str = include_str!("data/swift_reader_corpus.tsv");

/// The stack of the thread the reader must run on.
const SMALL_STACK: usize = 256 * 1024;

struct Row<'a> {
    mangled: &'a str,
    short: &'a str,
    full: &'a str,
}

fn rows() -> Vec<Row<'static>> {
    CORPUS
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .map(|line| {
            let mut columns = line.split('\t');
            Row {
                mangled: columns.next().unwrap_or(""),
                short: columns.next().unwrap_or(""),
                full: columns.next().unwrap_or(""),
            }
        })
        .collect()
}

/// A name the Swift demangler reads gives its text. A name it does not read
/// (an empty reading) gives no text, or the name back.
fn agrees(mangled: &str, style: Style, expected: &str) -> Result<(), String> {
    let reading = read(mangled, style, DEFAULT_LIMITS);
    if expected.is_empty() {
        return match reading {
            Err(_) => Ok(()),
            Ok(text) if text == mangled => Ok(()),
            Ok(text) => Err(format!(
                "{mangled} {style:?}: read `{text}`, Swift gives no reading"
            )),
        };
    }
    match reading {
        Ok(text) if text == expected => Ok(()),
        Ok(text) => Err(format!(
            "{mangled} {style:?}\n  reader: {text}\n  swift:  {expected}"
        )),
        Err(stop) => Err(format!(
            "{mangled} {style:?}: {stop:?}, Swift reads `{expected}`"
        )),
    }
}

#[test]
fn corpus_matches_the_swift_demangler() {
    let rows = rows();
    assert!(
        rows.len() > 5000,
        "the corpus is cut short: {} rows",
        rows.len()
    );
    let mut failures = Vec::new();
    let mut read_rows = 0usize;
    for row in &rows {
        for (style, expected) in [(Style::NameOnly, row.short), (Style::Complete, row.full)] {
            if let Err(message) = agrees(row.mangled, style, expected) {
                failures.push(message);
            }
            if !expected.is_empty() {
                read_rows += 1;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} readings differ, first ones:\n{}",
        failures.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        read_rows > 9000,
        "too few readings in the corpus: {read_rows}"
    );
}

#[test]
fn corpus_agrees_on_a_small_stack() {
    let handle = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(|| {
            for row in rows() {
                assert_eq!(agrees(row.mangled, Style::NameOnly, row.short), Ok(()));
                assert_eq!(agrees(row.mangled, Style::Complete, row.full), Ok(()));
            }
        })
        .expect("thread");
    handle.join().expect("the corpus reads on a 256 KB stack");
}

#[test]
fn the_name_cap_is_one_number() {
    assert_eq!(
        damsel_recon_catalog::swift::MAX_MANGLED_BYTES,
        MAX_MANGLED_BYTES
    );
    assert_eq!(MAX_MANGLED_BYTES, 4096);
    assert_eq!(damsel_recon_catalog::swift::VERSION, 2);
    let long = format!("$s4main3foo{}yF", "A".repeat(MAX_MANGLED_BYTES));
    assert_eq!(damsel_recon_catalog::swift::demangle(&long), None);
}

#[test]
fn read_both_gives_the_two_styles() {
    let (short, full) = read_both("$s4main3fooSiyF", DEFAULT_LIMITS).expect("a plain function");
    assert_eq!(short, "foo");
    assert_eq!(full, "main.foo() -> Swift.Int");
    assert_eq!(
        read("$s4main3fooSiyF", Style::NameOnly, DEFAULT_LIMITS),
        Ok(short)
    );
    assert_eq!(
        read("$s4main3fooSiyF", Style::Complete, DEFAULT_LIMITS),
        Ok(full)
    );
}

// ---- the ways a reading stops --------------------------------------------

#[test]
fn stop_malformed() {
    // Not a Swift mangling.
    assert_eq!(
        read("hello", Style::Complete, DEFAULT_LIMITS),
        Err(Stop::Malformed)
    );
    assert_eq!(
        read("", Style::Complete, DEFAULT_LIMITS),
        Err(Stop::Malformed)
    );
    assert_eq!(
        read("$s", Style::Complete, DEFAULT_LIMITS),
        Err(Stop::Malformed)
    );
    // A mangling cut short, and one with an operator that does not exist.
    assert_eq!(
        read("$s4mai", Style::Complete, DEFAULT_LIMITS),
        Err(Stop::Malformed)
    );
    assert_eq!(
        read("$s4main3fooSiyF!", Style::Complete, DEFAULT_LIMITS),
        Err(Stop::Malformed)
    );
    // A name over the input cap is not read, whatever it holds.
    let long = format!("$s4main3foo{}yF", "A".repeat(MAX_MANGLED_BYTES));
    assert!(long.len() > MAX_MANGLED_BYTES);
    assert_eq!(
        read(&long, Style::NameOnly, DEFAULT_LIMITS),
        Err(Stop::Malformed)
    );
}

#[test]
fn stop_unsupported() {
    // The function named in this specialization is spelled in the old `_T0`
    // mangling, which this reader does not carry. The Swift demangler reads
    // it, so the reader gives no reading and does not guess.
    let name = "$s4main3foo6_T0yyFTf4pf_n";
    assert_eq!(
        read(name, Style::Complete, DEFAULT_LIMITS),
        Err(Stop::Unsupported)
    );
}

#[test]
fn stop_steps() {
    let name = "$s4main3BarV3fooyyF3bazL_yyFTf4n_n";
    assert!(read(name, Style::Complete, DEFAULT_LIMITS).is_ok());
    let tight = Limits {
        steps: 12,
        ..DEFAULT_LIMITS
    };
    assert_eq!(read(name, Style::Complete, tight), Err(Stop::Steps));
    let none = Limits {
        steps: 0,
        ..DEFAULT_LIMITS
    };
    assert_eq!(read(name, Style::NameOnly, none), Err(Stop::Steps));
}

#[test]
fn stop_depth() {
    // Optional of optional of ... : each level nests in the parser and the printer.
    let nested = format!("$s4main1fSi{}yF", "Sg".repeat(200));
    assert_eq!(
        read(&nested, Style::Complete, DEFAULT_LIMITS),
        Err(Stop::Depth)
    );
    let shallow = Limits {
        depth: 3,
        ..DEFAULT_LIMITS
    };
    assert_eq!(
        read("$s4main3fooSiyF", Style::Complete, shallow),
        Err(Stop::Depth)
    );
}

#[test]
fn stop_output() {
    let small = Limits {
        output_bytes: 8,
        ..DEFAULT_LIMITS
    };
    assert_eq!(
        read("$s4main3fooSiyF", Style::Complete, small),
        Err(Stop::Output)
    );
    // A reading as long as the cap is refused, as the old fixed buffer refused it.
    let text = read("$s4main3fooSiyF", Style::Complete, DEFAULT_LIMITS).expect("read");
    let exact = Limits {
        output_bytes: text.len(),
        ..DEFAULT_LIMITS
    };
    assert_eq!(
        read("$s4main3fooSiyF", Style::Complete, exact),
        Err(Stop::Output)
    );
    let roomy = Limits {
        output_bytes: text.len() + 1,
        ..DEFAULT_LIMITS
    };
    assert_eq!(read("$s4main3fooSiyF", Style::Complete, roomy), Ok(text));
}

// ---- the work a reading used -----------------------------------------------

/// Ordinary names of several shapes: a function, a variable, a witness, a
/// specialization, a conformance.
const USAGE_NAMES: [&str; 5] = [
    "$s4main3fooSiyF",
    "$s4main3FooV1xSivpWvi",
    "$s4main3BarV3fooyyF3bazL_yyFTf4n_n",
    "$s4Qain3fooyyAA1P_AA1xCmYc",
    "$s4tain3FooAAP1TOTOyQo2MmyQo2MQ",
];

#[test]
fn one_step_budget_covers_the_parse_and_both_prints() {
    for name in USAGE_NAMES {
        let (reading, usage) = read_both_with_usage(name, DEFAULT_LIMITS);
        assert!(reading.is_ok(), "{name} reads");
        let n = usage.steps;
        assert!(n > 0, "{name} reports its steps");
        let exact = Limits {
            steps: n,
            ..DEFAULT_LIMITS
        };
        assert_eq!(read_both(name, exact), reading, "{name} with N steps");
        assert_eq!(read_both_with_usage(name, exact).1.steps, n);
        let short = Limits {
            steps: n - 1,
            ..DEFAULT_LIMITS
        };
        assert_eq!(
            read_both(name, short),
            Err(Stop::Steps),
            "{name} with N - 1 steps"
        );
    }
}

#[test]
fn one_step_budget_covers_a_single_style_too() {
    for name in USAGE_NAMES {
        for style in [Style::NameOnly, Style::Complete] {
            let (reading, usage) = read_with_usage(name, style, DEFAULT_LIMITS);
            assert!(reading.is_ok());
            assert!(usage.steps > 0);
            let exact = Limits {
                steps: usage.steps,
                ..DEFAULT_LIMITS
            };
            assert_eq!(read(name, style, exact), reading);
            let short = Limits {
                steps: usage.steps - 1,
                ..DEFAULT_LIMITS
            };
            assert_eq!(read(name, style, short), Err(Stop::Steps));
        }
    }
}

#[test]
fn a_stop_reports_the_work_done_before_it() {
    // Steps: the whole budget was spent.
    let name = "$s4main3BarV3fooyyF3bazL_yyFTf4n_n";
    let tight = Limits {
        steps: 12,
        ..DEFAULT_LIMITS
    };
    let (reading, usage) = read_with_usage(name, Style::Complete, tight);
    assert_eq!(reading, Err(Stop::Steps));
    assert_eq!(usage.steps, 12);
    let (reading, usage) = read_both_with_usage(name, tight);
    assert_eq!(reading, Err(Stop::Steps));
    assert_eq!(usage.steps, 12);

    // Steps in the second phase: the parse and the first print are counted.
    let (_, whole) = read_both_with_usage("$s4main3fooSiyF", DEFAULT_LIMITS);
    let (_, short_only) = read_with_usage("$s4main3fooSiyF", Style::NameOnly, DEFAULT_LIMITS);
    assert!(short_only.steps < whole.steps);
    let between = Limits {
        steps: whole.steps - 1,
        ..DEFAULT_LIMITS
    };
    let (reading, usage) = read_both_with_usage("$s4main3fooSiyF", between);
    assert_eq!(reading, Err(Stop::Steps));
    assert_eq!(usage.steps, between.steps);
    assert!(usage.output_bytes > 0, "the short text was written");

    // Output: some text was written, less than the cap.
    let small = Limits {
        output_bytes: 8,
        ..DEFAULT_LIMITS
    };
    let (reading, usage) = read_with_usage("$s4main3fooSiyF", Style::Complete, small);
    assert_eq!(reading, Err(Stop::Output));
    assert!(usage.steps > 0);
    assert!(usage.output_bytes > 0 && usage.output_bytes < 8);

    // Malformed after some parsing.
    for name in ["$s4mai", "$s4main3fooSiyF!"] {
        let (reading, usage) = read_with_usage(name, Style::Complete, DEFAULT_LIMITS);
        assert_eq!(reading, Err(Stop::Malformed), "{name}");
        assert!(usage.steps > 0, "{name} did some work");
        assert_eq!(usage.output_bytes, 0, "{name} wrote nothing");
    }

    // Depth.
    let nested = format!("$s4main1fSi{}yF", "Sg".repeat(200));
    let (reading, usage) = read_both_with_usage(&nested, DEFAULT_LIMITS);
    assert_eq!(reading, Err(Stop::Depth));
    assert!(usage.steps > 0);
}

#[test]
fn a_name_refused_before_any_work_reports_no_usage() {
    let long = format!("$s4main3foo{}yF", "A".repeat(MAX_MANGLED_BYTES));
    let (reading, usage) = read_both_with_usage(&long, DEFAULT_LIMITS);
    assert_eq!(reading, Err(Stop::Malformed));
    assert_eq!(usage, Usage::default());
    let (reading, usage) = read_with_usage(&long, Style::NameOnly, DEFAULT_LIMITS);
    assert_eq!(reading, Err(Stop::Malformed));
    assert_eq!(usage, Usage::default());
}

#[test]
fn the_short_form_never_costs_more_than_both() {
    for name in USAGE_NAMES {
        let (_, short) = read_with_usage(name, Style::NameOnly, DEFAULT_LIMITS);
        let (_, full) = read_with_usage(name, Style::Complete, DEFAULT_LIMITS);
        let (_, both) = read_both_with_usage(name, DEFAULT_LIMITS);
        assert!(short.steps > 0, "{name}");
        assert!(short.steps <= both.steps, "{name}");
        assert!(full.steps <= both.steps, "{name}");
    }
}

#[test]
fn output_bytes_are_the_length_of_the_texts() {
    for name in USAGE_NAMES {
        for style in [Style::NameOnly, Style::Complete] {
            let (reading, usage) = read_with_usage(name, style, DEFAULT_LIMITS);
            assert_eq!(usage.output_bytes, reading.expect("read").len(), "{name}");
        }
        let (reading, usage) = read_both_with_usage(name, DEFAULT_LIMITS);
        let (short, full) = reading.expect("read");
        assert_eq!(usage.output_bytes, short.len() + full.len(), "{name}");
    }
}

#[test]
fn the_plain_calls_equal_the_calls_with_usage_over_the_corpus() {
    for row in rows() {
        assert_eq!(
            read_both(row.mangled, DEFAULT_LIMITS),
            read_both_with_usage(row.mangled, DEFAULT_LIMITS).0,
            "{}",
            row.mangled
        );
        for style in [Style::NameOnly, Style::Complete] {
            assert_eq!(
                read(row.mangled, style, DEFAULT_LIMITS),
                read_with_usage(row.mangled, style, DEFAULT_LIMITS).0,
                "{}",
                row.mangled
            );
        }
        let (_, usage) = read_both_with_usage(row.mangled, DEFAULT_LIMITS);
        assert!(usage.steps > 0, "{}", row.mangled);
    }
}

// ---- meaning: names where the Swift demangler's text is known to be wrong ----

#[test]
fn a_private_init_keeps_its_discriminator() {
    // `init` of a class with a private discriminator: the Swift demangler
    // prints `(in _PRIV_).` before `init`.
    let name = "$s4main4TestC1xACSi_tc6_PRIV_Llfc";
    assert_eq!(
        read(name, Style::NameOnly, DEFAULT_LIMITS),
        Ok("Test.init".to_owned())
    );
    assert_eq!(
        read(name, Style::Complete, DEFAULT_LIMITS),
        Ok("main.Test.(in _PRIV_).init(x: Swift.Int) -> main.Test".to_owned())
    );
    // The caller of the reader sees it too.
    let named = damsel_recon_catalog::swift::demangle(name).expect("a name");
    assert_eq!(
        named.display,
        "main.Test.(in _PRIV_).init(x: Swift.Int) -> main.Test"
    );
    // The same classification as when the C++ demangler read the name.
    assert!(named.is_thunk);
}

/// Effects next to a sending result: the Swift demangler this reader was
/// ported from checks the function-type annotations in another order than the
/// one its parser adds them in, and prints the type without the effects. The
/// reader walks them in the parser's order and prints the effects.
#[test]
fn effects_next_to_a_sending_result_are_printed() {
    let cases = [
        (
            "$s6Review1fyySiyYaKYTXEF",
            "Review.f(() async throws -> sending Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyYaYTXEF",
            "Review.f(() async -> sending Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyKYTXEF",
            "Review.f(() throws -> sending Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyYbYTXEF",
            "Review.f(@Sendable () -> sending Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyYaYbKYTXEF",
            "Review.f(@Sendable () async throws -> sending Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyYTXEF",
            "Review.f(() -> sending Swift.Int) -> ()",
        ),
        // The three names with isolation and a sending result are in the
        // order the ported parser reads (sending result first). Current
        // Swift writes the isolation first; that order is not read yet.
        (
            "$s6Review1fyySiyYTScMYcXEF",
            "Review.f(@Swift.MainActor () -> sending Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyYaYTScMYcXEF",
            "Review.f(@Swift.MainActor () async -> sending Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyYaYTYAXEF",
            "Review.f(@isolated(any) () async -> sending Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyYaKXEF",
            "Review.f(() async throws -> Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyYaXEF",
            "Review.f(() async -> Swift.Int) -> ()",
        ),
        (
            "$s6Review1fyySiyKXEF",
            "Review.f(() throws -> Swift.Int) -> ()",
        ),
    ];
    for (name, text) in cases {
        assert_eq!(
            read(name, Style::Complete, DEFAULT_LIMITS),
            Ok(text.to_owned()),
            "{name}"
        );
        let (short, full) = read_both(name, DEFAULT_LIMITS).expect(name);
        assert_eq!(full, text, "{name}");
        assert_eq!(short, "f", "{name}");
        let named = damsel_recon_catalog::swift::demangle(name).expect(name);
        // A plain declaration shows its short form; the full text above is
        // the reading of the whole name.
        assert_eq!(named.display, "Review.f", "{name}");
        assert_eq!(named.name, "f", "{name}");
        assert_eq!(named.module, "Review", "{name}");
        assert!(!named.is_thunk, "{name}");
    }
    let name = "$s6Review1fyySiyYaKYTXEF";
    let (_, full) = read_both(name, DEFAULT_LIMITS).expect("a reading");
    assert!(full.contains("async throws -> sending Swift.Int"));
    assert_eq!(
        read(name, Style::NameOnly, DEFAULT_LIMITS),
        Ok("f".to_owned())
    );
}

/// Two isolation attributes on one function type (a global actor and
/// `isolated(any)`) are in no order the reader can account for: no reading.
#[test]
fn two_isolation_attributes_next_to_a_sending_result_give_no_reading() {
    let name = "$s6Review1fyySiyYTYAScMYcXEF";
    assert_eq!(
        read(name, Style::Complete, DEFAULT_LIMITS),
        Err(Stop::Unsupported)
    );
    assert_eq!(read_both(name, DEFAULT_LIMITS), Err(Stop::Unsupported));
    assert_eq!(damsel_recon_catalog::swift::demangle(name), None);
}

/// An unmangled suffix after function attributes: the Swift demangler this
/// reader was ported from prints the suffix in the wrong place.
#[test]
fn a_suffix_after_function_attributes_gives_no_reading() {
    for style in [Style::NameOnly, Style::Complete] {
        assert_eq!(
            read("$s4main3fooyyFTA.1", style, DEFAULT_LIMITS),
            Err(Stop::Unsupported),
            "{style:?}"
        );
        assert_eq!(
            read("$s4main3fooyyFTf4n_n.1", style, DEFAULT_LIMITS),
            Err(Stop::Unsupported),
            "{style:?}"
        );
    }
    // A suffix on a plain name reads as before.
    assert_eq!(
        read("$s4main3fooyyF.1", Style::Complete, DEFAULT_LIMITS),
        Ok("main.foo() -> () with unmangled suffix \".1\"".to_owned())
    );
    // Function attributes without a suffix read as before.
    assert_eq!(
        read("$s4main3fooyyFTA", Style::Complete, DEFAULT_LIMITS),
        Ok("partial apply forwarder for main.foo() -> ()".to_owned())
    );
}

// ---- hostile names ------------------------------------------------------

/// Names that make a naive demangler recurse deeply, repeat work or write
/// a lot. Each ends in a reading or a stop, in bounded time, on a small stack.
#[test]
fn hostile_names_end_in_a_stop_on_a_small_stack() {
    let handle = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(|| {
            let mut names: Vec<String> = Vec::new();
            for count in [10usize, 64, 100, 400, 1000] {
                names.push(format!("$s4main1fSi{}yF", "Sg".repeat(count)));
                names.push(format!("$s4main1fSi{}yF", "Sa".repeat(count)));
                names.push(format!("$s4main1fy{}F", "yyc".repeat(count)));
                names.push(format!("$s4main1fyyF{}", "yycfU_".repeat(count)));
                names.push(format!("$s4main1A{}1fyyF", "C1BC".repeat(count)));
                names.push(format!("$s4main1SV{}1fyyF", "1AV".repeat(count)));
                names.push(format!("$s4main1fSi{}yF", "Si_t".repeat(count)));
                names.push(format!("$s4main1fy{}F", "SiXm".repeat(count)));
                // Substitutions that expand into each other.
                names.push(format!("$s4main1fSiSgAASg{}yF", "AB".repeat(count)));
                names.push(format!("$s{}", "A".repeat(count.min(4000))));
                names.push(format!("$s{}", "0".repeat(count.min(4000))));
                names.push(format!("$s{}", "9".repeat(count.min(4000))));
                names.push(format!("$s4main{}", "2".repeat(count.min(4000))));
                names.push(format!("$s4main1f{}", "yy".repeat(count.min(2000))));
                names.push(format!("$s{}", "Wp".repeat(count.min(2000))));
                names.push(format!("$s{}", "Tf4n_n".repeat(count.min(600))));
            }
            let started = std::time::Instant::now();
            for name in &names {
                for style in [Style::NameOnly, Style::Complete] {
                    if let Ok(text) = read(name, style, DEFAULT_LIMITS) {
                        assert!(!text.is_empty() && text.len() < 4096);
                    }
                }
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(20),
                "hostile names took {:?}",
                started.elapsed()
            );
        })
        .expect("thread");
    handle
        .join()
        .expect("hostile names do not overflow a 256 KB stack");
}

// ---- mutation test ----------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        let bound = u64::try_from(bound.max(1)).unwrap_or(1);
        usize::try_from(self.next() % bound).unwrap_or(0)
    }
}

const ALPHABET: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz$.";

const TOKENS: &[&str] = &[
    "Wp", "WP", "Wb", "Tf", "Tn", "TN", "TJ", "TJr", "WJr", "fMa", "fMf", "fMX", "Xp", "XP", "XX",
    "Xf", "HC", "HD", "HI", "Hg", "Sg", "Sa", "SD", "Sq", "Si", "SS", "S2i", "yyc", "yt", "_t",
    "G", "Qr", "Qo", "QA", "Iegy", "Ieg_", "IegYl_", "yAA_", "xq_", "Rz", "RQ", "Rs", "ByA", "BoA",
    "OC", "Oc", "Tm", "TA", "TR", "Tr", "TW", "Tv", "Td", "Ta", "tF", "KF", "YaF", "FZ", "fC",
    "fc", "fU_", "fu_", "fA0_", "vg", "vs", "vM", "ci", "cI", "Zv", "ZV", "MD", "Ml", "Mp", "Mc",
    "Mn", "Ma", "Mo", "MP", "MXX", "6_T0yyF", "3_Tt", "00", "0_", "5Hello",
];

fn mutate(rng: &mut Rng, seeds: &[&str], base: &str) -> String {
    let mut bytes = base.as_bytes().to_vec();
    for _ in 0..=rng.below(3) {
        let at = 2usize
            .saturating_add(rng.below(bytes.len().saturating_sub(2).max(1)))
            .min(bytes.len());
        match rng.below(9) {
            0 => {
                if let Some(slot) = bytes.get_mut(at) {
                    *slot = ALPHABET[rng.below(ALPHABET.len())];
                }
            }
            1 => bytes.insert(at, ALPHABET[rng.below(ALPHABET.len())]),
            2 => {
                if at < bytes.len() {
                    bytes.remove(at);
                }
            }
            3 => {
                let other = seeds[rng.below(seeds.len())].as_bytes();
                if other.len() > 3 {
                    let from = rng.below(other.len());
                    let to = from
                        .saturating_add(1)
                        .saturating_add(rng.below(12))
                        .min(other.len());
                    for (offset, byte) in other[from..to].iter().enumerate() {
                        bytes.insert(at.saturating_add(offset).min(bytes.len()), *byte);
                    }
                }
            }
            4 => {
                let to = at
                    .saturating_add(1)
                    .saturating_add(rng.below(8))
                    .min(bytes.len());
                let piece = bytes[at.min(to)..to].to_vec();
                for (offset, byte) in piece.into_iter().enumerate() {
                    bytes.insert(to.saturating_add(offset).min(bytes.len()), byte);
                }
            }
            5 => {
                if bytes.len() > 4 {
                    let first = 2usize.saturating_add(rng.below(bytes.len().saturating_sub(2)));
                    let second = 2usize.saturating_add(rng.below(bytes.len().saturating_sub(2)));
                    bytes.swap(first, second);
                }
            }
            6 => {
                if bytes.len() > 6 {
                    bytes.truncate(at.max(3));
                }
            }
            _ => {
                let token = TOKENS[rng.below(TOKENS.len())].as_bytes();
                for (offset, byte) in token.iter().enumerate() {
                    bytes.insert(at.saturating_add(offset).min(bytes.len()), *byte);
                }
            }
        }
        bytes.truncate(900);
    }
    // Repeating a piece builds deep and wide names.
    if rng.below(4) == 0 && bytes.len() > 8 {
        let from = 2usize.saturating_add(rng.below(bytes.len().saturating_sub(4)));
        let to = from
            .saturating_add(2)
            .saturating_add(rng.below(10))
            .min(bytes.len());
        let piece = bytes[from..to].to_vec();
        let mut repeated = bytes[..to].to_vec();
        for _ in 0..2usize.saturating_add(rng.below(40)) {
            repeated.extend_from_slice(&piece);
        }
        repeated.extend_from_slice(&bytes[to..]);
        if repeated.len() < 3500 {
            bytes = repeated;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// 200,000 changed names, fixed seeds, on a 256 KB stack: no panic, no stack
/// overflow, every reading shorter than the output cap.
#[test]
fn mutated_names_never_panic_on_a_small_stack() {
    let handle = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(|| {
            let corpus = rows();
            let seeds: Vec<&str> = corpus.iter().map(|row| row.mangled).collect();
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
            let mut readings = 0usize;
            let mut longest = std::time::Duration::ZERO;
            let started = std::time::Instant::now();
            for _ in 0..200_000usize {
                let base = seeds[rng.below(seeds.len())];
                let name = mutate(&mut rng, &seeds, base);
                let begun = std::time::Instant::now();
                for style in [Style::NameOnly, Style::Complete] {
                    if let Ok(text) = read(&name, style, DEFAULT_LIMITS) {
                        assert!(!text.is_empty(), "empty reading for {name}");
                        assert!(
                            text.len() < DEFAULT_LIMITS.output_bytes,
                            "long reading for {name}"
                        );
                        readings += 1;
                    }
                }
                longest = longest.max(begun.elapsed());
            }
            assert!(
                readings > 10_000,
                "the mutations read too rarely: {readings}"
            );
            assert!(
                longest < std::time::Duration::from_secs(2),
                "one name took {longest:?}"
            );
            assert!(
                started.elapsed() < std::time::Duration::from_secs(120),
                "the mutation test took {:?}",
                started.elapsed()
            );
        })
        .expect("thread");
    handle
        .join()
        .expect("mutated names do not panic or overflow a 256 KB stack");
}
