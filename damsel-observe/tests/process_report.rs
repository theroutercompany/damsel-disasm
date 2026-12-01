//! The report of a process, built from a captured snapshot.
//!
//! The memory map is the text a Linux 6.18 x86_64 kernel printed for a
//! running `sleep` of GNU coreutils 9.4 on Ubuntu 24.04, whole. The
//! thread is what its `syscall` and `stat` files held at that moment.
//! The segment tables are what `readelf -lW` printed for the two files,
//! and the symbol is what `nm -D -S` printed for the C library. Lines
//! marked "edited" were added by hand to show a case the program does
//! not have.

use damsel_observe::procfs::parse_maps;
use damsel_observe::{
    BlockedSyscall, FileState, LoadSegment, MemoryRegion, ModuleFile, ModuleImage, ModuleLayout,
    ModuleLoader, NameSource, ProcessReport, ProcessSnapshot, SymbolIndex, ThreadActivity,
    ThreadSnapshot, ThreadState, build_report,
};

const SLEEP: &str = "/usr/bin/sleep";
const LIBC: &str = "/usr/lib/x86_64-linux-gnu/libc.so.6";
const LOADER: &str = "/usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2";

const MAPS: &str = "\
55e0e1176000-55e0e1178000 r--p 00000000 fe:00 200956                     /usr/bin/sleep
55e0e1178000-55e0e117c000 r-xp 00002000 fe:00 200956                     /usr/bin/sleep
55e0e117c000-55e0e117d000 r--p 00006000 fe:00 200956                     /usr/bin/sleep
55e0e117d000-55e0e117e000 r--p 00007000 fe:00 200956                     /usr/bin/sleep
55e0e117e000-55e0e117f000 rw-p 00008000 fe:00 200956                     /usr/bin/sleep
55e0eb991000-55e0eb9b2000 rw-p 00000000 00:00 0                          [heap]
7f50fd800000-7f50fd828000 r--p 00000000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f50fd828000-7f50fd9b1000 r-xp 00028000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f50fd9b1000-7f50fda00000 r--p 001b1000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f50fda00000-7f50fda04000 r--p 001ff000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f50fda04000-7f50fda06000 rw-p 00203000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f50fda06000-7f50fda13000 rw-p 00000000 00:00 0 
7f50fda4d000-7f50fda50000 rw-p 00000000 00:00 0 
7f50fda5c000-7f50fda5e000 rw-p 00000000 00:00 0 
7f50fda5e000-7f50fda62000 r--p 00000000 00:00 0                          [vvar]
7f50fda62000-7f50fda64000 r--p 00000000 00:00 0                          [vvar_vclock]
7f50fda64000-7f50fda66000 r-xp 00000000 00:00 0                          [vdso]
7f50fda66000-7f50fda67000 r--p 00000000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7f50fda67000-7f50fda92000 r-xp 00001000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7f50fda92000-7f50fda9c000 r--p 0002c000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7f50fda9c000-7f50fda9e000 r--p 00036000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7f50fda9e000-7f50fdaa0000 rw-p 00038000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7ffe34027000-7ffe3404b000 rw-p 00000000 00:00 0                          [stack]
ffffffffff600000-ffffffffff601000 --xp 00000000 00:00 0                  [vsyscall]
";

/// Edited: three mappings a program that generates or unpacks code can
/// have. They go between the heap and the C library.
const GENERATED_CODE: &str = "\
7f50fc000000-7f50fc010000 rwxp 00000000 00:00 0 
7f50fc020000-7f50fc021000 r-xp 00000000 00:00 0 
7f50fc030000-7f50fc032000 rwxs 00000000 00:01 2053                       /memfd:code (deleted)
";

/// `clock_nanosleep`, 0x5a bytes in: where the capture's thread waits.
const WAITING_AT: u64 = 0x7f50_fd8e_cb3a;

fn segment(file_offset: u64, address: u64, file_size: u64, executable: bool) -> LoadSegment {
    LoadSegment {
        address,
        file_offset,
        file_size,
        executable,
    }
}

fn libc_image() -> ModuleImage {
    ModuleImage {
        layout: ModuleLayout {
            segments: vec![
                segment(0x000000, 0x000000, 0x027390, false),
                segment(0x028000, 0x028000, 0x188039, true),
                segment(0x1b1000, 0x1b1000, 0x04e0e2, false),
                segment(0x1ffc60, 0x200c60, 0x004a68, false),
            ],
        },
        symbols: SymbolIndex::from_entries(
            [(0xecae0, 0x1f7, "clock_nanosleep".to_string())],
            [(0x28000, 0x1b0039)],
        ),
        build_id: Some("8cebda42d140fc2b09639f8b13a5d5f2e617ef09".to_string()),
    }
}

fn sleep_image() -> ModuleImage {
    ModuleImage {
        layout: ModuleLayout {
            segments: vec![
                segment(0x000000, 0x000000, 0x0012c0, false),
                segment(0x002000, 0x002000, 0x0036b1, true),
                segment(0x006000, 0x006000, 0x000e00, false),
                segment(0x007bd0, 0x007bd0, 0x0004c8, false),
            ],
        },
        symbols: SymbolIndex::default(),
        build_id: None,
    }
}

/// Answers from a table, and records which paths were asked for.
#[derive(Default)]
struct Files {
    libc: Option<FileState>,
    asked: Vec<String>,
}

impl ModuleLoader for Files {
    fn load(&mut self, path: &str, region: &MemoryRegion) -> ModuleFile {
        assert_eq!(region.file_path(), Some(path));
        assert!(!region.deleted, "asked for a deleted file: {path}");
        self.asked.push(path.to_string());
        match path {
            SLEEP => ModuleFile {
                state: FileState::Same,
                opened_at: Some(format!("/proc/4272/root{path}")),
                detail: None,
                image: Some(sleep_image()),
            },
            LIBC => match self.libc.unwrap_or(FileState::Same) {
                FileState::Same => ModuleFile {
                    state: FileState::Same,
                    opened_at: Some(path.to_string()),
                    detail: None,
                    image: Some(libc_image()),
                },
                state => ModuleFile {
                    state,
                    opened_at: None,
                    detail: Some("inode 7 at the path, inode 201390 mapped".to_string()),
                    image: None,
                },
            },
            LOADER => ModuleFile {
                state: FileState::Unreadable,
                opened_at: None,
                detail: Some("permission denied".to_string()),
                image: None,
            },
            other => panic!("unexpected module {other}"),
        }
    }
}

fn waiting_thread(tid: u32, program_counter: u64) -> ThreadSnapshot {
    ThreadSnapshot {
        tid,
        name: "sleep".to_string(),
        state: ThreadState::Sleeping,
        user_ticks: 3,
        system_ticks: 1,
        minor_faults: 129,
        major_faults: 0,
        voluntary_switches: Some(1),
        involuntary_switches: Some(0),
        activity: ThreadActivity::InSyscall(BlockedSyscall {
            number: 230,
            arguments: [0, 0, 0x7ffe_3404_6e90, 0x7ffe_3404_6e80, 0, 0],
            stack_pointer: 0x7ffe_3404_6dc0,
            program_counter,
        }),
    }
}

fn with_generated_code() -> String {
    MAPS.replacen(
        "7f50fd800000-",
        &format!("{GENERATED_CODE}7f50fd800000-"),
        1,
    )
}

fn taken(maps: &str, threads: Vec<ThreadSnapshot>) -> ProcessSnapshot {
    ProcessSnapshot {
        pid: 4272,
        regions: parse_maps(maps).expect("captured maps parse"),
        threads,
        notes: Vec::new(),
    }
}

fn module<'a>(report: &'a ProcessReport, path: &str) -> &'a damsel_observe::ModuleReport {
    report
        .modules
        .iter()
        .find(|module| module.path == path)
        .unwrap_or_else(|| panic!("no module {path}"))
}

#[test]
fn a_waiting_thread_is_placed_in_its_module_and_symbol() {
    let mut files = Files::default();
    let report = build_report(
        &taken(MAPS, vec![waiting_thread(4272, WAITING_AT)]),
        &mut files,
    );

    assert_eq!(report.pid, 4272);
    assert_eq!(report.name, "sleep");
    assert_eq!(report.threads.len(), 1);
    let thread = &report.threads[0];
    assert_eq!(thread.tid, 4272);
    assert_eq!(thread.state, ThreadState::Sleeping);
    assert_eq!((thread.user_ticks, thread.system_ticks), (3, 1));
    assert_eq!(thread.activity, "in_syscall");
    assert_eq!(thread.syscall, Some(230));
    assert_eq!(thread.program_counter, Some(WAITING_AT));
    let place = thread.place.as_ref().expect("a waiting thread has a place");
    assert_eq!(place.module.as_deref(), Some(LIBC));
    assert_eq!(place.static_address, Some(0xecb3a));
    assert_eq!(place.unresolved, None);
    let function = place.function.as_ref().expect("the address is in a symbol");
    assert_eq!(function.name.as_deref(), Some("clock_nanosleep"));
    assert_eq!(function.address, 0xecae0);
    assert_eq!(function.offset, 0x5a);
    assert_eq!(function.source, NameSource::ElfSymbols);
}

#[test]
fn every_mapped_file_is_a_module_with_its_extent_and_load_bias() {
    let mut files = Files::default();
    let report = build_report(
        &taken(MAPS, vec![waiting_thread(4272, WAITING_AT)]),
        &mut files,
    );

    // In address order, each file asked for once.
    assert_eq!(
        report
            .modules
            .iter()
            .map(|module| module.path.as_str())
            .collect::<Vec<_>>(),
        [SLEEP, LIBC, LOADER]
    );
    assert_eq!(files.asked, [SLEEP, LIBC, LOADER]);

    let libc = module(&report, LIBC);
    assert_eq!((libc.start, libc.end), (0x7f50_fd80_0000, 0x7f50_fda0_6000));
    assert_eq!(libc.mappings, 5);
    assert_eq!(libc.mapped_bytes, 0x20_6000);
    assert_eq!(libc.file, FileState::Same);
    assert!(libc.image);
    assert_eq!(libc.load_biases, [0x7f50_fd80_0000]);
    assert_eq!(
        libc.build_id.as_deref(),
        Some("8cebda42d140fc2b09639f8b13a5d5f2e617ef09")
    );
    assert_eq!(libc.symbols, 1);
    assert_eq!(libc.project, None);

    let sleep = module(&report, SLEEP);
    assert_eq!(sleep.load_biases, [0x55e0_e117_6000]);
    assert_eq!(sleep.mappings, 5);
    assert_eq!(
        sleep.opened_at.as_deref(),
        Some("/proc/4272/root/usr/bin/sleep")
    );
    assert_eq!(libc.opened_at.as_deref(), Some(LIBC));
    assert_eq!(sleep.symbols, 0);

    let loader = module(&report, LOADER);
    assert_eq!(loader.file, FileState::Unreadable);
    assert!(!loader.image);
    assert!(loader.load_biases.is_empty());
    assert_eq!(loader.detail.as_deref(), Some("permission denied"));
}

#[test]
fn a_thread_in_a_file_that_was_replaced_is_not_placed_in_the_new_file() {
    let mut files = Files {
        libc: Some(FileState::Replaced),
        ..Files::default()
    };
    let report = build_report(
        &taken(MAPS, vec![waiting_thread(4272, WAITING_AT)]),
        &mut files,
    );

    let libc = module(&report, LIBC);
    assert_eq!(libc.file, FileState::Replaced);
    assert!(!libc.image);
    assert!(libc.load_biases.is_empty());
    let place = report.threads[0].place.as_ref().expect("place");
    assert_eq!(place.module.as_deref(), Some(LIBC));
    assert_eq!(place.static_address, None);
    assert_eq!(place.function, None);
    assert_eq!(
        place.unresolved.as_ref().expect("reason").reason,
        "file_replaced"
    );
}

#[test]
fn a_thread_in_a_file_left_unread_for_its_size_says_so() {
    let mut files = Files {
        libc: Some(FileState::OverLimit),
        ..Files::default()
    };
    let report = build_report(
        &taken(MAPS, vec![waiting_thread(4272, WAITING_AT)]),
        &mut files,
    );

    let libc = module(&report, LIBC);
    assert_eq!(libc.file, FileState::OverLimit);
    assert!(!libc.image);
    assert!(libc.load_biases.is_empty());
    assert_eq!(
        serde_json::to_value(libc).expect("json")["file"],
        "over_limit"
    );
    let place = report.threads[0].place.as_ref().expect("place");
    assert_eq!(place.module.as_deref(), Some(LIBC));
    assert_eq!(place.static_address, None);
    assert_eq!(place.function, None);
    assert_eq!(
        place.unresolved.as_ref().expect("reason").reason,
        "file_over_limit"
    );
}

#[test]
fn a_deleted_file_is_never_opened() {
    let deleted = MAPS.replace("libc.so.6\n", "libc.so.6 (deleted)\n");
    let mut files = Files::default();
    let report = build_report(
        &taken(&deleted, vec![waiting_thread(4272, WAITING_AT)]),
        &mut files,
    );

    assert_eq!(files.asked, [SLEEP, LOADER]);
    let libc = module(&report, LIBC);
    assert_eq!(libc.file, FileState::Deleted);
    assert!(!libc.image);
    let place = report.threads[0].place.as_ref().expect("place");
    assert_eq!(place.static_address, None);
    assert_eq!(
        place.unresolved.as_ref().expect("reason").reason,
        "file_deleted"
    );
}

#[test]
fn threads_outside_any_readable_image_say_why() {
    let maps = with_generated_code();
    let mut running = waiting_thread(4275, 0);
    running.activity = ThreadActivity::Running;
    running.state = ThreadState::Running;
    let mut hidden = waiting_thread(4276, 0);
    hidden.activity = ThreadActivity::Unknown;
    let mut stopped = waiting_thread(4277, 0);
    stopped.activity = ThreadActivity::OutsideSyscall {
        stack_pointer: 0x7ffe_3404_6dc0,
        program_counter: 0x55e0_e117_8010,
    };
    let threads = vec![
        waiting_thread(4272, 0x7f50_fc00_0040), // generated code
        waiting_thread(4273, 0x7f50_fda6_4a00), // the kernel's vdso
        waiting_thread(4274, 0x1000),           // nothing mapped
        running,
        hidden,
        stopped,
        waiting_thread(4278, 0x7f50_fda6_7100), // the unreadable loader
        waiting_thread(4279, 0x55e0_e117_7fff), // page padding of sleep
    ];
    let mut files = Files::default();
    let report = build_report(&taken(&maps, threads), &mut files);
    let reason = |index: usize| {
        let place = report.threads[index].place.as_ref().expect("place");
        assert_eq!(place.static_address, None);
        assert_eq!(place.function, None);
        place.unresolved.as_ref().expect("reason").reason
    };

    assert_eq!(reason(0), "no_file");
    assert_eq!(report.threads[0].place.as_ref().unwrap().module, None);
    assert_eq!(reason(1), "no_file");
    assert!(
        report.threads[1]
            .place
            .as_ref()
            .unwrap()
            .unresolved
            .as_ref()
            .unwrap()
            .detail
            .contains("[vdso]")
    );
    assert_eq!(reason(2), "not_mapped");

    assert_eq!(report.threads[3].activity, "running");
    assert_eq!(report.threads[3].program_counter, None);
    assert_eq!(report.threads[3].syscall, None);
    assert_eq!(report.threads[3].place, None);
    assert_eq!(report.threads[4].activity, "unknown");
    assert_eq!(report.threads[4].place, None);

    // A stopped thread has a position and no system call.
    assert_eq!(report.threads[5].activity, "outside_syscall");
    assert_eq!(report.threads[5].syscall, None);
    let stopped = report.threads[5].place.as_ref().expect("place");
    assert_eq!(stopped.module.as_deref(), Some(SLEEP));
    assert_eq!(stopped.static_address, Some(0x2010));
    // The file has no symbol table: an address and no name.
    assert_eq!(stopped.function, None);
    assert_eq!(stopped.unresolved, None);

    assert_eq!(reason(6), "file_unreadable");
    assert_eq!(reason(7), "outside_segments");
    assert_eq!(
        report.threads[7].place.as_ref().unwrap().module.as_deref(),
        Some(SLEEP)
    );
}

#[test]
fn memory_is_summed_by_kind_and_the_mappings_that_matter_are_listed() {
    let maps = with_generated_code();
    let mut files = Files::default();
    let report = build_report(
        &taken(&maps, vec![waiting_thread(4272, WAITING_AT)]),
        &mut files,
    );
    let memory = &report.memory;

    assert_eq!(memory.heap_bytes, 0x2_1000);
    assert_eq!(memory.stack_bytes, 0x2_4000);
    // sleep, libc, the loader, and the memory file: the kernel prints
    // it as a path.
    assert_eq!(memory.file_bytes, 0x9000 + 0x20_6000 + 0x3_a000 + 0x2000);
    // Three unnamed mappings of the program and two of the edit.
    assert_eq!(
        memory.anonymous_bytes,
        0xd000 + 0x3000 + 0x2000 + 0x1_0000 + 0x1000
    );
    // vvar, vvar_vclock, vdso, vsyscall.
    assert_eq!(memory.kernel_bytes, 0x4000 + 0x2000 + 0x2000 + 0x1000);
    assert_eq!(memory.other_bytes, 0);
    assert_eq!(
        memory.total_bytes,
        memory.file_bytes
            + memory.heap_bytes
            + memory.stack_bytes
            + memory.anonymous_bytes
            + memory.kernel_bytes
            + memory.other_bytes
    );

    let spans = |notes: &[damsel_observe::RegionNote]| {
        notes
            .iter()
            .map(|note| (note.start, note.end))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        spans(&memory.writable_executable),
        [
            (0x7f50_fc00_0000, 0x7f50_fc01_0000),
            (0x7f50_fc03_0000, 0x7f50_fc03_2000)
        ]
    );
    assert_eq!(memory.writable_executable[0].permissions, "rwxp");
    assert_eq!(memory.writable_executable[0].backing, "anonymous");
    assert_eq!(memory.writable_executable[1].permissions, "rwxs");
    assert_eq!(
        memory.writable_executable[1].backing,
        "/memfd:code (deleted)"
    );
    // Code with no file on disk behind it: unnamed memory, and a file
    // that is gone. The kernel's own executable pages are left out.
    assert_eq!(
        spans(&memory.executable_without_file),
        [
            (0x7f50_fc00_0000, 0x7f50_fc01_0000),
            (0x7f50_fc02_0000, 0x7f50_fc02_1000),
            (0x7f50_fc03_0000, 0x7f50_fc03_2000)
        ]
    );
    // The memory file is a module, and it is never opened.
    assert_eq!(report.modules[1].path, "/memfd:code");
    assert_eq!(report.modules[1].file, FileState::Deleted);
}

#[test]
fn the_plain_program_has_no_mapping_worth_a_note() {
    let mut files = Files::default();
    let report = build_report(
        &taken(MAPS, vec![waiting_thread(4272, WAITING_AT)]),
        &mut files,
    );
    assert!(report.memory.writable_executable.is_empty());
    assert!(report.memory.executable_without_file.is_empty());
}

/// Answers every path with the same file, and counts the questions.
struct Every {
    image: Option<ModuleImage>,
    asked: usize,
}

impl ModuleLoader for Every {
    fn load(&mut self, _path: &str, _region: &MemoryRegion) -> ModuleFile {
        self.asked += 1;
        ModuleFile {
            state: FileState::Same,
            opened_at: None,
            detail: None,
            image: self.image.clone(),
        }
    }
}

/// Edited: a process chooses how many files it maps, up to the limit
/// of the kernel (65530 mappings by default). The time a report takes
/// has to grow with that number, not with its square.
#[test]
fn a_process_with_very_many_mapped_files_is_reported_in_time() {
    const FILES: u64 = 40_000;
    let mut maps = String::new();
    for index in 0..FILES {
        let start = 0x7f00_0000_0000 + index * 0x2000;
        maps.push_str(&format!(
            "{start:x}-{:x} r--p 00000000 fe:00 {} /srv/data/part-{index}\n",
            start + 0x1000,
            1000 + index
        ));
    }
    // One of the files twice, the second mapping far from the first.
    maps.push_str("7f8000000000-7f8000001000 r--p 00001000 fe:00 1007 /srv/data/part-7\n");
    let snapshot = taken(&maps, vec![waiting_thread(4272, 0x7f00_0000_e010)]);

    let mut files = Every {
        image: None,
        asked: 0,
    };
    let started = std::time::Instant::now();
    let report = build_report(&snapshot, &mut files);
    let took = started.elapsed();

    assert_eq!(files.asked, FILES as usize);
    assert_eq!(report.modules.len(), FILES as usize);
    assert_eq!(report.modules[3].path, "/srv/data/part-3");
    let twice = module(&report, "/srv/data/part-7");
    assert_eq!(twice.mappings, 2);
    assert_eq!(twice.mapped_bytes, 0x2000);
    assert_eq!(twice.start, 0x7f00_0000_e000);
    assert_eq!(twice.end, 0x7f80_0000_1000);
    let place = report.threads[0].place.as_ref().expect("place");
    assert_eq!(place.module.as_deref(), Some("/srv/data/part-7"));
    assert_eq!(
        place.unresolved.as_ref().expect("reason").reason,
        "not_an_image"
    );
    // A pass over the mappings takes a fraction of a second. Comparing
    // every mapping with every file takes most of a minute.
    assert!(
        took < std::time::Duration::from_secs(5),
        "{FILES} files took {took:?}"
    );
}

/// Edited: a segment table of a thousand segments, none of which is
/// where the mapping says. Trying a table on a mapping costs time that
/// grows with the square of its length, and a process chooses its
/// files, its mappings and its threads: one report does a bounded
/// amount of this work.
#[test]
fn placing_stops_at_a_limit_of_work_for_one_report() {
    let image = ModuleImage {
        layout: ModuleLayout {
            segments: (0..1000)
                .map(|index| segment(index * 0x1000, index * 0x3000, 0x1000, true))
                .collect(),
        },
        ..ModuleImage::default()
    };
    let maps = "7f0000000000-7f0000400000 r-xp 00000000 fe:00 77 /opt/app/server\n";
    let threads = (0..40)
        .map(|index| waiting_thread(4272 + index, 0x7f00_0000_0010 + u64::from(index)))
        .collect();
    let mut files = Every {
        image: Some(image),
        asked: 0,
    };
    let report = build_report(&taken(maps, threads), &mut files);

    let reasons: Vec<&str> = report
        .threads
        .iter()
        .map(|thread| {
            let place = thread.place.as_ref().expect("place");
            place.unresolved.as_ref().expect("reason").reason
        })
        .collect();
    assert_eq!(reasons[0], "layout_mismatch");
    assert_eq!(reasons[39], "placing_limit");
    let stopped = reasons
        .iter()
        .filter(|reason| **reason == "placing_limit")
        .count();
    assert!((1..40).contains(&stopped), "{reasons:?}");
    // Once stopped, nothing more is placed.
    assert!(
        reasons
            .iter()
            .skip_while(|reason| **reason != "placing_limit")
            .all(|reason| *reason == "placing_limit")
    );
    let server = module(&report, "/opt/app/server");
    assert!(server.load_biases.is_empty());
    assert!(
        report.notes.iter().any(|note| note.contains("placing")),
        "{:?}",
        report.notes
    );
}

/// Edited: a segment table longer than the resolver takes (over 1024
/// segments) is refused at once, so trying it costs no work: it must
/// not use up the work of the report, and the threads in it say why
/// they are not placed. A module that placing skipped says so itself.
#[test]
fn a_table_the_resolver_refuses_uses_no_work_and_a_skipped_module_says_why() {
    let image = ModuleImage {
        layout: ModuleLayout {
            segments: (0..5000)
                .map(|index| segment(index * 0x1000, index * 0x1000, 0x1000, true))
                .collect(),
        },
        ..ModuleImage::default()
    };
    let maps = "7f0000000000-7f0000400000 r-xp 00000000 fe:00 77 /opt/app/server\n";
    let threads = (0..2)
        .map(|index| waiting_thread(4272 + index, 0x7f00_0000_0010 + u64::from(index)))
        .collect();
    let mut files = Every {
        image: Some(image),
        asked: 0,
    };
    let report = build_report(&taken(maps, threads), &mut files);
    for thread in &report.threads {
        let place = thread.place.as_ref().expect("place");
        assert_eq!(
            place.unresolved.as_ref().expect("reason").reason,
            "too_many_segments"
        );
    }
    assert!(report.notes.is_empty(), "{:?}", report.notes);

    // The other case: a table that is tried until the work runs out.
    let image = ModuleImage {
        layout: ModuleLayout {
            segments: (0..1000)
                .map(|index| segment(index * 0x1000, index * 0x3000, 0x1000, true))
                .collect(),
        },
        ..ModuleImage::default()
    };
    let maps: String = (0..40u64)
        .map(|index| {
            let start = 0x7f00_0000_0000 + index * 0x10_0000;
            format!(
                "{start:x}-{:x} r-xp 00000000 fe:00 {} /opt/app/part-{index}\n",
                start + 0x1000,
                100 + index
            )
        })
        .collect();
    let mut files = Every {
        image: Some(image),
        asked: 0,
    };
    let report = build_report(&taken(&maps, Vec::new()), &mut files);
    // Tried modules whose table does not fit have no bias and no word
    // about it; skipped ones say they were skipped.
    let skipped = report
        .modules
        .iter()
        .filter(|module| {
            module
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("limit of work"))
        })
        .count();
    assert!(skipped > 0 && skipped < 40, "{skipped}");
    assert!(
        report.notes.iter().any(|note| note.contains(&format!("{skipped} modules"))),
        "{:?}",
        report.notes
    );
}

/// The libc of `Files`, with one symbol name of `name_bytes` bytes.
struct LongName {
    files: Files,
    name_bytes: usize,
}

impl ModuleLoader for LongName {
    fn load(&mut self, path: &str, region: &MemoryRegion) -> ModuleFile {
        let mut file = self.files.load(path, region);
        if path == LIBC
            && let Some(image) = file.image.as_mut()
        {
            image.symbols = SymbolIndex::from_entries(
                [(0xecae0, 0x1f7, "n".repeat(self.name_bytes))],
                [(0x28000, 0x1b0039)],
            );
        }
        file
    }
}

#[test]
fn the_function_names_of_one_report_are_limited_in_all() {
    // A file can name a function with a name as long as the file: each
    // thread in that function would hold its own copy of the name.
    let name_bytes = 1 << 20;
    let threads: Vec<ThreadSnapshot> = (0..100)
        .map(|index| waiting_thread(4272 + index, WAITING_AT))
        .collect();
    let report = build_report(
        &taken(MAPS, threads),
        &mut LongName {
            files: Files::default(),
            name_bytes,
        },
    );
    let names: Vec<usize> = report
        .threads
        .iter()
        .filter_map(|thread| thread.place.as_ref()?.function.as_ref()?.name.as_ref())
        .map(String::len)
        .collect();
    let held: usize = names.iter().sum();
    assert!(held <= 64 << 20, "{held} bytes of names");
    assert_eq!(names.len(), 64, "names within the limit are kept");
    // A thread past the limit is still placed, with no name.
    let last = report.threads[99].place.as_ref().expect("placed");
    assert_eq!(last.static_address, Some(0xecb3a));
    let function = last.function.as_ref().expect("the function is still known");
    assert_eq!(function.name, None);
    assert_eq!(function.address, 0xecae0);
    assert!(
        report
            .notes
            .iter()
            .any(|note| note.contains("36 function names")),
        "{:?}",
        report.notes
    );
    // Each of the 36 says that its name was left out, which is not the
    // same as a function without a name; the others do not carry the
    // field at all.
    let left_out = report
        .threads
        .iter()
        .filter_map(|thread| thread.place.as_ref()?.function.as_ref())
        .filter(|function| function.name_left_out)
        .count();
    assert_eq!(left_out, 36);
    let json = serde_json::to_value(&report).expect("json");
    assert_eq!(
        json["threads"][99]["place"]["function"]["name_left_out"],
        serde_json::Value::Bool(true)
    );
    assert!(
        json["threads"][0]["place"]["function"]
            .get("name_left_out")
            .is_none()
    );
}
