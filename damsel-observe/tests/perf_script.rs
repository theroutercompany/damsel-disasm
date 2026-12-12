//! `perf script` text read into samples: on output recorded from real
//! runs (`fixtures/perf-6.8`, see its README) and on small texts written
//! here for the cases a run does not show.

use damsel_observe::perf::{FrameKind, PerfLimits, Profile, SCRIPT_FIELDS, parse_script};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/perf-6.8")
        .join(name)
}

fn read(name: &str) -> Profile {
    let file = std::fs::File::open(fixture(name)).expect("fixture");
    parse_script(std::io::BufReader::new(file), PerfLimits::default()).expect("parse")
}

fn parse(text: &str, limits: PerfLimits) -> Profile {
    parse_script(text.as_bytes(), limits).expect("parse")
}

#[test]
fn the_field_list_is_fixed_and_names_the_file_offset() {
    assert_eq!(SCRIPT_FIELDS, "comm,pid,tid,time,event,period,ip,dsoff");
}

#[test]
fn a_recording_with_call_graphs_gives_every_sample_its_chain() {
    let profile = read("callgraph-nopie.txt");
    assert_eq!(profile.samples.len(), 66);
    assert_eq!(profile.frames.len(), 330);
    assert_eq!(profile.events.len(), 1);
    assert_eq!(profile.events[0].name, "cpu-clock");
    assert_eq!(profile.events[0].samples, 66);
    assert_eq!(profile.unknown_lines, 0, "{:?}", profile.unknown_examples);

    let first = &profile.samples[0];
    assert_eq!((first.pid, first.tid), (9450, 9450));
    assert_eq!(first.frames, 5);
    let frames = profile.frames_of(first);
    // The sampled place, its caller `main`, two frames of libc and `_start`.
    assert_eq!(frames[0].kind, FrameKind::File);
    assert_eq!(profile.module_path(&frames[0]), Some("/work/t"));
    assert_eq!(frames[0].ip, 0x40116f);
    assert_eq!(frames[0].offset, 0x116f);
    assert_eq!(frames[1].offset, 0x11fe);
    assert_eq!(
        profile.module_path(&frames[2]),
        Some("/usr/lib/x86_64-linux-gnu/libc.so.6")
    );
    assert_eq!(frames[2].offset, 0x2a1ca);
    assert_eq!(frames[4].offset, 0x1075);
    // The time is kept in microseconds.
    assert_eq!(first.time_us, 15_162_657_128);
}

#[test]
fn a_recording_without_call_graphs_has_one_frame_in_each_header_line() {
    let profile = read("no-callgraph.txt");
    assert_eq!(profile.samples.len(), 69);
    assert_eq!(profile.frames.len(), 69);
    assert_eq!(profile.unknown_lines, 0, "{:?}", profile.unknown_examples);
    let leaf = &profile.frames_of(&profile.samples[0])[0];
    assert_eq!(profile.module_path(leaf), Some("/work/t"));
    assert_eq!(leaf.offset, 0x1163);
}

#[test]
fn threads_kernel_frames_and_the_end_of_a_chain_are_told_apart() {
    let profile = read("threads-kernel-stripped-pie.txt");
    assert_eq!(profile.samples.len(), 48);
    let mut tids: Vec<u32> = profile.samples.iter().map(|sample| sample.tid).collect();
    tids.sort_unstable();
    tids.dedup();
    assert_eq!(tids, [9442, 9444]);
    assert!(profile.samples.iter().all(|sample| sample.pid == 9442));
    let kinds = |kind: FrameKind| profile.frames.iter().filter(|f| f.kind == kind).count();
    assert!(kinds(FrameKind::Kernel) >= 2);
    // The `0 ([unknown])` that ends a chain made of frame pointers.
    assert!(kinds(FrameKind::Unknown) > 0);
    assert_eq!(profile.unknown_lines, 0, "{:?}", profile.unknown_examples);
    let kernel = profile
        .frames
        .iter()
        .find(|frame| frame.kind == FrameKind::Kernel)
        .expect("a kernel frame");
    assert_eq!(profile.module_path(kernel), Some("[kernel.kallsyms]"));
    assert_eq!(kernel.ip >> 32, 0xffff_ffff);
}

const HEADER: &str = "prog     10/10     5.000001:    1000000 cpu-clock: \n";

#[test]
fn lines_that_are_not_samples_are_counted_and_the_first_few_kept() {
    let text = format!(
        "warning: something\n{HEADER}\t   401000 (/bin/x+0x1000)\n\nnot a sample either\n\t   zzzz (/bin/x+0x1)\n"
    );
    let profile = parse(&text, PerfLimits::default());
    assert_eq!(profile.samples.len(), 1);
    assert_eq!(profile.frames.len(), 1);
    // The warning, the line of text, and a frame whose address is not hex.
    assert_eq!(profile.unknown_lines, 3);
    assert_eq!(profile.unknown_examples.len(), 3);
    assert!(profile.unknown_examples[0].contains("warning"));
}

#[test]
fn only_some_unknown_lines_are_kept_however_many_there_are() {
    let text = "junk\n".repeat(1000);
    let profile = parse(&text, PerfLimits::default());
    assert_eq!(profile.unknown_lines, 1000);
    assert!(profile.unknown_examples.len() <= 5);
}

#[test]
fn a_frame_before_any_header_is_unknown_and_not_a_sample() {
    let profile = parse("\t   401000 (/bin/x+0x1000)\n", PerfLimits::default());
    assert_eq!(profile.samples.len(), 0);
    assert_eq!(profile.unknown_lines, 1);
}

#[test]
fn a_path_may_hold_spaces_parentheses_and_a_plus() {
    let text = format!(
        "{HEADER}\t   401000 (/opt/my app (1)/x+0x0+0x1000)\n\t   401010 (/opt/y (deleted)+0x20)\n\t   401020 (/opt/z)\n\t   401030 (//anon)\n\t   401040 ([vdso]+0x10)\n"
    );
    let profile = parse(&text, PerfLimits::default());
    assert_eq!(profile.unknown_lines, 0, "{:?}", profile.unknown_examples);
    let frames = profile.frames_of(&profile.samples[0]);
    assert_eq!(frames.len(), 5);
    assert_eq!(frames[0].kind, FrameKind::File);
    assert_eq!(
        profile.module_path(&frames[0]),
        Some("/opt/my app (1)/x+0x0")
    );
    assert_eq!(frames[0].offset, 0x1000);
    assert_eq!(frames[1].kind, FrameKind::Deleted);
    assert_eq!(profile.module_path(&frames[1]), Some("/opt/y"));
    // A path with no offset: perf did not place the address in the file.
    assert_eq!(frames[2].kind, FrameKind::NoOffset);
    assert_eq!(frames[3].kind, FrameKind::NoFile);
    assert_eq!(frames[4].kind, FrameKind::NoFile);
}

#[test]
fn a_command_name_with_spaces_and_the_cpu_modifier_of_an_event_are_read() {
    let text = "Web Content 77/78 9.250000:  250000 cpu-clock:u: \n\t   401000 (/bin/x+0x1000)\n";
    let profile = parse(text, PerfLimits::default());
    assert_eq!(profile.unknown_lines, 0, "{:?}", profile.unknown_examples);
    assert_eq!((profile.samples[0].pid, profile.samples[0].tid), (77, 78));
    assert_eq!(profile.events[0].name, "cpu-clock:u");
}

#[test]
fn samples_of_another_event_are_counted_and_not_placed() {
    let text = format!(
        "{HEADER}\t   401000 (/bin/x+0x1000)\nprog 10/10 5.1: 7 cycles: \n\t   401000 (/bin/x+0x1000)\n"
    );
    let profile = parse(&text, PerfLimits::default());
    assert_eq!(profile.samples.len(), 1);
    assert_eq!(profile.events.len(), 2);
    assert_eq!(profile.events[1].name, "cycles");
    assert_eq!(profile.events[1].samples, 1);
}

#[test]
fn the_number_of_samples_is_limited_and_the_stop_is_reported() {
    let one = format!("{HEADER}\t   401000 (/bin/x+0x1000)\n");
    let profile = parse(
        &one.repeat(10),
        PerfLimits {
            samples: 4,
            ..PerfLimits::default()
        },
    );
    assert_eq!(profile.samples.len(), 4);
    assert_eq!(profile.stopped, Some("samples"));
}

#[test]
fn the_bytes_read_are_limited_and_the_stop_is_reported() {
    let one = format!("{HEADER}\t   401000 (/bin/x+0x1000)\n");
    let profile = parse(
        &one.repeat(100),
        PerfLimits {
            bytes: 500,
            ..PerfLimits::default()
        },
    );
    assert!(profile.samples.len() < 100 && !profile.samples.is_empty());
    assert_eq!(profile.stopped, Some("bytes"));
    assert!(profile.bytes <= 500 + 4096, "{}", profile.bytes);
}

#[test]
fn a_chain_is_cut_at_the_limit_of_frames_and_the_cut_is_counted() {
    let mut text = HEADER.to_string();
    for at in 0..50 {
        text.push_str(&format!(
            "\t   {:x} (/bin/x+{:#x})\n",
            0x401000 + at,
            0x1000 + at
        ));
    }
    let profile = parse(
        &text,
        PerfLimits {
            frames_per_sample: 8,
            ..PerfLimits::default()
        },
    );
    assert_eq!(profile.samples[0].frames, 8);
    assert_eq!(profile.chains_cut, 1);
    // The first frames are kept: the sampled place and its callers.
    assert_eq!(profile.frames_of(&profile.samples[0])[0].offset, 0x1000);
}

#[test]
fn the_total_of_frames_is_limited() {
    let one = format!("{HEADER}\t   401000 (/bin/x+0x1000)\n\t   401010 (/bin/x+0x1010)\n");
    let profile = parse(
        &one.repeat(10),
        PerfLimits {
            frames: 5,
            ..PerfLimits::default()
        },
    );
    assert!(profile.frames.len() <= 5);
    assert_eq!(profile.stopped, Some("frames"));
}

#[test]
fn modules_are_limited_and_a_frame_past_the_limit_says_so() {
    let mut text = HEADER.to_string();
    for at in 0..10 {
        text.push_str(&format!("\t   401000 (/lib/m{at}.so+0x1000)\n"));
    }
    let profile = parse(
        &text,
        PerfLimits {
            modules: 3,
            ..PerfLimits::default()
        },
    );
    assert_eq!(profile.modules.len(), 3);
    let frames = profile.frames_of(&profile.samples[0]);
    assert_eq!(
        frames
            .iter()
            .filter(|frame| frame.kind == FrameKind::ModulesPastLimit)
            .count(),
        7
    );
}

#[test]
fn a_line_past_the_limit_is_skipped_whole_and_counted() {
    let long = "x".repeat(10_000);
    let text = format!(
        "{HEADER}\t   401000 (/bin/x+0x1000)\n\t   401005 (/{long}+0x1000)\n\t   401010 (/bin/x+0x1010)\n"
    );
    let profile = parse(
        &text,
        PerfLimits {
            line_bytes: 1024,
            ..PerfLimits::default()
        },
    );
    assert_eq!(profile.long_lines, 1);
    assert_eq!(profile.frames.len(), 1);
    assert_eq!(profile.frames[0].offset, 0x1000);
    // What follows is not the rest of the sample before the long line.
    assert_eq!(profile.unknown_lines, 1);
}

#[test]
fn bytes_that_are_not_text_do_not_stop_the_reading() {
    let mut bytes = HEADER.as_bytes().to_vec();
    bytes.extend_from_slice(b"\t   401000 (/bin/\xff\xfe+0x1000)\n");
    let profile = parse_script(&bytes[..], PerfLimits::default()).expect("parse");
    assert_eq!(profile.frames.len(), 1);
    assert!(profile.module_path(&profile.frames[0]).is_some());
}

#[test]
fn a_sample_with_no_frame_is_counted() {
    let text = format!("{HEADER}{HEADER}\t   401000 (/bin/x+0x1000)\n");
    let profile = parse(&text, PerfLimits::default());
    assert_eq!(profile.samples.len(), 2);
    assert_eq!(profile.samples_without_frames, 1);
}

#[test]
fn the_time_of_a_sample_that_is_not_a_time_makes_the_line_unknown() {
    let profile = parse(
        "prog 10/10 abc: 7 cpu-clock: \n\t   401000 (/bin/x+0x1000)\n",
        PerfLimits::default(),
    );
    assert_eq!(profile.samples.len(), 0);
    assert_eq!(profile.unknown_lines, 2);
}

fn frame_line(offset: u64) -> String {
    format!("\t   {:x} (/bin/x+{offset:#x})\n", 0x400000 + offset)
}

#[test]
fn a_command_name_that_looks_like_a_header_does_not_forge_the_header() {
    // `prctl(PR_SET_NAME, "a 1/2 3.5: 7 x:")`: the real header follows it.
    let text = format!(
        "a 1/2 3.5: 7 x: 296/297 1000.000001: 2004008 cpu-clock: \n{}\n",
        frame_line(0x1000)
    );
    let profile = parse(&text, PerfLimits::default());
    assert_eq!(profile.samples.len(), 1);
    assert_eq!((profile.samples[0].pid, profile.samples[0].tid), (296, 297));
    assert_eq!(profile.samples[0].time_us, 1_000_000_001);
    assert_eq!(profile.events[0].name, "cpu-clock");
    assert_eq!(profile.unknown_lines, 0);
    assert_eq!(profile.frames.len(), 1);
}

#[test]
fn a_command_name_that_looks_like_a_header_does_not_forge_it_with_the_frame_on_the_line() {
    let text = "a 1/2 3.5: 7 x: 296/297 1000.000001: 2004008 cpu-clock:   401000 (/bin/x+0x1000)\n";
    let profile = parse(text, PerfLimits::default());
    assert_eq!(profile.samples.len(), 1);
    assert_eq!((profile.samples[0].pid, profile.samples[0].tid), (296, 297));
    assert_eq!(profile.events[0].name, "cpu-clock");
    assert_eq!(profile.frames.len(), 1);
}

#[test]
fn a_line_whose_header_is_followed_by_something_that_is_not_a_frame_opens_no_sample() {
    let text = format!(
        "x 1/2 3.5: 7 ev: this is not a frame\n{}\n",
        frame_line(0x1000)
    );
    let profile = parse(&text, PerfLimits::default());
    assert_eq!(profile.samples.len(), 0);
    // The line, and the frame that follows it and belongs to no sample.
    assert_eq!(profile.unknown_lines, 2);
    assert!(profile.events.is_empty());
}

#[test]
fn a_line_that_is_not_a_frame_closes_the_open_sample() {
    let text = format!(
        "{HEADER}{}garbage in the middle\n{}\n",
        frame_line(0x1000),
        frame_line(0x2000)
    );
    let profile = parse(&text, PerfLimits::default());
    assert_eq!(profile.samples.len(), 1);
    assert_eq!(profile.samples[0].frames, 1);
    // The garbage, and the frame after it, which has no sample.
    assert_eq!(profile.unknown_lines, 2);
}

#[test]
fn the_different_events_are_limited_and_the_rest_counted_under_one_entry() {
    let mut text = String::new();
    for n in 0..500 {
        text.push_str(&format!("p 1/1 {}.000001: 1 event{n}: \n\n", n + 1));
    }
    let profile = parse(&text, PerfLimits::default());
    assert!(profile.events.len() <= 65, "{}", profile.events.len());
    let counted: u64 = profile.events.iter().map(|event| event.samples).sum();
    assert_eq!(counted, 500);
    let last = profile.events.last().expect("events");
    assert!(last.name.contains("other"), "{}", last.name);
    assert!(last.samples >= 500 - 64);
}

#[test]
fn the_time_to_read_does_not_grow_with_the_square_of_the_different_events() {
    let mut text = String::new();
    for n in 0..80_000 {
        text.push_str(&format!("p 1/1 1.000001: 1 e{n}: \n"));
    }
    let started = std::time::Instant::now();
    let profile = parse(&text, PerfLimits::default());
    let took = started.elapsed();
    assert!(profile.events.len() <= 65);
    // 80,000 lines took 17 s when every event name was kept (debug build).
    assert!(took.as_secs_f64() < 3.0, "took {took:?}");
}

#[test]
fn an_event_name_is_cut_to_a_limit() {
    let name = "e".repeat(40_000);
    let text = format!("p 1/1 1.000001: 1 {name}: \n\n");
    let profile = parse(&text, PerfLimits::default());
    assert_eq!(profile.samples.len(), 1);
    assert!(
        profile.events[0].name.len() <= 128,
        "{}",
        profile.events[0].name.len()
    );
}
