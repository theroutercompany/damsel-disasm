//! Parsers on text captured from a real kernel (Linux 6.18, x86_64).
//! The observed program was a small C program linked with lld and run
//! from a directory with a space in its name. Only the directory prefix
//! of its path is shortened here.

use damsel_observe::procfs::{
    parse_context_switches, parse_maps, parse_syscall, parse_thread_stat,
};
use damsel_observe::{Backing, BlockedSyscall, ThreadActivity, ThreadState};

const MAPS: &str = "\
560f5d6c9000-560f5d6ca000 r--p 00000000 fe:00 688186                     /work/dir with space/probe bin
560f5d6ca000-560f5d6cb000 r-xp 00000000 fe:00 688186                     /work/dir with space/probe bin
560f5d6cb000-560f5d6cc000 r--p 00000000 fe:00 688186                     /work/dir with space/probe bin
560f5d6cc000-560f5d6cd000 rw-p 00000000 fe:00 688186                     /work/dir with space/probe bin
560f802c8000-560f802e9000 rw-p 00000000 00:00 0                          [heap]
7f0311600000-7f0311628000 r--p 00000000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f0311628000-7f03117b1000 r-xp 00028000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f03117b1000-7f0311800000 r--p 001b1000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f0311800000-7f0311804000 r--p 001ff000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f0311804000-7f0311806000 rw-p 00203000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f0311806000-7f0311813000 rw-p 00000000 00:00 0 
7f03118de000-7f03118e1000 rw-p 00000000 00:00 0 
7f03118ec000-7f03118ee000 rw-p 00000000 00:00 0 
7f03118ee000-7f03118f2000 r--p 00000000 00:00 0                          [vvar]
7f03118f2000-7f03118f4000 r--p 00000000 00:00 0                          [vvar_vclock]
7f03118f4000-7f03118f6000 r-xp 00000000 00:00 0                          [vdso]
7f03118f6000-7f03118f7000 r--p 00000000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7f03118f7000-7f0311922000 r-xp 00001000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7f0311922000-7f031192c000 r--p 0002c000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7f031192c000-7f031192e000 r--p 00036000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7f031192e000-7f0311930000 rw-p 00038000 fe:00 201370                     /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
7ffd72db1000-7ffd72dd5000 rw-p 00000000 00:00 0                          [stack]
ffffffffff600000-ffffffffff601000 --xp 00000000 00:00 0                  [vsyscall]
";

#[test]
fn maps_of_a_real_process_parse_into_regions() {
    let regions = parse_maps(MAPS).expect("captured maps parse");
    assert_eq!(regions.len(), 23);

    let text = &regions[1];
    assert_eq!(text.start, 0x560f_5d6c_a000);
    assert_eq!(text.end, 0x560f_5d6c_b000);
    assert_eq!(text.len(), 0x1000);
    assert!(text.permissions.read && text.permissions.execute);
    assert!(!text.permissions.write && !text.permissions.shared);
    assert_eq!(text.offset, 0);
    assert_eq!(text.device, "fe:00");
    assert_eq!(text.inode, 688_186);
    assert_eq!(text.file_path(), Some("/work/dir with space/probe bin"));
    assert!(!text.deleted);

    let libc_text = &regions[6];
    assert_eq!(libc_text.offset, 0x28000);
    assert_eq!(
        libc_text.file_path(),
        Some("/usr/lib/x86_64-linux-gnu/libc.so.6")
    );

    assert_eq!(regions[4].backing, Backing::Heap);
    assert_eq!(regions[10].backing, Backing::Anonymous);
    assert_eq!(regions[10].inode, 0);
    assert_eq!(regions[13].backing, Backing::Kernel("[vvar]".to_string()));
    assert_eq!(
        regions[14].backing,
        Backing::Kernel("[vvar_vclock]".to_string())
    );
    assert_eq!(regions[15].backing, Backing::Kernel("[vdso]".to_string()));
    assert_eq!(regions[21].backing, Backing::Stack);

    let vsyscall = &regions[22];
    assert_eq!(vsyscall.start, 0xffff_ffff_ff60_0000);
    assert_eq!(vsyscall.backing, Backing::Kernel("[vsyscall]".to_string()));
    assert!(vsyscall.permissions.execute && !vsyscall.permissions.read);

    assert!(
        regions.windows(2).all(|pair| pair[0].end <= pair[1].start),
        "regions stay in kernel order: sorted and not overlapping"
    );
}

#[test]
fn maps_mark_a_deleted_file_and_keep_its_path() {
    // Captured after the program's file was removed while it ran.
    let line = "560f5d6ca000-560f5d6cb000 r-xp 00000000 fe:00 688186                     /work/dir with space/probe bin (deleted)\n";
    let regions = parse_maps(line).expect("deleted line parses");
    assert_eq!(regions.len(), 1);
    assert!(regions[0].deleted);
    assert_eq!(
        regions[0].file_path(),
        Some("/work/dir with space/probe bin")
    );
}

#[test]
fn maps_keep_other_kernel_names_and_shared_mappings() {
    let text = "\
7f0000000000-7f0000001000 rw-s 00000000 00:01 2054                       /memfd:buffer (deleted)
7f0000001000-7f0000002000 rw-p 00000000 00:00 0                          [anon:scudo:primary]
";
    let regions = parse_maps(text).expect("parses");
    assert!(regions[0].permissions.shared);
    assert!(regions[0].deleted);
    assert_eq!(regions[0].file_path(), Some("/memfd:buffer"));
    assert_eq!(
        regions[1].backing,
        Backing::Named("[anon:scudo:primary]".to_string())
    );
}

#[test]
fn maps_reject_malformed_lines_with_the_line_number() {
    let cases = [
        ("no-range r--p 00000000 00:00 0\n", 1),
        ("1000-2000 r--p 00000000 00:00 0\nzz00-2000 r--p 00000000 00:00 0\n", 2),
        ("2000-1000 r--p 00000000 00:00 0\n", 1),
        ("1000-2000 r-p 00000000 00:00 0\n", 1),
        ("1000-2000 r-zp 00000000 00:00 0\n", 1),
        ("1000-2000 r--p nothex 00:00 0\n", 1),
        ("1000-2000 r--p 00000000 00:00 notanumber\n", 1),
        ("1000-2000 r--p\n", 1),
    ];
    for (text, line) in cases {
        let error = parse_maps(text).expect_err(text);
        assert_eq!(error.file, "maps", "{text:?}");
        assert_eq!(error.line, line, "{text:?}");
    }
    assert_eq!(parse_maps("").expect("empty text is an empty map"), vec![]);
}

#[test]
fn thread_stat_of_a_sleeping_thread() {
    let text = "1127 (probe bin) S 1112 1127 1112 0 -1 4194304 143 0 0 0 0 0 0 0 20 0 1 0 97909 2764800 402 18446744073709551615 94623991899952 94623991900416 140726530539840 0 0 0 0 0 0 1 0 0 17 2 0 0 0 0 0 94623991909104 94623991909184 94624574898176 140726530546980 140726530547007 140726530547007 140726530559965 0\n";
    let stat = parse_thread_stat(text).expect("captured stat parses");
    assert_eq!(stat.tid, 1127);
    assert_eq!(stat.name, "probe bin");
    assert_eq!(stat.state, ThreadState::Sleeping);
    assert_eq!(stat.minor_faults, 143);
    assert_eq!(stat.major_faults, 0);
    assert_eq!(stat.user_ticks, 0);
    assert_eq!(stat.system_ticks, 0);
}

#[test]
fn thread_stat_name_may_hold_spaces_and_parentheses() {
    // A shell that renamed itself to `a b) (c`, read while it spun.
    let text = "1140 (a b) (c) R 1112 1140 1112 0 -1 4194304 250 88 0 0 25 4 0 0 20 0 1 0 97982 4587520 805 18446744073709551615 94332974968832 94332975944493 140730150111344 0 0 0 65536 4 65538 1 0 0 17 3 0 0 0 0 0 94332976167344 94332976215984 94333188726784 140730150116616 140730150116697 140730150116697 140730150129642 0\n";
    let stat = parse_thread_stat(text).expect("parses");
    assert_eq!(stat.tid, 1140);
    assert_eq!(stat.name, "a b) (c");
    assert_eq!(stat.state, ThreadState::Running);
    assert_eq!(stat.minor_faults, 250);
    assert_eq!(stat.user_ticks, 25);
    assert_eq!(stat.system_ticks, 4);
}

#[test]
fn thread_stat_names_every_documented_state() {
    let states = [
        ('R', ThreadState::Running),
        ('S', ThreadState::Sleeping),
        ('D', ThreadState::Uninterruptible),
        ('T', ThreadState::Stopped),
        ('t', ThreadState::TracingStop),
        ('Z', ThreadState::Zombie),
        ('X', ThreadState::Dead),
        ('I', ThreadState::Idle),
        ('P', ThreadState::Other('P')),
    ];
    for (letter, expected) in states {
        let text = format!("7 (x) {letter} 1 7 7 0 -1 0 1 0 2 0 3 4 0 0 20 0 1 0 5 6 7\n");
        let stat = parse_thread_stat(&text).expect("parses");
        assert_eq!(stat.state, expected, "state {letter}");
        assert_eq!(
            (stat.minor_faults, stat.major_faults, stat.user_ticks, stat.system_ticks),
            (1, 2, 3, 4)
        );
    }
}

#[test]
fn thread_stat_rejects_text_without_the_documented_shape() {
    for text in [
        "",
        "1127 probe S 1 1\n",
        "abc (probe) S 1 1 1 0 -1 0 1 0 2 0 3 4\n",
        "1127 (probe) S 1 1\n",
        "1127 (probe) S 1 1 1 0 -1 0 x 0 2 0 3 4\n",
        "1127 (probe) SS 1 1 1 0 -1 0 1 0 2 0 3 4\n",
    ] {
        let error = parse_thread_stat(text).expect_err(text);
        assert_eq!(error.file, "stat", "{text:?}");
    }
}

#[test]
fn context_switch_counts_come_from_status() {
    let text = "Name:\tprobe bin\nThreads:\t1\nvoluntary_ctxt_switches:\t5\nnonvoluntary_ctxt_switches:\t12\n";
    let switches = parse_context_switches(text);
    assert_eq!(switches.voluntary, Some(5));
    assert_eq!(switches.involuntary, Some(12));

    let none = parse_context_switches("Name:\tprobe bin\nvoluntary_ctxt_switches:\tmany\n");
    assert_eq!(none.voluntary, None);
    assert_eq!(none.involuntary, None);
}

#[test]
fn syscall_of_a_thread_blocked_in_a_system_call() {
    // The sleeping program: clock_nanosleep is number 230 on x86_64.
    let text = "230 0x0 0x0 0x7ffd72dcffe0 0x7ffd72dcffe0 0x7f0311804b20 0x0 0x7ffd72dcff50 0x7f03116ecb3a\n";
    let activity = parse_syscall(text).expect("parses");
    assert_eq!(
        activity,
        ThreadActivity::InSyscall(BlockedSyscall {
            number: 230,
            arguments: [
                0x0,
                0x0,
                0x7ffd_72dc_ffe0,
                0x7ffd_72dc_ffe0,
                0x7f03_1180_4b20,
                0x0
            ],
            stack_pointer: 0x7ffd_72dc_ff50,
            program_counter: 0x7f03_116e_cb3a,
        })
    );
    assert_eq!(activity.program_counter(), Some(0x7f03_116e_cb3a));
}

#[test]
fn syscall_of_a_running_thread_and_of_a_thread_stopped_in_user_code() {
    assert_eq!(parse_syscall("running\n").expect("parses"), ThreadActivity::Running);
    assert_eq!(ThreadActivity::Running.program_counter(), None);

    // A spinning shell after SIGSTOP: off the CPU, in no system call.
    let stopped = parse_syscall("-1 0x7fffe288f500 0x5651c258c178\n").expect("parses");
    assert_eq!(
        stopped,
        ThreadActivity::OutsideSyscall {
            stack_pointer: 0x7fff_e288_f500,
            program_counter: 0x5651_c258_c178,
        }
    );
    assert_eq!(stopped.program_counter(), Some(0x5651_c258_c178));
}

#[test]
fn syscall_rejects_text_without_the_documented_shape() {
    for text in [
        "",
        "sleeping\n",
        "230 0x0 0x0\n",
        "-1 0x7fffe288f500\n",
        "230 0x0 0x0 0x0 0x0 0x0 0x0 0x7ffd72dcff50 nothex\n",
        "230 0x0 0x0 0x0 0x0 0x0 0x0 0x7ffd72dcff50 0x7f03116ecb3a 0x1\n",
    ] {
        let error = parse_syscall(text).expect_err(text);
        assert_eq!(error.file, "syscall", "{text:?}");
    }
}

#[test]
fn snapshot_types_serialize_addresses_as_hex_strings() {
    let regions = parse_maps(MAPS).expect("parses");
    let json = serde_json::to_value(&regions[22]).expect("serializes");
    assert_eq!(json["start"], "0xffffffffff600000");
    assert_eq!(json["end"], "0xffffffffff601000");
    assert_eq!(json["backing"]["kind"], "kernel");
    assert_eq!(json["backing"]["name"], "[vsyscall]");
    let json = serde_json::to_value(&regions[10]).expect("serializes");
    assert_eq!(json["backing"]["kind"], "anonymous");

    let activity = parse_syscall("230 0x0 0x0 0x7ffd72dcffe0 0x7ffd72dcffe0 0x7f0311804b20 0x0 0x7ffd72dcff50 0x7f03116ecb3a\n").expect("parses");
    let json = serde_json::to_value(activity).expect("serializes");
    assert_eq!(json["kind"], "in_syscall");
    assert_eq!(json["number"], 230);
    assert_eq!(json["program_counter"], "0x7f03116ecb3a");
    assert_eq!(json["arguments"][2], "0x7ffd72dcffe0");
}

mod bounded_maps {
    //! A memory map read within limits: the observed process chooses the
    //! length of its paths (the kernel prints a path of any length) and
    //! how many mappings it has.

    use damsel_observe::Backing;
    use damsel_observe::procfs::{MapsLimits, PATH_LEFT_OUT, read_maps};

    fn line(start: u64, path: &str) -> String {
        format!(
            "{:x}-{:x} r--p 00000000 fe:00 688186                     {path}\n",
            start,
            start + 0x1000
        )
    }

    fn limits() -> MapsLimits {
        MapsLimits {
            line_bytes: 256,
            path_bytes: 1000,
            total_bytes: 1 << 20,
            regions: 1000,
        }
    }

    #[test]
    fn a_line_over_the_limit_keeps_its_fields_and_loses_its_path() {
        let long = format!("/work/{}", "d/".repeat(5000));
        let text = format!(
            "{}{}{}",
            line(0x1000, "/work/a"),
            line(0x2000, &long),
            line(0x3000, "/work/b")
        );
        let read = read_maps(text.as_bytes(), limits()).expect("reads");
        assert_eq!(read.regions.len(), 3);
        assert_eq!(read.regions[0].backing, Backing::File("/work/a".to_string()));
        assert_eq!(read.regions[1].start, 0x2000);
        assert_eq!(read.regions[1].inode, 688186);
        assert_eq!(read.regions[1].backing, Backing::Named(PATH_LEFT_OUT.to_string()));
        assert_eq!(read.regions[2].backing, Backing::File("/work/b".to_string()));
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
    }

    #[test]
    fn paths_past_the_budget_are_left_out() {
        // 150 bytes each: six fit in 1000.
        let path = format!("/work/{}", "x".repeat(144));
        let text: String = (0..10u64).map(|index| line(0x1000 * (index + 1), &path)).collect();
        let read = read_maps(text.as_bytes(), limits()).expect("reads");
        assert_eq!(read.regions.len(), 10);
        let kept = read
            .regions
            .iter()
            .filter(|region| matches!(region.backing, Backing::File(_)))
            .count();
        assert_eq!(kept, 6);
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
    }

    #[test]
    fn a_map_past_the_byte_or_region_limit_is_read_no_further() {
        let text: String = (0..100u64).map(|index| line(0x1000 * (index + 1), "/w")).collect();
        let read = read_maps(
            text.as_bytes(),
            MapsLimits {
                regions: 10,
                ..limits()
            },
        )
        .expect("reads");
        assert_eq!(read.regions.len(), 10);
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);

        let read = read_maps(
            text.as_bytes(),
            MapsLimits {
                total_bytes: 1000,
                ..limits()
            },
        )
        .expect("reads");
        assert!(read.regions.len() < 100 && !read.regions.is_empty());
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
    }

    fn span(start: u64, end: u64) -> String {
        format!("{start:x}-{end:x} rw-p 00000000 00:00 0\n")
    }

    fn spans(read: &damsel_observe::procfs::MapsRead) -> Vec<(u64, u64)> {
        read.regions
            .iter()
            .map(|region| (region.start, region.end))
            .collect()
    }

    // The kernel hands the map out in pieces of about a page and the
    // process can map and unmap between two of them, so a line can
    // begin inside the mapping printed before it. The lines below are
    // what a process printed whose mapping grew between two pieces.
    #[test]
    fn a_mapping_printed_again_after_it_grew_is_kept_once() {
        let text = format!(
            "{}{}{}{}",
            span(0x1000, 0x2000),
            span(0x7f03_970c_0000, 0x7f03_970c_3000),
            span(0x7f03_970c_0000, 0x7f03_970c_7000),
            span(0x7f03_970c_8000, 0x7f03_970c_9000),
        );
        let read = read_maps(text.as_bytes(), limits()).expect("reads");
        assert_eq!(
            spans(&read),
            [
                (0x1000, 0x2000),
                (0x7f03_970c_0000, 0x7f03_970c_7000),
                (0x7f03_970c_8000, 0x7f03_970c_9000)
            ]
        );
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
        assert!(
            read.notes[0].contains("changed while it was read") && read.notes[0].contains("1 line"),
            "{:?}",
            read.notes
        );
    }

    #[test]
    fn a_line_that_begins_inside_the_one_before_cuts_it_short() {
        let text = format!("{}{}", span(0x1000, 0x4000), span(0x2000, 0x6000));
        let read = read_maps(text.as_bytes(), limits()).expect("reads");
        assert_eq!(spans(&read), [(0x1000, 0x2000), (0x2000, 0x6000)]);
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
    }

    #[test]
    fn a_line_that_begins_before_several_earlier_ones_replaces_them() {
        let text = format!(
            "{}{}{}{}{}",
            span(0x1000, 0x2000),
            span(0x3000, 0x4000),
            span(0x5000, 0x6000),
            span(0x2800, 0x7000),
            span(0x7000, 0x8000),
        );
        let read = read_maps(text.as_bytes(), limits()).expect("reads");
        assert_eq!(
            spans(&read),
            [(0x1000, 0x2000), (0x2800, 0x7000), (0x7000, 0x8000)]
        );
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);

        // Whatever the lines, the regions come out in order and apart:
        // the address lookup searches them by start.
        let mut text = String::new();
        let mut state = 7u64;
        for _ in 0..900 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let start = (state >> 40) % 4096 * 0x1000;
            let pages = 1 + (state >> 20) % 64;
            text.push_str(&span(start, start + pages * 0x1000));
        }
        let read = read_maps(text.as_bytes(), limits()).expect("reads");
        assert!(!read.regions.is_empty());
        assert!(read.regions.iter().all(|region| region.start < region.end));
        assert!(
            read.regions
                .windows(2)
                .all(|pair| pair[0].end <= pair[1].start)
        );
    }

    fn span_of(start: u64, end: u64, path: &str) -> String {
        format!("{start:x}-{end:x} r--p 00000000 fe:00 688186                     {path}\n")
    }

    // Not reachable from a real kernel as far as known: a line that
    // sorts before earlier lines without overlapping them. The note must
    // not say that it begins inside a mapping.
    #[test]
    fn a_line_that_sorts_before_earlier_ones_without_overlap_is_told_as_that() {
        let text = format!("{}{}", span(0x3000, 0x4000), span(0x1000, 0x2000));
        let read = read_maps(text.as_bytes(), limits()).expect("reads");
        assert_eq!(spans(&read), [(0x1000, 0x2000)]);
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
        assert!(
            read.notes[0].contains("before the end of a mapping printed before"),
            "{:?}",
            read.notes
        );
        assert!(!read.notes[0].contains("inside"), "{:?}", read.notes);
    }

    #[test]
    fn the_path_budget_comes_back_when_a_region_is_dropped() {
        // Five paths of 180 bytes fill most of the budget of 1000. A line that
        // begins before all of them replaces them; the path after it
        // fits.
        let path = format!("/work/{}", "x".repeat(174));
        let mut text = String::new();
        for index in 0..5u64 {
            text.push_str(&span_of(
                0x5000 + 0x2000 * index,
                0x6000 + 0x2000 * index,
                &path,
            ));
        }
        text.push_str(&span_of(0x1000, 0x4f000, "/s"));
        text.push_str(&span_of(0x50000, 0x51000, &path));
        let read = read_maps(text.as_bytes(), limits()).expect("reads");
        assert_eq!(spans(&read), [(0x1000, 0x4f000), (0x50000, 0x51000)]);
        assert_eq!(read.regions[1].backing, Backing::File(path));
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
    }

    #[test]
    fn long_lines_and_paths_over_the_budget_that_were_dropped_are_not_counted() {
        let long = format!("/work/{}", "d/".repeat(5000));
        let path = format!("/work/{}", "x".repeat(174));
        // A long line and six paths of 180 bytes, one of them over the
        // budget of 1000, all replaced by the line that begins before
        // them.
        let mut text = span_of(0x5000, 0x6000, &long);
        for index in 0..6u64 {
            text.push_str(&span_of(
                0x7000 + 0x2000 * index,
                0x8000 + 0x2000 * index,
                &path,
            ));
        }
        text.push_str(&span_of(0x1000, 0x20000, "/s"));
        let read = read_maps(text.as_bytes(), limits()).expect("reads");
        assert_eq!(spans(&read), [(0x1000, 0x20000)]);
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
        assert!(
            read.notes[0].contains("changed while it was read"),
            "{:?}",
            read.notes
        );
    }

    #[test]
    fn the_note_for_a_cut_map_counts_the_lines_read() {
        // The second line replaces the first: four lines are read and
        // three regions kept before the fifth is left unread.
        let text = format!(
            "{}{}{}{}{}",
            span(0x1000, 0x2000),
            span(0x1000, 0x3000),
            span(0x4000, 0x5000),
            span(0x6000, 0x7000),
            span(0x8000, 0x9000),
        );
        let read = read_maps(
            text.as_bytes(),
            MapsLimits {
                regions: 3,
                ..limits()
            },
        )
        .expect("reads");
        assert_eq!(read.regions.len(), 3);
        let note = read.notes.last().expect("a note");
        assert!(
            note.contains("only the first 4 lines were read"),
            "{:?}",
            read.notes
        );
    }

    #[test]
    fn a_map_within_the_limits_reads_as_the_plain_parser_reads_it() {
        let read = read_maps(super::MAPS.as_bytes(), MapsLimits::default()).expect("reads");
        assert_eq!(
            read.regions,
            damsel_observe::procfs::parse_maps(super::MAPS).expect("parses")
        );
        assert!(read.notes.is_empty());
    }
}
