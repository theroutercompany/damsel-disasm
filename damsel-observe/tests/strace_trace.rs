//! strace logs read into events, and the events placed: on logs
//! recorded from real runs (`fixtures/strace-6.8`, see its README) and
//! on small logs written here for the cases a run does not show.

use damsel_observe::strace::{CallResult, EventKind, ParseLimits, StraceError, StraceReader};
use damsel_observe::strace_run::{read_logs, strace_has_stacks, trace_set};
use damsel_observe::{
    AlarmKind, LoadSegment, ModuleImage, ModuleLayout, NameSource, SymbolIndex, TraceFile,
    TraceFileLoader, TraceReport, build_trace_report, static_address_of_offset,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/strace-6.8")
        .join(path)
}

/// Module files that tests hand out by path; any other path is not
/// there.
#[derive(Default)]
struct Files {
    images: HashMap<String, (ModuleImage, Option<u64>)>,
    asked: Vec<String>,
}

impl TraceFileLoader for Files {
    fn load(&mut self, path: &str) -> TraceFile {
        self.asked.push(path.to_string());
        match self.images.get(path) {
            Some((image, changed_us)) => TraceFile {
                state: "read",
                detail: None,
                image: Some(image.clone()),
                changed_us: *changed_us,
            },
            None => TraceFile {
                state: "deleted",
                detail: Some(format!("{path} is not there any more")),
                image: None,
                changed_us: None,
            },
        }
    }
}

/// The `flip` program of the fixtures: its segments and the symbols
/// `nm` lists.
fn flip_image() -> ModuleImage {
    ModuleImage {
        layout: ModuleLayout {
            segments: vec![
                segment(0x0, 0x0, 0x8e8, false),
                segment(0x1000, 0x1000, 0x459, true),
                segment(0x2000, 0x2000, 0x15c, false),
                segment(0x3d60, 0x2d60, 0x2b6, false),
            ],
        },
        symbols: SymbolIndex::from_entries(
            [
                (0x12a9, 0x62, "worker".to_string()),
                (0x130b, 0x71, "unpack_and_run".to_string()),
                (0x137c, 0xa0, "main".to_string()),
                (0x11c0, 0x26, "_start".to_string()),
            ],
            [(0x1000, 0x1459)],
        ),
        build_id: None,
    }
}

fn segment(address: u64, file_offset: u64, file_size: u64, executable: bool) -> LoadSegment {
    LoadSegment {
        address,
        file_offset,
        file_size,
        executable,
    }
}

fn flip_report(files: &mut Files) -> TraceReport {
    let log = read_logs(&fixture("flip/t"), ParseLimits::default()).expect("flip logs");
    build_trace_report(log, files)
}

fn call_name(report: &TraceReport, index: usize) -> &str {
    match &report.events[index].kind {
        EventKind::Call(call) => &call.name,
        other => panic!("event {index} is not a call: {other:?}"),
    }
}

#[test]
fn the_logs_of_every_thread_are_read_in_order_of_time() {
    let log = read_logs(&fixture("flip/t"), ParseLimits::default()).expect("flip logs");
    assert_eq!(log.unknown_lines, 0, "{:?}", log.unknown_examples);
    assert_eq!(log.orphan_frames, 0);
    assert_eq!(log.events.len(), 32);
    let tids: Vec<u32> = log.events.iter().map(|event| event.tid).collect();
    assert_eq!(tids.iter().filter(|tid| **tid == 3513).count(), 4);
    let times: Vec<u64> = log
        .events
        .iter()
        .map(|event| event.time_us.expect("time"))
        .collect();
    assert!(times.windows(2).all(|pair| pair[0] <= pair[1]), "{times:?}");

    // The worker's open comes between the clone that made it and the
    // main thread's next call.
    let names: Vec<String> = log
        .events
        .iter()
        .map(|event| match &event.kind {
            EventKind::Call(call) => format!("{}:{}", event.tid, call.name),
            EventKind::Exited { .. } => format!("{}:exited", event.tid),
            other => format!("{}:{other:?}", event.tid),
        })
        .collect();
    let clone = names
        .iter()
        .position(|name| name == "3507:clone3")
        .expect("clone3");
    assert_eq!(names[clone + 1], "3513:openat");
}

#[test]
fn a_stack_belongs_to_the_last_call_of_its_thread() {
    let log = read_logs(&fixture("flip/t"), ParseLimits::default()).expect("flip logs");
    let exit_group = log
        .events
        .iter()
        .find(|event| matches!(&event.kind, EventKind::Call(call) if call.name == "exit_group"))
        .expect("exit_group");
    // strace prints this stack after `+++ exited with 0 +++`.
    assert_eq!(exit_group.frames.len(), 6);
    assert_eq!(exit_group.frames[0].symbol.as_deref(), Some("_exit"));
    assert_eq!(exit_group.frames[5].module.as_deref(), Some("/work/flip"));
    assert_eq!(exit_group.frames[5].value, 0x11e5);

    let mprotect = log
        .events
        .iter()
        .rev()
        .find(|event| matches!(&event.kind, EventKind::Call(call) if call.name == "mprotect"))
        .expect("mprotect");
    assert_eq!(mprotect.frames[1].symbol.as_deref(), Some("unpack_and_run"));
    assert_eq!(mprotect.frames[1].symbol_offset, Some(0x57));
    assert_eq!(mprotect.frames[1].value, 0x1362);
}

#[test]
fn results_descriptors_and_errors_are_read() {
    let log = read_logs(&fixture("flip/t"), ParseLimits::default()).expect("flip logs");
    let calls: Vec<_> = log
        .events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Call(call) => Some(call),
            _ => None,
        })
        .collect();
    let connect = calls
        .iter()
        .find(|call| call.name == "connect")
        .expect("connect");
    assert_eq!(
        connect.result,
        CallResult::Error {
            errno: "ECONNREFUSED".to_string(),
            message: Some("Connection refused".to_string())
        }
    );
    let hostname = calls
        .iter()
        .find(|call| call.arguments.contains("/etc/hostname"))
        .expect("open of /etc/hostname");
    match &hostname.result {
        CallResult::Value {
            value, descriptor, ..
        } => {
            assert_eq!(*value, Some(3));
            assert_eq!(descriptor.as_deref(), Some("/etc/hostname"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(hostname.duration_us, Some(74));
    let exit_group = calls
        .iter()
        .find(|call| call.name == "exit_group")
        .expect("exit");
    assert_eq!(exit_group.result, CallResult::NoReturn);
}

#[test]
fn a_flip_from_writable_to_executable_names_the_function_that_made_it() {
    let mut files = Files::default();
    files
        .images
        .insert("/work/flip".to_string(), (flip_image(), None));
    let report = flip_report(&mut files);

    assert_eq!(report.alarms.len(), 1, "{:#?}", report.alarms);
    let alarm = &report.alarms[0];
    assert_eq!(
        alarm.kinds,
        vec![
            AlarmKind::WritableToExecutable,
            AlarmKind::ExecutableWithoutFile
        ]
    );
    assert_eq!(call_name(&report, alarm.event), "mprotect");
    assert_eq!(alarm.before.as_deref(), Some("rw-"));
    assert_eq!(alarm.protection.text(), "r-x");
    assert_eq!(alarm.length, 4096);
    let mapped_by = alarm.mapped_by.expect("mapped by a traced call");
    assert_eq!(call_name(&report, mapped_by), "mmap");

    let event = &report.events[alarm.event];
    let caller = &event.frames[event.caller.expect("a caller")];
    assert_eq!(caller.module.as_deref(), Some("/work/flip"));
    assert_eq!(caller.static_address, Some(0x1362));
    let (function, offset) = report.function_of(caller).expect("named");
    assert_eq!(function.name.as_deref(), Some("unpack_and_run"));
    assert_eq!(offset, 0x57);
    assert_eq!(function.source, NameSource::ElfSymbols);
}

#[test]
fn files_and_endpoints_are_listed_with_their_first_event() {
    let report = flip_report(&mut Files::default());
    let paths: Vec<&str> = report.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/etc/ld.so.cache",
            "/usr/lib/x86_64-linux-gnu/libc.so.6",
            "/etc/hostname"
        ]
    );
    let hostname = &report.files[2];
    assert_eq!(report.events[hostname.first_event].tid, 3513);
    assert_eq!(report.endpoints.len(), 1);
    let endpoint = &report.endpoints[0];
    assert_eq!(endpoint.call, "connect");
    assert_eq!(endpoint.endpoint, "127.0.0.1:9");
    assert_eq!((endpoint.count, endpoint.failed), (1, 1));
    assert_eq!(report.threads.len(), 2);
    assert_eq!(report.threads[1].end.as_deref(), Some("exited with 0"));
}

#[test]
fn a_file_that_is_not_there_leaves_its_frames_unplaced() {
    let mut files = Files::default();
    let report = flip_report(&mut files);
    // Each file is asked for once.
    let mut asked = files.asked.clone();
    asked.sort();
    asked.dedup();
    assert_eq!(asked.len(), files.asked.len());
    let module = report
        .modules
        .iter()
        .find(|module| module.path == "/work/flip")
        .expect("module");
    assert_eq!(module.state, "deleted");
    for event in &report.events {
        for frame in &event.frames {
            assert_eq!(frame.static_address, None);
            assert!(frame.unresolved.is_some());
        }
    }
}

#[test]
fn a_file_whose_symbols_disagree_with_strace_is_not_the_traced_file() {
    let mut image = flip_image();
    // Another build: `unpack_and_run` 0x10 further on.
    image.symbols = SymbolIndex::from_entries(
        [
            (0x131b, 0x71, "unpack_and_run".to_string()),
            (0x137c, 0xa0, "main".to_string()),
        ],
        [(0x1000, 0x1459)],
    );
    let mut files = Files::default();
    files.images.insert("/work/flip".to_string(), (image, None));
    let report = flip_report(&mut files);
    let module = report
        .modules
        .iter()
        .find(|module| module.path == "/work/flip")
        .expect("module");
    assert_eq!(module.state, "mismatch", "{module:?}");
    for event in &report.events {
        for frame in &event.frames {
            if frame.module.as_deref() == Some("/work/flip") {
                assert_eq!(frame.static_address, None);
                assert_eq!(
                    frame.unresolved.as_ref().map(|why| why.reason),
                    Some("file_mismatch")
                );
            }
        }
    }
}

#[test]
fn a_file_changed_after_a_call_does_not_place_that_calls_frames() {
    let log = read_logs(&fixture("flip/t"), ParseLimits::default()).expect("flip logs");
    let mprotect_time = log
        .events
        .iter()
        .rev()
        .find(|event| matches!(&event.kind, EventKind::Call(call) if call.name == "mprotect"))
        .and_then(|event| event.time_us)
        .expect("time");
    let munmap_time = log
        .events
        .iter()
        .rev()
        .find(|event| matches!(&event.kind, EventKind::Call(call) if call.name == "munmap"))
        .and_then(|event| event.time_us)
        .expect("time");
    assert!(mprotect_time < munmap_time && munmap_time - mprotect_time < 10_000);
    let mut files = Files::default();
    // Changed one tick of the kernel's clock (10 ms) before the munmap:
    // that call and the calls after it are placed. The mprotect, made a
    // millisecond earlier, is within a tick of the change, and a change
    // time can be up to a tick early: it is not placed, and neither are
    // the calls before it.
    files.images.insert(
        "/work/flip".to_string(),
        (flip_image(), Some(munmap_time - 10_000)),
    );
    let report = build_trace_report(log, &mut files);
    let alarm = &report.alarms[0];
    let event = &report.events[alarm.event];
    let caller = &event.frames[1];
    assert_eq!(caller.static_address, None);
    assert_eq!(
        caller.unresolved.as_ref().map(|why| why.reason),
        Some("file_changed")
    );
    let munmap = report
        .events
        .iter()
        .rev()
        .find(|event| matches!(&event.kind, EventKind::Call(call) if call.name == "munmap"))
        .expect("munmap");
    assert_eq!(munmap.frames[1].static_address, Some(0x1373));
}

#[test]
fn code_in_anonymous_memory_and_in_a_memfd_raise_alarms_and_are_tied_to_their_mapping() {
    let log = read_logs(&fixture("anon/trace"), ParseLimits::default()).expect("anon log");
    let report = build_trace_report(log, &mut Files::default());
    let kinds: Vec<&Vec<AlarmKind>> = report.alarms.iter().map(|alarm| &alarm.kinds).collect();
    assert_eq!(
        kinds,
        [
            &vec![
                AlarmKind::WritableAndExecutable,
                AlarmKind::ExecutableWithoutFile
            ],
            &vec![AlarmKind::ExecutableWithoutFile],
        ]
    );
    assert_eq!(
        report.backing(report.alarms[1].backing).text(),
        "memfd:stage2"
    );

    let getpid = report
        .events
        .iter()
        .find(|event| matches!(&event.kind, EventKind::Call(call) if call.name == "getpid"))
        .expect("getpid");
    // The call was made by the code itself: it is the caller.
    assert_eq!(getpid.caller, Some(0));
    let memory = getpid.frames[0].memory.as_ref().expect("tied to a mapping");
    assert_eq!(memory.mapped_by, Some(report.alarms[0].event));
    assert!(memory.were_writable);
    assert_eq!(memory.protection.text(), "rwx");
}

#[test]
fn a_file_offset_is_placed_through_the_segment_table() {
    // lld with 64 KiB alignment: the text segment at file offset 0x840
    // and address 0x10840. strace printed `[0x971]` for
    // `unpack_and_run+0x41` (address 0x10930).
    let image = ModuleImage {
        layout: ModuleLayout {
            segments: vec![
                segment(0x0, 0x0, 0x840, false),
                segment(0x10840, 0x840, 0x200, true),
            ],
        },
        symbols: SymbolIndex::default(),
        build_id: None,
    };
    assert_eq!(static_address_of_offset(&image, 0x971), Ok(0x10971));
    assert_eq!(
        static_address_of_offset(&image, 0x5000),
        Err("outside_segments")
    );

    let overlapping = ModuleImage {
        layout: ModuleLayout {
            segments: vec![
                segment(0x0, 0x0, 0x1000, false),
                segment(0x20000, 0x800, 0x1000, true),
            ],
        },
        ..image
    };
    assert_eq!(
        static_address_of_offset(&overlapping, 0x900),
        Err("ambiguous_offset")
    );
}

fn read_text(
    text: &str,
    limits: ParseLimits,
) -> Result<damsel_observe::strace::StraceLog, StraceError> {
    let mut reader = StraceReader::new(limits);
    reader.read_thread_log(None, text.as_bytes())?;
    Ok(reader.finish())
}

#[test]
fn lines_that_are_not_understood_are_counted_and_kept_as_examples() {
    let log = read_text(
        "1.000000 openat(AT_FDCWD, \"/a\", O_RDONLY) = 3</a> <0.000001>\n\
         this is not strace\n \
         > /lib/libc.so.6(open+0x5) [0x100]\n\
         1.000002 write(1, \"a) = b\", 6) = 6 <0.000001>\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(log.unknown_lines, 1);
    assert_eq!(log.unknown_examples, ["this is not strace"]);
    // The stack after an unknown line belongs to no call.
    assert_eq!(log.orphan_frames, 1);
    assert_eq!(log.events.len(), 2);
    match &log.events[1].kind {
        EventKind::Call(call) => {
            assert_eq!(call.name, "write");
            assert_eq!(call.arguments, "1, \"a) = b\", 6");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_unfinished_call_is_joined_with_its_second_half() {
    let log = read_text(
        "1.000000 read(0,  <unfinished ...>\n\
         1.000005 --- SIGCHLD {si_signo=SIGCHLD, si_code=CLD_EXITED} ---\n\
         1.000009 <... read resumed>\"x\", 1) = 1 <0.000009>\n \
         > /lib/libc.so.6(read+0x10) [0x200]\n\
         1.000010 nanosleep({tv_sec=1, tv_nsec=0},  <unfinished ...>\n",
        ParseLimits::default(),
    )
    .expect("log");
    assert_eq!(log.unknown_lines, 0, "{:?}", log.unknown_examples);
    assert_eq!(log.events.len(), 3);
    match &log.events[0].kind {
        EventKind::Call(call) => {
            assert_eq!(call.name, "read");
            assert_eq!(call.arguments, "0, \"x\", 1");
            assert_eq!(log.events[0].time_us, Some(1_000_000));
            assert_eq!(log.events[0].frames.len(), 1);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(log.events[1].kind, EventKind::Signal { .. }));
    match &log.events[2].kind {
        EventKind::Call(call) => assert_eq!(call.result, CallResult::Unfinished),
        other => panic!("{other:?}"),
    }
}

#[test]
fn one_file_with_the_calls_of_two_threads_is_refused() {
    let error = read_text(
        "100 1.000000 getpid() = 100\n101 1.000001 getpid() = 100\n",
        ParseLimits::default(),
    )
    .expect_err("two threads in one file");
    assert!(matches!(
        error,
        StraceError::ThreadsMixed {
            first: 100,
            second: 101
        }
    ));
    // One thread with the column of `-f` reads.
    let log = read_text("100 1.000000 getpid() = 100\n", ParseLimits::default()).expect("log");
    assert_eq!(log.events[0].tid, 100);
}

#[test]
fn what_is_past_a_limit_is_counted() {
    let mut text = String::new();
    for index in 0..10 {
        text.push_str(&format!("1.{index:06} getpid() = 1\n"));
        for _ in 0..5 {
            text.push_str(" > /lib/libc.so.6(getpid+0x5) [0x100]\n");
        }
    }
    text.push_str(&format!(
        "2.000000 write(1, \"{}\", 1) = 1\n",
        "a".repeat(500)
    ));
    let log = read_text(
        &text,
        ParseLimits {
            line_bytes: 200,
            events: 4,
            frames: 2,
            ..ParseLimits::default()
        },
    )
    .expect("log");
    assert_eq!(log.events.len(), 4);
    assert_eq!(log.dropped_events, 6);
    assert_eq!(log.long_lines, 1);
    assert!(log.events.iter().all(|event| event.frames.len() == 2));
    assert_eq!(log.dropped_frames, 4 * 3);
    // The stacks of dropped events are not counted as frames of anything.
    assert_eq!(log.orphan_frames, 0);
}

#[test]
fn a_thread_that_went_on_as_the_first_thread_by_execve_has_an_end() {
    // A thread that is not the first runs `execve`: it goes on under
    // the id of the first thread, and its own log ends with no line for
    // an exit. That is the end of the thread, not a log that was cut.
    let directory = tempfile::tempdir().expect("temporary directory");
    for (name, before) in [
        ("t.32684", ""),
        ("t.32685", "1796155309.038000 getpid() = 32684 <0.000001>\n"),
    ] {
        let recorded = std::fs::read_to_string(fixture("exec-thread").join(name)).expect("fixture");
        std::fs::write(directory.path().join(name), format!("{before}{recorded}")).expect("write");
    }
    let log = read_logs(&directory.path().join("t"), ParseLimits::default()).expect("log");
    let report = build_trace_report(log, &mut Files::default());
    let end_of = |tid: u32| {
        report
            .threads
            .iter()
            .find(|thread| thread.tid == tid)
            .and_then(|thread| thread.end.clone())
    };
    assert_eq!(
        end_of(32685).as_deref(),
        Some("went on as thread 32684 by execve")
    );
    assert_eq!(end_of(32684).as_deref(), Some("exited with 0"));
}

#[test]
fn a_line_about_execve_gives_an_end_only_to_another_thread_that_has_none() {
    let ends = |threads: &[(u32, &str)]| {
        let mut reader = StraceReader::new(ParseLimits::default());
        for (tid, text) in threads {
            reader
                .read_thread_log(Some(*tid), text.as_bytes())
                .expect("log");
        }
        let report = build_trace_report(reader.finish(), &mut Files::default());
        report
            .threads
            .iter()
            .map(|thread| (thread.tid, thread.end.clone()))
            .collect::<Vec<_>>()
    };
    // A thread that has an end keeps it.
    assert_eq!(
        ends(&[
            (
                300,
                "1.000000 getpid() = 300\n1.000003 +++ superseded by execve in pid 301 +++\n1.000009 +++ exited with 0 +++\n"
            ),
            (
                301,
                "1.000001 getpid() = 300\n1.000002 +++ exited with 7 +++\n"
            ),
        ]),
        [
            (300, Some("exited with 0".to_string())),
            (301, Some("exited with 7".to_string())),
        ]
    );
    // A thread does not go on as itself: the line in its own log about
    // its own id is no end, and what follows it may be cut.
    assert_eq!(
        ends(&[(
            300,
            "1.000000 +++ superseded by execve in pid 300 +++\n1.000001 getpid() = 300\n"
        )]),
        [(300, None)]
    );
}

#[test]
fn a_name_that_many_symbols_share_is_checked_without_a_walk_over_them() {
    // A file can give one name to every symbol it has, and the name a
    // frame was printed with is checked for every frame. So the check
    // does not walk the symbols of that name: it finds the one at the
    // address. `f` is the name kept at each address, `g` its other
    // name.
    const SYMBOLS: u64 = 300_000;
    let entries = (0..SYMBOLS).flat_map(|at| {
        let address = 0x1000 + at * 4;
        [(address, 4, "f".to_string()), (address, 4, "g".to_string())]
    });
    let symbols = SymbolIndex::from_entries(entries, [(0x1000, 0x1000 + SYMBOLS * 4)]);
    // The first ask puts the names in order.
    assert_eq!(symbols.name_starts_at("f", 0x1000), Some(true));
    let started = std::time::Instant::now();
    for ask in 0..20_000u64 {
        let address = 0x1000 + (SYMBOLS - 1 - ask * 7) * 4;
        for name in ["f", "g"] {
            assert_eq!(symbols.name_starts_at(name, address), Some(true), "{name}");
            assert_eq!(
                symbols.name_starts_at(name, address + 1),
                Some(false),
                "{name}"
            );
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{ask} asks took {:?}",
            started.elapsed()
        );
    }
    // Before the first and after the last, and a name no symbol has.
    for name in ["f", "g"] {
        assert_eq!(symbols.name_starts_at(name, 0xfff), Some(false));
        assert_eq!(
            symbols.name_starts_at(name, 0x1000 + SYMBOLS * 4),
            Some(false)
        );
        assert_eq!(symbols.name_starts_at(name, 0x1000), Some(true));
    }
    assert_eq!(symbols.name_starts_at("h", 0x1000), None);

    // A name that is the other name of the symbols at low addresses
    // and the name kept at high ones is found at both.
    let entries = (0..2_000u64).flat_map(|at| {
        let address = 0x1000 + at * 4;
        let first = (at < 1_000).then(|| (address, 4, "a".to_string()));
        first.into_iter().chain([(address, 4, "x".to_string())])
    });
    let symbols = SymbolIndex::from_entries(entries, [(0x1000, 0x1000 + 2_000 * 4)]);
    for at in 0..2_000u64 {
        let address = 0x1000 + at * 4;
        assert_eq!(symbols.name_starts_at("x", address), Some(true), "{at}");
        assert_eq!(
            symbols.name_starts_at("x", address + 1),
            Some(false),
            "{at}"
        );
        assert_eq!(
            symbols.name_starts_at("a", address),
            (at < 1_000).then_some(true).or(Some(false)),
            "{at}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_page_size_of_this_kernel_is_read() {
    let Ok(asked) = std::process::Command::new("getconf")
        .arg("PAGESIZE")
        .output()
    else {
        return;
    };
    let expected: u64 = String::from_utf8_lossy(&asked.stdout)
        .trim()
        .parse()
        .expect("a number from getconf");
    assert_eq!(damsel_observe::kernel_page_size(), Some(expected));
}

#[test]
fn the_count_of_alarms_is_not_whole_when_part_of_the_log_was_not_read() {
    // What was not read may hold the call that would raise an alarm.
    let calls = "1.000000 getpid() = 1\n1.000001 getpid() = 1\n1.000002 getpid() = 1\n";
    let incomplete = |text: &[u8], limits: ParseLimits| {
        let mut reader = StraceReader::new(limits);
        reader.read_thread_log(Some(1), text).expect("log");
        build_trace_report(reader.finish(), &mut Files::default()).alarms_incomplete
    };
    // All of it read.
    assert!(!incomplete(calls.as_bytes(), ParseLimits::default()));
    // Events past the limit on events.
    assert!(incomplete(
        calls.as_bytes(),
        ParseLimits {
            events: 2,
            ..ParseLimits::default()
        }
    ));
    // A line over the limit on lines.
    assert!(incomplete(
        format!("{calls}2.000000 write(1, \"{}\", 1) = 1\n", "a".repeat(500)).as_bytes(),
        ParseLimits {
            line_bytes: 200,
            ..ParseLimits::default()
        }
    ));
    // A line that is not UTF-8.
    let mut bytes = calls.as_bytes().to_vec();
    bytes.extend_from_slice(b"2.000000 openat(AT_FDCWD, \"\xff\xfe\", O_RDONLY) = 3\n");
    assert!(incomplete(&bytes, ParseLimits::default()));
    // Reading stopped at the limit on bytes of log.
    assert!(incomplete(
        calls.as_bytes(),
        ParseLimits {
            text_bytes: 30,
            ..ParseLimits::default()
        }
    ));

    // Logs of threads past the limit on logs.
    let directory = tempfile::tempdir().expect("temporary directory");
    for tid in 1..=3 {
        std::fs::write(
            directory.path().join(format!("trace.{tid}")),
            format!("{tid}.000000 getpid() = {tid}\n"),
        )
        .expect("write");
    }
    let report = |logs: usize| {
        let log = read_logs(
            &directory.path().join("trace"),
            ParseLimits {
                logs,
                ..ParseLimits::default()
            },
        )
        .expect("log");
        build_trace_report(log, &mut Files::default())
    };
    assert!(report(2).alarms_incomplete);
    assert!(!report(3).alarms_incomplete);
}

#[test]
fn events_are_kept_from_a_bounded_part_of_the_log() {
    // Ten calls with one stack line each, 60 bytes the pair; reading
    // stops once 150 bytes are read.
    let mut text = String::new();
    for index in 0..10 {
        text.push_str(&format!("{index}.000000 getpid() = 1\n"));
        text.push_str(" > /lib/libc.so.6(getpid+0x5) [0x100]\n");
    }
    let line = "0.000000 getpid() = 1\n > /lib/libc.so.6(getpid+0x5) [0x100]\n".len() as u64;
    let log = read_text(
        &text,
        ParseLimits {
            text_bytes: 2 * line + 30,
            ..ParseLimits::default()
        },
    )
    .expect("log");
    // Three calls with their stacks: the line that crosses the limit is
    // read whole, and nothing after it is read or counted as left out.
    assert_eq!(log.bytes, 3 * line);
    assert_eq!(log.events.len(), 3);
    assert_eq!(
        log.events
            .iter()
            .map(|event| event.frames.len())
            .collect::<Vec<_>>(),
        [1, 1, 1]
    );
    assert_eq!((log.dropped_events, log.dropped_frames), (0, 0));
    assert_eq!(log.text_limit_reached, Some(2 * line + 30));
    let report = build_trace_report(log, &mut Files::default());
    assert!(
        report
            .notes
            .iter()
            .any(|note| note.contains("reading stopped at the limit")),
        "{:?}",
        report.notes
    );

    // A log within the limit says nothing of it.
    let log = read_text(&text, ParseLimits::default()).expect("log");
    assert_eq!((log.events.len(), log.text_limit_reached), (10, None));
}

#[test]
fn the_function_names_of_one_trace_are_limited_by_the_size_of_the_log() {
    use damsel_observe::{FUNCTION_NAME_BUDGET, trace_name_budget};
    // A file can give a function a name as long as the file, and the
    // line of a frame in the log is short: the names a report holds are
    // held to the size of the log, 64 MiB at least.
    assert_eq!(trace_name_budget(0), FUNCTION_NAME_BUDGET);
    assert_eq!(trace_name_budget(1 << 30), 1 << 30);

    const MIB: usize = 1 << 20;
    let mut files = Files::default();
    files.images.insert(
        "/opt/app".to_string(),
        (
            ModuleImage {
                layout: ModuleLayout {
                    segments: vec![segment(0x1000, 0x1000, 0x1000, true)],
                },
                // 100 functions of 16 bytes, each with a name of 1 MiB.
                symbols: SymbolIndex::from_entries(
                    (0..100u64).map(|index| (0x1000 + index * 0x10, 0x10, "n".repeat(MIB))),
                    [(0x1000, 0x2000)],
                ),
                build_id: None,
            },
            None,
        ),
    );
    let mut text = String::new();
    for index in 0..100 {
        // Two frames in each function: a name is held and counted once.
        let offset = 0x1000 + index * 0x10 + 4;
        text.push_str(&format!(
            "{index}.000000 getpid() = 1\n > /opt/app() [{offset:#x}]\n > /opt/app() [{offset:#x}]\n"
        ));
    }
    let report = build_trace_report(
        read_text(&text, ParseLimits::default()).expect("log"),
        &mut files,
    );
    let frames: Vec<_> = report
        .events
        .iter()
        .flat_map(|event| event.frames.iter())
        .collect();
    assert_eq!(frames.len(), 200);
    assert!(frames.iter().all(|frame| {
        report
            .function_of(frame)
            .is_some_and(|(function, offset)| offset == 4 && function.address % 0x10 == 0)
    }));
    let functions = &report.functions;
    assert_eq!(functions.len(), 100);
    let held: usize = functions
        .iter()
        .filter_map(|function| function.name.as_ref())
        .map(String::len)
        .sum();
    assert_eq!(held, 64 * MIB);
    assert_eq!(
        functions
            .iter()
            .filter(|function| function.name_left_out && function.name.is_none())
            .count(),
        36
    );
    assert_eq!(report.name_budget, FUNCTION_NAME_BUDGET);
    assert!(
        report
            .notes
            .contains(&damsel_observe::frame_names_left_out_note(
                36,
                FUNCTION_NAME_BUDGET
            )),
        "{:?}",
        report.notes
    );
    assert!(
        damsel_observe::frame_names_left_out_note(1, 64 << 20)
            .starts_with("1 function name left out: the names of one trace are limited to 64 MiB")
    );
}

#[test]
fn strace_s_own_name_is_checked_against_every_symbol_of_that_name() {
    let symbols = SymbolIndex::from_entries(
        [
            (0x1000, 0x10, "once".to_string()),
            (0x2000, 0x10, "twice".to_string()),
            (0x3000, 0x10, "twice".to_string()),
            // A second name of the function at 0x1000, and the same
            // name once more, as a file lists it in two tables.
            (0x1000, 0x10, "__once".to_string()),
            (0x1000, 0x10, "once".to_string()),
        ],
        [(0x1000, 0x4000)],
    );
    assert_eq!(symbols.name_starts_at("once", 0x1000), Some(true));
    assert_eq!(symbols.name_starts_at("__once", 0x1000), Some(true));
    assert_eq!(symbols.name_starts_at("once", 0x2000), Some(false));
    assert_eq!(symbols.name_starts_at("twice", 0x2000), Some(true));
    assert_eq!(symbols.name_starts_at("twice", 0x3000), Some(true));
    assert_eq!(symbols.name_starts_at("twice", 0x1000), Some(false));
    assert_eq!(symbols.name_starts_at("never", 0x1000), None);
    assert_eq!(SymbolIndex::default().name_starts_at("once", 0x1000), None);
    // The address lookup still gives one name for an address.
    assert_eq!(
        symbols.lookup(0x1004).map(|hit| hit.name),
        Some("__once".to_string())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_log_that_is_not_a_regular_file_is_not_opened() {
    // A pipe with no writer: opening it for reading would wait for
    // ever, so this test ends only when the pipe is not opened.
    let directory = tempfile::tempdir().expect("temporary directory");
    let pipe = directory.path().join("trace.7");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("mkfifo");
    assert!(made.success());
    // As the log of thread 7 of the prefix `trace`.
    let error =
        read_logs(&directory.path().join("trace"), ParseLimits::default()).expect_err("refused");
    assert!(error.to_string().contains("not a regular file"), "{error}");
    // Named itself, it is no log and no prefix of logs.
    read_logs(&pipe, ParseLimits::default()).expect_err("refused");
}

#[test]
fn the_logs_of_threads_past_the_limit_are_counted_and_not_read() {
    let directory = tempfile::tempdir().expect("temporary directory");
    for tid in 1..=5 {
        std::fs::write(
            directory.path().join(format!("trace.{tid}")),
            format!("{tid}.000000 getpid() = {tid}\n"),
        )
        .expect("write");
    }
    let log = read_logs(
        &directory.path().join("trace"),
        ParseLimits {
            logs: 3,
            ..ParseLimits::default()
        },
    )
    .expect("log");
    assert_eq!(log.dropped_logs, 2);
    assert_eq!(
        log.events.iter().map(|event| event.tid).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    let report = build_trace_report(log, &mut Files::default());
    assert!(
        report
            .notes
            .iter()
            .any(|note| note.contains("the logs of 2 threads past the limit")),
        "{:?}",
        report.notes
    );
}

#[test]
fn the_classes_of_calls_map_to_strace_sets_and_nothing_else_is_passed_on() {
    assert_eq!(
        trace_set(&["memory".to_string(), "getpid".to_string()]).expect("set"),
        Some("%memory,getpid".to_string())
    );
    assert_eq!(trace_set(&["all".to_string()]).expect("set"), None);
    for bad in ["!mmap", "/re/", "%memory", "a;b", "", "Mmap"] {
        assert!(trace_set(&[bad.to_string()]).is_err(), "{bad} was accepted");
    }
}

#[test]
fn stack_support_is_read_from_the_version_text() {
    assert!(strace_has_stacks(
        "strace -- version 6.8\nCopyright\n\nOptional features enabled: stack-trace=libunwind stack-demangle m32-mpers\n"
    ));
    assert!(!strace_has_stacks(
        "strace -- version 6.8\nOptional features enabled: m32-mpers mx32-mpers\n"
    ));
}
