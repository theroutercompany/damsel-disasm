//! What `observe check` is built from: the version each tracing tool
//! prints, and what the kernel settings allow.
//!
//! The version texts are what the tools printed on Ubuntu 24.04. The
//! text of the `perf` wrapper is the one a machine prints whose kernel
//! has no matching tools package (the kernel version in it is edited).

use damsel_observe::{Access, KernelSettings, Tier, access, parse_tool_version, tool_names};

const STRACE: &str = "strace -- version 6.8
Copyright (c) 1991-2024 The strace developers <https://strace.io>.
This is free software; see the source for copying conditions.  There is NO
warranty; not even for MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
";

const PERF_WRAPPER: &str = "WARNING: perf not found for kernel 6.8.0-99

  You may need to install the following packages for this specific kernel:
    linux-tools-6.8.0-99-generic
    linux-cloud-tools-6.8.0-99-generic

  You may also want to install one of the following packages to keep up to date:
    linux-tools-generic
";

const GDB: &str = "GNU gdb (Ubuntu 15.1-1ubuntu1~24.04.1) 15.1
Copyright (C) 2024 Free Software Foundation, Inc.
License GPLv3+: GNU GPL version 3 or later <http://gnu.org/licenses/gpl.html>
";

const UFTRACE: &str =
    "uftrace v0.15 ( x86_64 dwarf python3 luajit tui perf sched dynamic kernel )\n";

/// Bit numbers of `linux/capability.h`.
const CAP_SYS_PTRACE: u64 = 1 << 19;
const CAP_SYS_ADMIN: u64 = 1 << 21;
const CAP_PERFMON: u64 = 1 << 38;

fn settings(
    perf_event_paranoid: Option<i64>,
    ptrace_scope: Option<u32>,
    capabilities: u64,
) -> KernelSettings {
    KernelSettings {
        perf_event_paranoid,
        ptrace_scope,
        effective_uid: Some(if capabilities == 0 { 1000 } else { 0 }),
        capabilities: Some(capabilities),
        initial_user_namespace: Some(true),
    }
}

fn reason<'a>(access: &'a Access, id: &str) -> &'a str {
    &access
        .abilities
        .iter()
        .find(|ability| ability.id == id)
        .unwrap_or_else(|| panic!("no ability `{id}`"))
        .reason
}

fn allowed(access: &Access, id: &str) -> bool {
    access
        .abilities
        .iter()
        .find(|ability| ability.id == id)
        .unwrap_or_else(|| panic!("no ability `{id}`"))
        .allowed
}

fn unlock<'a>(access: &'a Access, id: &str) -> Option<&'a str> {
    access
        .abilities
        .iter()
        .find(|ability| ability.id == id)
        .unwrap_or_else(|| panic!("no ability `{id}`"))
        .unlock
        .as_deref()
}

#[test]
fn the_tools_are_the_nine_of_the_survey() {
    assert_eq!(
        tool_names().collect::<Vec<_>>(),
        [
            "strace", "perf", "bpftrace", "gdb", "lldb", "frida", "valgrind", "rr", "uftrace"
        ]
    );
}

#[test]
fn the_version_is_read_from_the_line_each_tool_prints() {
    for (tool, text, version) in [
        ("strace", STRACE, "6.8"),
        ("perf", "perf version 6.8.12\n", "6.8.12"),
        ("bpftrace", "bpftrace v0.20.2\n", "0.20.2"),
        ("gdb", GDB, "15.1"),
        ("lldb", "lldb version 18.1.3\n", "18.1.3"),
        ("frida", "17.30.0\n", "17.30.0"),
        ("valgrind", "valgrind-3.22.0\n", "3.22.0"),
        ("rr", "rr version 5.7.0 \n", "5.7.0"),
        ("uftrace", UFTRACE, "0.15"),
    ] {
        assert_eq!(
            parse_tool_version(tool, text).as_deref(),
            Some(version),
            "{tool}"
        );
    }
}

#[test]
fn text_that_is_not_the_version_line_of_the_tool_gives_no_version() {
    // The wrapper names a kernel version: it must not pass for perf's.
    assert_eq!(parse_tool_version("perf", PERF_WRAPPER), None);
    // A Python tool that fails to start prints a traceback with numbers.
    assert_eq!(
        parse_tool_version(
            "frida",
            "Traceback (most recent call last):\n  File \"/usr/bin/frida\", line 5, in <module>\nModuleNotFoundError: No module named 'frida_tools'\n"
        ),
        None
    );
    // The line of another tool.
    assert_eq!(parse_tool_version("gdb", "lldb version 18.1.3\n"), None);
    assert_eq!(parse_tool_version("strace", ""), None);
    assert_eq!(parse_tool_version("no-such-tool", "1.2.3\n"), None);
}

#[test]
fn settings_are_read_from_the_text_the_kernel_prints() {
    let status = "Name:\tcat\nUid:\t1000\t1001\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\nCapInh:\t0000000000000000\nCapPrm:\t0000000000000000\nCapEff:\t0000004000080000\n";
    assert_eq!(
        KernelSettings::parse(Some("2\n"), Some("1\n"), Some(status)),
        KernelSettings {
            perf_event_paranoid: Some(2),
            ptrace_scope: Some(1),
            effective_uid: Some(1001),
            capabilities: Some(CAP_PERFMON | CAP_SYS_PTRACE),
            initial_user_namespace: None,
        }
    );
    // Debian and Ubuntu accept values above the kernel's own maximum of
    // 2, and -1 lifts every limit.
    assert_eq!(
        KernelSettings::parse(Some("-1\n"), None, None),
        KernelSettings {
            perf_event_paranoid: Some(-1),
            ptrace_scope: None,
            effective_uid: None,
            capabilities: None,
            initial_user_namespace: None,
        }
    );
    assert_eq!(
        KernelSettings::parse(Some("not a number"), Some(""), Some("Uid:\n")),
        KernelSettings {
            perf_event_paranoid: None,
            ptrace_scope: None,
            effective_uid: None,
            capabilities: None,
            initial_user_namespace: None,
        }
    );
}

#[test]
fn a_user_without_capabilities_on_permissive_settings_lacks_only_kernel_events() {
    let access = access(&settings(Some(2), Some(0), 0));
    assert_eq!(access.tier, Tier::Unprivileged);
    assert!(allowed(&access, "process_state"));
    assert!(allowed(&access, "thread_positions"));
    assert!(allowed(&access, "trace_started_program"));
    assert!(allowed(&access, "attach_running"));
    assert!(allowed(&access, "cpu_samples"));
    assert!(!allowed(&access, "kernel_events"));
    assert!(access.next_tier.is_some());
    // No kernel without Yama restricts more than Yama at 0.
    let no_yama = damsel_observe::access(&settings(Some(2), None, 0));
    assert!(allowed(&no_yama, "attach_running"));
    assert!(allowed(&no_yama, "thread_positions"));
}

#[test]
fn restrictive_settings_name_the_setting_that_unlocks_each_ability() {
    // The defaults of Ubuntu: Yama at 1, perf_event_paranoid at 4.
    let access = access(&settings(Some(4), Some(1), 0));
    assert_eq!(access.tier, Tier::Unprivileged);
    assert!(allowed(&access, "process_state"));
    assert!(allowed(&access, "trace_started_program"));
    assert!(!allowed(&access, "thread_positions"));
    assert!(!allowed(&access, "attach_running"));
    assert!(!allowed(&access, "cpu_samples"));
    assert!(
        unlock(&access, "attach_running")
            .unwrap()
            .contains("kernel.yama.ptrace_scope=0")
    );
    assert!(
        unlock(&access, "thread_positions")
            .unwrap()
            .contains("kernel.yama.ptrace_scope=0")
    );
    assert!(
        unlock(&access, "cpu_samples")
            .unwrap()
            .contains("kernel.perf_event_paranoid=2")
    );
    // At 2 a program that asks to be traced is refused as well.
    let admin_only = damsel_observe::access(&settings(Some(2), Some(2), 0));
    assert!(!allowed(&admin_only, "trace_started_program"));
    assert!(!allowed(&admin_only, "attach_running"));
}

#[test]
fn the_capabilities_of_root_give_the_privileged_tier() {
    let root = CAP_SYS_PTRACE | CAP_SYS_ADMIN | CAP_PERFMON;
    let access = access(&settings(Some(4), Some(2), root));
    assert_eq!(access.tier, Tier::Privileged);
    for id in [
        "process_state",
        "thread_positions",
        "trace_started_program",
        "attach_running",
        "cpu_samples",
        "kernel_events",
    ] {
        assert!(allowed(&access, id), "{id}");
        assert_eq!(unlock(&access, id), None, "{id}");
    }
    assert_eq!(access.next_tier, None);
    // The two capabilities ADR-0004 names are enough without user id 0.
    let two = damsel_observe::access(&KernelSettings {
        perf_event_paranoid: Some(4),
        ptrace_scope: Some(1),
        effective_uid: Some(1000),
        capabilities: Some(CAP_PERFMON | CAP_SYS_PTRACE),
        initial_user_namespace: Some(true),
    });
    assert_eq!(two.tier, Tier::Privileged);
    // User id 0 without the capabilities (a container that drops them)
    // is not privileged.
    let bare_root = damsel_observe::access(&KernelSettings {
        perf_event_paranoid: Some(2),
        ptrace_scope: Some(1),
        effective_uid: Some(0),
        capabilities: Some(0),
        initial_user_namespace: Some(true),
    });
    assert_eq!(bare_root.tier, Tier::Unprivileged);
    assert!(!allowed(&bare_root, "attach_running"));
    // Where the capability set cannot be read, user id 0 decides.
    let unread = damsel_observe::access(&KernelSettings {
        perf_event_paranoid: Some(2),
        ptrace_scope: Some(1),
        effective_uid: Some(0),
        capabilities: None,
        initial_user_namespace: Some(true),
    });
    assert_eq!(unread.tier, Tier::Privileged);
}

#[test]
fn capabilities_inside_a_user_namespace_do_not_hold_for_the_rest_of_the_machine() {
    // What `unshare -r` and a rootless container give: user id 0 and
    // every capability, in a user namespace of their own.
    let inside = |perf_event_paranoid, ptrace_scope| {
        access(&KernelSettings {
            perf_event_paranoid: Some(perf_event_paranoid),
            ptrace_scope: Some(ptrace_scope),
            effective_uid: Some(0),
            capabilities: Some(CAP_SYS_PTRACE | CAP_SYS_ADMIN | CAP_PERFMON),
            initial_user_namespace: Some(false),
        })
    };

    let access = inside(4, 1);
    assert_eq!(access.tier, Tier::Unprivileged);
    let outside = access.next_tier.as_deref().expect("a way up");
    assert!(outside.contains("user namespace"), "{outside}");

    // The kernel asks for the capabilities of the first namespace
    // before it opens performance events: the setting decides.
    assert!(!allowed(&access, "kernel_events"));
    assert!(reason(&access, "kernel_events").contains("user namespace"));
    assert!(
        unlock(&access, "kernel_events")
            .unwrap()
            .contains("user namespace")
    );
    assert!(!allowed(&access, "cpu_samples"));
    assert!(reason(&access, "cpu_samples").contains("kernel.perf_event_paranoid is 4"));
    assert!(allowed(&inside(2, 1), "cpu_samples"));
    assert!(!allowed(&inside(2, 1), "kernel_events"));

    // CAP_SYS_PTRACE holds for the processes of the namespace, and the
    // answer says that it is those only.
    assert!(allowed(&access, "process_state"));
    assert!(!reason(&access, "process_state").contains("any process"));
    for id in ["process_state", "thread_positions", "attach_running"] {
        assert!(allowed(&access, id), "{id}");
        assert!(
            reason(&access, id).contains("this user namespace"),
            "{id}: {}",
            reason(&access, id)
        );
    }
    let strict = inside(2, 2);
    assert!(allowed(&strict, "trace_started_program"));
    assert!(reason(&strict, "trace_started_program").contains("this user namespace"));

    // User id 0 in a namespace stands for nothing where the capability
    // set cannot be read.
    let unread = damsel_observe::access(&KernelSettings {
        perf_event_paranoid: Some(2),
        ptrace_scope: Some(1),
        effective_uid: Some(0),
        capabilities: None,
        initial_user_namespace: Some(false),
    });
    assert_eq!(unread.tier, Tier::Unprivileged);
    assert!(!allowed(&unread, "attach_running"));

    // A process without capabilities in a namespace is as outside one.
    let plain = damsel_observe::access(&KernelSettings {
        perf_event_paranoid: Some(2),
        ptrace_scope: Some(0),
        effective_uid: Some(1000),
        capabilities: Some(0),
        initial_user_namespace: Some(false),
    });
    assert_eq!(
        reason(&plain, "process_state"),
        "processes of the same user"
    );
    assert!(allowed(&plain, "attach_running"));

    // Where the namespace cannot be told, the capability set decides
    // as it did.
    let untold = damsel_observe::access(&KernelSettings {
        perf_event_paranoid: Some(4),
        ptrace_scope: Some(2),
        effective_uid: Some(0),
        capabilities: Some(CAP_SYS_PTRACE | CAP_SYS_ADMIN | CAP_PERFMON),
        initial_user_namespace: None,
    });
    assert_eq!(untold.tier, Tier::Privileged);
}

#[test]
fn yama_at_three_refuses_every_tracer_even_with_capabilities() {
    let root = CAP_SYS_PTRACE | CAP_SYS_ADMIN | CAP_PERFMON;
    let access = access(&settings(Some(2), Some(3), root));
    assert!(allowed(&access, "process_state"));
    assert!(!allowed(&access, "thread_positions"));
    assert!(!allowed(&access, "trace_started_program"));
    assert!(!allowed(&access, "attach_running"));
    // The setting cannot be lowered again without a reboot.
    assert_eq!(unlock(&access, "attach_running"), None);
    // Sampling and kernel events do not go through ptrace.
    assert!(allowed(&access, "cpu_samples"));
    assert!(allowed(&access, "kernel_events"));
}

#[test]
fn a_kernel_that_does_not_report_the_perf_setting_gives_no_samples() {
    let access = access(&settings(None, Some(0), 0));
    assert!(!allowed(&access, "cpu_samples"));
    assert_eq!(unlock(&access, "cpu_samples"), None);
}
