//! Samples placed in modules and functions, heat and coverage: on the
//! recorded output of `fixtures/perf-6.8` and the images of the files
//! it names (`nm` and `readelf` of the programs, see the README), and
//! on small texts for the rest.

use damsel_observe::heat::{FunctionSource, HeatLimits, HeatReport, ProjectFunction, build_heat};
use damsel_observe::perf::{PerfLimits, Profile, parse_script};
use damsel_observe::{
    LoadSegment, ModuleImage, ModuleLayout, NameSource, ProjectUse, SymbolIndex, TraceFile,
    TraceFileLoader,
};
use std::collections::HashMap;
use std::path::Path;

fn read(name: &str) -> Profile {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/perf-6.8")
        .join(name);
    let file = std::fs::File::open(path).expect("fixture");
    parse_script(std::io::BufReader::new(file), PerfLimits::default()).expect("parse")
}

fn segment(address: u64, file_offset: u64, file_size: u64, executable: bool) -> LoadSegment {
    LoadSegment {
        address,
        file_offset,
        file_size,
        executable,
    }
}

/// `/work/t` of the fixtures: a non-PIE program with five functions.
fn t_image() -> ModuleImage {
    ModuleImage {
        layout: ModuleLayout {
            segments: vec![
                segment(0x400000, 0, 0x500, false),
                segment(0x401000, 0x1000, 0x259, true),
                segment(0x402000, 0x2000, 0x15c, false),
                segment(0x403df8, 0x2df8, 0x228, false),
            ],
        },
        symbols: SymbolIndex::from_entries(
            [
                (0x401050, 38, "_start".to_string()),
                (0x401136, 73, "hot".to_string()),
                (0x40117f, 66, "warm".to_string()),
                (0x4011c1, 15, "never".to_string()),
                (0x4011d0, 123, "main".to_string()),
            ],
            [(0x401000, 0x401259)],
        ),
        build_id: None,
    }
}

/// `/work/ms` of the fixtures: the same kind of program, stripped.
fn ms_image() -> ModuleImage {
    ModuleImage {
        layout: ModuleLayout {
            segments: vec![
                segment(0, 0, 0x888, false),
                segment(0x1000, 0x1000, 0x505, true),
                segment(0x2000, 0x2000, 0x1d4, false),
                segment(0x3d68, 0x2d68, 0x2b0, false),
            ],
        },
        symbols: SymbolIndex::default(),
        build_id: None,
    }
}

#[derive(Default)]
struct Files {
    images: HashMap<String, ModuleImage>,
    asked: Vec<String>,
}

impl TraceFileLoader for Files {
    fn load(&mut self, path: &str) -> TraceFile {
        self.asked.push(path.to_string());
        match self.images.get(path) {
            Some(image) => TraceFile {
                state: "read",
                detail: None,
                image: Some(image.clone()),
                changed_us: None,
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

fn files(images: &[(&str, ModuleImage)]) -> Files {
    Files {
        images: images
            .iter()
            .map(|(path, image)| ((*path).to_string(), image.clone()))
            .collect(),
        asked: Vec::new(),
    }
}

fn heat(profile: &Profile, loader: &mut Files) -> HeatReport {
    build_heat(profile, loader, None, HeatLimits::default())
}

fn function<'a>(report: &'a HeatReport, name: &str) -> &'a damsel_observe::heat::HeatFunction {
    report
        .functions
        .iter()
        .find(|function| function.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no function {name}: {:?}", report.functions))
}

#[test]
fn the_function_that_ran_most_is_first_and_the_one_that_never_ran_is_not_there() {
    let profile = read("callgraph-nopie.txt");
    let report = heat(&profile, &mut files(&[("/work/t", t_image())]));
    assert_eq!(report.samples, 66);
    assert_eq!(report.event.as_deref(), Some("cpu-clock"));

    let first = &report.functions[0];
    assert_eq!(first.name.as_deref(), Some("hot"));
    assert_eq!(first.address, 0x401136);
    assert_eq!(first.self_samples, 58);
    assert_eq!(first.source, NameSource::ElfSymbols);
    assert_eq!(function(&report, "warm").self_samples, 8);
    // `main` is on every stack and holds no sample of its own.
    let main = function(&report, "main");
    assert_eq!(main.self_samples, 0);
    assert_eq!(main.total_samples, 66);
    assert_eq!(function(&report, "hot").total_samples, 58);
    assert!(
        report
            .functions
            .iter()
            .all(|function| function.name.as_deref() != Some("never"))
    );
    // Percent of all samples, to two places.
    assert_eq!(first.self_percent, 87.88);
    assert_eq!(main.total_percent, 100.0);
}

#[test]
fn coverage_counts_the_functions_sampled_against_the_functions_the_file_has() {
    let profile = read("callgraph-nopie.txt");
    let report = heat(&profile, &mut files(&[("/work/t", t_image())]));
    let module = report
        .modules
        .iter()
        .find(|module| module.path == "/work/t")
        .expect("module");
    assert_eq!(module.state, "read");
    assert_eq!(module.functions_known, Some(5));
    assert_eq!(module.known_from, Some("symbols"));
    // hot, warm, main and _start (on every stack, the end of the chain).
    assert_eq!(module.functions_sampled, 4);
    assert_eq!(module.coverage_percent, Some(80.0));
    assert_eq!(module.self_samples, 66);
}

#[test]
fn a_module_that_cannot_be_read_is_listed_with_its_state_and_its_samples_are_not_placed() {
    let profile = read("callgraph-nopie.txt");
    let mut none = files(&[]);
    let report = heat(&profile, &mut none);
    assert!(report.functions.is_empty());
    let module = report
        .modules
        .iter()
        .find(|module| module.path == "/work/t")
        .expect("module");
    assert_eq!(module.state, "deleted");
    assert_eq!(module.functions_known, None);
    let unplaced = report
        .unplaced
        .iter()
        .find(|entry| entry.reason == "deleted")
        .expect("unplaced for the state of the file");
    assert_eq!(unplaced.samples, 66);
    // Each file is asked for once, however many frames are in it.
    assert_eq!(
        none.asked.iter().filter(|path| *path == "/work/t").count(),
        1
    );
}

#[test]
fn a_stripped_file_has_samples_in_the_module_and_none_in_a_function() {
    let profile = read("threads-kernel-stripped-pie.txt");
    let mut loader = files(&[("/work/ms", ms_image())]);
    let report = heat(&profile, &mut loader);
    assert_eq!(report.samples, 48);
    let module = report
        .modules
        .iter()
        .find(|module| module.path == "/work/ms")
        .expect("module");
    assert!(module.self_samples > 0);
    assert_eq!(module.functions_known, Some(0));
    assert_eq!(module.samples_without_function, module.self_samples);
    assert!(report.functions.is_empty());
    // The samples in libc (not on this machine's path list of files) and
    // in the kernel are said to be there, by reason.
    let reasons: Vec<&str> = report
        .unplaced
        .iter()
        .map(|entry| entry.reason.as_str())
        .collect();
    assert!(reasons.contains(&"deleted"), "{reasons:?}");
    let placed: u64 = report
        .modules
        .iter()
        .map(|module| module.self_samples)
        .sum();
    let unplaced: u64 = report.unplaced.iter().map(|entry| entry.samples).sum();
    assert_eq!(placed + unplaced, report.samples);
}

#[test]
fn threads_are_listed_with_their_samples() {
    let profile = read("threads-kernel-stripped-pie.txt");
    let report = heat(&profile, &mut files(&[]));
    assert_eq!(report.thread_count, 2);
    let by_tid: HashMap<u32, u64> = report
        .threads
        .iter()
        .map(|thread| (thread.tid, thread.samples))
        .collect();
    assert_eq!(by_tid[&9442], 32);
    assert_eq!(by_tid[&9444], 16);
}

/// What a project says: three functions of `/work/ms`.
struct Project {
    asked: usize,
    used: bool,
}

impl FunctionSource for Project {
    fn project_of(&mut self, module: &str) -> Option<ProjectUse> {
        (module == "/work/ms").then(|| ProjectUse {
            path: "/work/ms.damsel".to_string(),
            used: self.used,
            identity: "unverified",
            detail: None,
        })
    }

    fn function_at(
        &mut self,
        _module: &str,
        address: u64,
    ) -> Result<Option<ProjectFunction>, String> {
        self.asked += 1;
        Ok([
            (0x1292, 0x49, Some("worker_loop")),
            (0x12db, 0x8e, None),
            (0x1369, 0x9d, Some("write_zeros")),
        ]
        .into_iter()
        .find(|(start, size, _)| (*start..*start + *size).contains(&address))
        .map(|(start, _, name)| ProjectFunction {
            start,
            name: name.map(str::to_string),
        }))
    }

    fn function_count(&mut self, _module: &str) -> Result<Option<u64>, String> {
        Ok(Some(5))
    }
}

#[test]
fn a_project_gives_the_functions_of_a_stripped_file_their_names_and_its_count() {
    let profile = read("threads-kernel-stripped-pie.txt");
    let mut project = Project {
        asked: 0,
        used: true,
    };
    let report = build_heat(
        &profile,
        &mut files(&[("/work/ms", ms_image())]),
        Some(&mut project),
        HeatLimits::default(),
    );
    let worker = function(&report, "worker_loop");
    assert_eq!(worker.address, 0x1292);
    assert_eq!(worker.source, NameSource::Project);
    assert!(worker.self_samples > 0);
    // A function the project has no name for is listed by its address.
    assert!(
        report
            .functions
            .iter()
            .any(|function| function.name.is_none() && function.address == 0x12db)
    );
    let module = report
        .modules
        .iter()
        .find(|module| module.path == "/work/ms")
        .expect("module");
    assert_eq!(module.functions_known, Some(5));
    assert_eq!(module.known_from, Some("project"));
    assert!(module.functions_sampled >= 2 && module.functions_sampled <= 3);
    assert!(module.project.as_ref().is_some_and(|project| project.used));
    // The project is asked once for an address, however many samples.
    assert!(project.asked <= profile.frames.len());
}

#[test]
fn a_project_that_is_not_used_leaves_the_symbols_and_is_listed() {
    let profile = read("callgraph-nopie.txt");
    let mut project = Project {
        asked: 0,
        used: false,
    };
    let report = build_heat(
        &profile,
        &mut files(&[("/work/ms", ms_image()), ("/work/t", t_image())]),
        Some(&mut project),
        HeatLimits::default(),
    );
    assert_eq!(project.asked, 0);
    assert_eq!(function(&report, "hot").source, NameSource::ElfSymbols);
}

#[test]
fn functions_are_limited_and_the_samples_past_the_limit_are_counted() {
    let profile = read("callgraph-nopie.txt");
    let report = build_heat(
        &profile,
        &mut files(&[("/work/t", t_image())]),
        None,
        HeatLimits {
            functions: 1,
            ..HeatLimits::default()
        },
    );
    assert_eq!(report.functions.len(), 1);
    assert!(
        report
            .unplaced
            .iter()
            .any(|entry| entry.reason == "function_limit" && entry.samples > 0),
        "{:?}",
        report.unplaced
    );
    assert!(report.notes.iter().any(|note| note.contains("function")));
}

#[test]
fn files_are_limited_and_the_frames_past_the_limit_are_counted() {
    let profile = read("threads-kernel-stripped-pie.txt");
    let mut loader = files(&[("/work/ms", ms_image())]);
    let report = build_heat(
        &profile,
        &mut loader,
        None,
        HeatLimits {
            files: 0,
            ..HeatLimits::default()
        },
    );
    assert!(loader.asked.is_empty());
    assert!(
        report
            .unplaced
            .iter()
            .any(|entry| entry.reason == "file_limit")
    );
}

#[test]
fn an_offset_outside_every_segment_is_not_placed() {
    let text = "prog 1/1 1.000000: 1 cpu-clock: \n\t   401000 (/work/t+0x9000)\n";
    let profile = parse_script(text.as_bytes(), PerfLimits::default()).expect("parse");
    let report = heat(&profile, &mut files(&[("/work/t", t_image())]));
    assert!(
        report
            .unplaced
            .iter()
            .any(|entry| entry.reason == "outside_segments" && entry.samples == 1),
        "{:?}",
        report.unplaced
    );
}

#[test]
fn a_relative_path_is_not_opened() {
    let text = "prog 1/1 1.000000: 1 cpu-clock: \n\t   401000 (rel/x+0x1000)\n";
    let profile = parse_script(text.as_bytes(), PerfLimits::default()).expect("parse");
    let mut loader = files(&[("rel/x", t_image())]);
    let report = heat(&profile, &mut loader);
    assert!(loader.asked.is_empty());
    assert!(
        report
            .unplaced
            .iter()
            .any(|entry| entry.reason == "path_relative")
    );
}

#[test]
fn the_input_that_was_not_understood_and_the_limits_that_were_hit_are_in_the_notes() {
    let text = "junk\nprog 1/1 1.000000: 1 cpu-clock: \n\t   401000 (/work/t+0x1000)\n";
    let profile = parse_script(
        text.as_bytes(),
        PerfLimits {
            samples: 1,
            ..PerfLimits::default()
        },
    )
    .expect("parse");
    let report = heat(&profile, &mut files(&[("/work/t", t_image())]));
    assert_eq!(report.unknown_lines, 1);
    assert!(
        report
            .notes
            .iter()
            .any(|note| note.contains("not understood"))
    );
    let text = "prog 1/1 1.000000: 1 cpu-clock: \n\t   401000 (/work/t+0x1000)\nprog 1/1 1.000001: 1 cpu-clock: \n\t   401000 (/work/t+0x1000)\n";
    let profile = parse_script(
        text.as_bytes(),
        PerfLimits {
            samples: 1,
            ..PerfLimits::default()
        },
    )
    .expect("parse");
    let report = heat(&profile, &mut files(&[("/work/t", t_image())]));
    assert_eq!(report.stopped, Some("samples"));
    assert!(report.notes.iter().any(|note| note.contains("stopped")));
}

#[test]
fn event_names_cut_are_counted_by_line_and_names_that_share_their_start_are_said_to_be_one() {
    let same = "e".repeat(128);
    let mut text = String::new();
    for (at, suffix) in ["A", "A", "B"].iter().enumerate() {
        text.push_str(&format!(
            "prog 1/1 1.00000{at}: 1 {same}{suffix}: \n\t   401000 (/work/t+0x1000)\n\n"
        ));
    }
    let profile = parse_script(text.as_bytes(), PerfLimits::default()).expect("parse");
    let report = heat(&profile, &mut files(&[("/work/t", t_image())]));
    assert_eq!(report.samples, 3, "{:?}", report.notes);
    assert!(
        report
            .notes
            .iter()
            .any(|note| note.contains("on 3 sample lines")),
        "{:?}",
        report.notes
    );
    assert!(
        report
            .notes
            .iter()
            .any(|note| note.contains("share their first 128 bytes")),
        "{:?}",
        report.notes
    );
}

#[test]
fn an_empty_profile_is_a_report_of_no_samples_and_a_note() {
    let profile = parse_script(&b""[..], PerfLimits::default()).expect("parse");
    let report = heat(&profile, &mut files(&[]));
    assert_eq!(report.samples, 0);
    assert!(report.functions.is_empty());
    assert!(report.notes.iter().any(|note| note.contains("no samples")));
}

/// `/work/noret` of `noreturn-call.txt`: `caller` ends in a call to
/// `spin`, which does not return, and `victim`, which is never called,
/// starts at the return address of that call.
fn noret_image() -> ModuleImage {
    ModuleImage {
        layout: ModuleLayout {
            segments: vec![
                segment(0x400000, 0, 0x500, false),
                segment(0x401000, 0x1000, 0x1a9, true),
                segment(0x402000, 0x2000, 0x140, false),
                segment(0x403df8, 0x2df8, 0x228, false),
            ],
        },
        symbols: SymbolIndex::from_entries(
            [
                (0x401050, 44, "main".to_string()),
                (0x401166, 27, "spin".to_string()),
                (0x401181, 13, "caller".to_string()),
                (0x40118e, 12, "victim".to_string()),
            ],
            [(0x401000, 0x4011a9)],
        ),
        build_id: None,
    }
}

#[test]
fn a_caller_is_looked_up_at_its_call_not_at_the_return_address() {
    // The call to `spin` is the last instruction of `caller`: its return
    // address is the first byte of `victim`, which never ran.
    let profile = read("noreturn-call.txt");
    let report = heat(&profile, &mut files(&[("/work/noret", noret_image())]));
    assert!(report.samples > 50, "{}", report.samples);
    let spin = function(&report, "spin");
    // One sample of the run was in the kernel, called from `spin`.
    assert_eq!(spin.total_samples, report.samples);
    assert!(spin.self_samples + 1 >= report.samples, "{spin:?}");
    let caller = function(&report, "caller");
    assert_eq!(caller.total_samples, report.samples);
    assert_eq!(caller.self_samples, 0);
    assert_eq!(function(&report, "main").total_samples, report.samples);
    assert!(
        report
            .functions
            .iter()
            .all(|function| function.name.as_deref() != Some("victim")),
        "a function that never ran is listed: {:?}",
        report.functions
    );
    // Four functions known, three sampled: `victim` is not.
    let module = &report.modules[0];
    assert_eq!(module.functions_known, Some(4));
    assert_eq!(module.functions_sampled, 3);
}

#[test]
fn the_first_user_frame_after_kernel_frames_is_where_the_thread_was_not_a_return_address() {
    // The thread was interrupted in the kernel at the very first
    // instruction of `caller`: that address is exact, so the function
    // before it is not the one that ran.
    let text = "p 1/1 1.000001: 1 cpu-clock: \n\tffffffff81000000 ([kernel.kallsyms])\n\t  401181 (/work/noret+0x1181)\n\t  401050 (/work/noret+0x1050)\n\n";
    let profile = parse_script(text.as_bytes(), PerfLimits::default()).expect("parse");
    let report = heat(&profile, &mut files(&[("/work/noret", noret_image())]));
    assert_eq!(function(&report, "caller").total_samples, 1);
    assert!(
        report
            .functions
            .iter()
            .all(|function| function.name.as_deref() != Some("spin"))
    );
}

#[test]
fn a_recursive_function_is_counted_once_in_total_and_its_self_samples_once() {
    // hot -> hot -> hot, called from main; the sample is in the innermost.
    let text = "p 1/1 1.000001: 1 cpu-clock: \n\t  401140 (/work/t+0x1140)\n\t  401150 (/work/t+0x1150)\n\t  401150 (/work/t+0x1150)\n\t  4011e0 (/work/t+0x11e0)\n\n";
    let text = text.repeat(3);
    let profile = parse_script(text.as_bytes(), PerfLimits::default()).expect("parse");
    let report = heat(&profile, &mut files(&[("/work/t", t_image())]));
    assert_eq!(report.samples, 3);
    let hot = function(&report, "hot");
    assert_eq!(hot.self_samples, 3);
    assert_eq!(hot.total_samples, 3);
    assert_eq!(hot.total_percent, 100.0);
    assert_eq!(function(&report, "main").total_samples, 3);
}

/// A project that fails every time it is asked for a function.
struct Failing;

impl FunctionSource for Failing {
    fn project_of(&mut self, _module: &str) -> Option<ProjectUse> {
        Some(ProjectUse {
            path: "/p.damsel".to_string(),
            used: true,
            identity: "unverified",
            detail: None,
        })
    }

    fn function_at(&mut self, _: &str, address: u64) -> Result<Option<ProjectFunction>, String> {
        Err(format!("broken at {address:#x}"))
    }

    fn function_count(&mut self, _module: &str) -> Result<Option<u64>, String> {
        Ok(Some(5))
    }
}

#[test]
fn a_project_that_fails_is_told_as_a_count_and_the_first_message() {
    let profile = read("callgraph-nopie.txt");
    let report = build_heat(
        &profile,
        &mut files(&[("/work/t", t_image())]),
        Some(&mut Failing),
        HeatLimits::default(),
    );
    let note = report
        .notes
        .iter()
        .find(|note| note.contains("project failed"))
        .unwrap_or_else(|| panic!("{:?}", report.notes));
    assert!(note.contains("broken at"), "{note}");
    assert_eq!(note.matches("broken at").count(), 1, "{note}");
}
