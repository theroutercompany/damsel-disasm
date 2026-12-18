//! `damsel observe`: a running process in the terms of the static
//! analysis.
//!
//! The collection is `damsel-observe`. This module adds what belongs to
//! the command line: the names a project has for the functions of a
//! module, and the text output.

use super::common::{
    AnalysisProjectMetaShim, CliRunError, analyzer_version, project_dir_for, project_json,
    resolve_project_dir,
};
use crate::output;
use clap::{Args, Subcommand};
use damsel_observe::{
    Access, FunctionName, KernelSettings, ModuleReport, NameSource, ObserveError, ProcessReport,
    ProjectUse, RegionNote, ThreadReport, ThreadState, ToolReport, ToolState,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Args)]
#[group(id = "Observe")]
#[command(
    about = "Observe a running process (Linux)",
    long_about = "Observe a running process in the terms of the static analysis.\n\n`observe snapshot <PID>` reads the memory map and the threads of a process once and places every waiting thread in a module and a function. `observe trace -- PROGRAM` runs a program under strace and shows its system calls, memory changes and their callers in the terms of the static analysis. `observe check` reports which tracing tools are installed and what the kernel settings allow this user to observe.\n\nLinux only. Nothing is changed in the observed process, and no kernel setting is changed."
)]
pub(crate) struct ObserveArgs {
    #[command(subcommand)]
    pub(crate) command: ObserveCommand,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ObserveCommand {
    /// One snapshot of a running process: modules, threads, memory
    #[command(
        long_about = "One snapshot of a running process: its modules, its threads, and a summary of its memory.\n\nEvery mapped file is listed as a module with its extent, its load bias, and whether the file now at that path is the file that is mapped. Only a regular file is opened. The memory map is read up to 256 MiB; a path over 16 KiB, or past 64 MiB of paths, is left out and no file is read for it; the notes say so. A file that was deleted or replaced on disk is listed with that reason, and nothing is placed in it. A module file over 1 GiB is listed as over the limit and not read, and so is a file that would take the files read for one snapshot past 4 GiB. The symbol tables kept for one snapshot stay within 1 GiB: a file past that, or one whose symbol table claims more names than the file can hold, is listed without symbols, and addresses in it are placed without a function name.\n\nEvery thread is listed with its state and CPU time. For a thread that waits in a system call the output gives the call number and the place it was called from: module, static address, and function. The function name comes from the project beside the module (`<file>.damsel`), when it belongs to this user and no other user can change the directories it is in, or from a project given with `--project`, and otherwise from the symbol table of the file. The output says which. The function names of one snapshot stay within 64 MiB in all: a thread past that shows the address of its function with `name left out`, and a note counts those threads.\n\nThe memory summary lists the mappings that can be written and executed, and the executable mappings with no file on disk behind them.\n\nReads `/proc/<PID>` only: the process is not stopped and no tracer is attached. Where the kernel hides thread positions from this user, `observe check` says why.\n\nExit codes:\n  0 => success\n  1 => typed command error (`process_not_found`, `permission_denied`, `unsupported_platform`, `project_not_found`)\n  2 => argument parsing failure"
    )]
    Snapshot {
        /// Process id
        pid: u32,
        /// Project to take function names from, for the module with the
        /// project's file name; may be given more than once
        #[arg(long = "project", value_name = "PROJECT")]
        projects: Vec<PathBuf>,
    },
    /// Report the tracing tools installed and what the kernel allows
    #[command(
        long_about = "Report what this machine allows for observation.\n\nLists the tracing tools found on `PATH` with their versions (strace, perf, bpftrace, gdb, lldb, frida, valgrind, rr, uftrace), the kernel settings `kernel.perf_event_paranoid` and `kernel.yama.ptrace_scope`, the rights of this user, and from those what may be observed and the command that allows what is refused. Inside a user namespace other than the initial one (a rootless container, `unshare -r`) the capabilities of this process count for the processes of that namespace only.\n\nRuns nothing but each tool with its version flag. Changes no setting. Exits with 0 whatever it finds."
    )]
    Check,
    /// Run a program under strace and show what it did, in the terms of the static analysis
    #[command(
        long_about = "Run a program under `strace`, or read saved strace logs, and show what the program did in the terms of the static analysis.\n\nThe program runs as `strace -ff -ttt -T -yy -k --seccomp-bpf -e trace=SET`: the kernel stops it only at the traced calls (about 0.4 ms each with stacks), and every other call runs at full speed. Its standard input, output and error are its own; with `--format json` its output goes to standard error so that standard output stays JSON.\n\nEvery stack frame strace printed is placed at a static address of its file and named from the project beside the file (`<file>.damsel`), a project given with `--project`, or the file's symbol table; the output says which. The file is the one at the path strace printed, as it is now: nothing in a trace proves it is the file that ran, and every file read is marked `identity: unverified`. A frame is not placed in a file that changed after the call was made (or up to 10 ms before it, a tick of the clock that dates the change), in a file whose symbols disagree with the names strace printed or that has no loadable segment at the offset of one of its frames, at a path that may hold a newline, or at a path that does not start at the root. Where strace named a symbol that none of the file's symbol tables holds, the frame is placed and marked (`tool_symbol_absent`): strace can know names from separate debug files. A frame in memory with no file behind it is tied to the traced call that mapped that memory.\n\nThe memory changes are replayed per address space (threads share one, a fork copies it, `execve` starts a new one) from `mmap`, `mprotect`, `munmap`, `mremap` and `brk`, in whole pages: of this kernel's size for a run, and of 4 KiB for saved logs unless `--page-size` gives the size where they were recorded (16384 or 65536 on some arm64 kernels; a log does not say). A size smaller than the real one can only add alarms; a larger one can lose them, and when a call in the logs names an address that is no multiple of the size given, a note says so and the count of alarms is marked incomplete. A `mprotect` that fails with ENOMEM, EACCES or EPERM has changed the pages before the place it failed at, and a trace does not say where that is: its alarm is raised for the pages it may have changed and says that the call failed (`call_failed`). Shared memory has one history for each of its pages, by the place of the page in the file (or in the anonymous shared mapping), once more than one mapping reaches them: a second `mmap` of the same file, a `mremap` with an old size of 0 or one that grows a shared mapping, the pages `MREMAP_DONTUNMAP` leaves behind, or a fork of the process that holds them (a fork costs nothing until the parent or the child changes its mappings). From then on, pages of it made or mapped executable after any shared mapping of those pages was writable raise `writable_to_executable`, and pages of it made or mapped writable after any mapping of those pages was executable raise `writable_and_executable`; such an alarm is marked `shared_history`, since the pages it names may never have had the other protection themselves. A write to a page of the file through a shared mapping is the same for a private mapping of that page: one that is mapped or made executable after it raises `writable_to_executable`; pages the private mapping wrote itself are its own. A `mprotect` to writable (without executable) that fails with EACCES (a file opened read-only) has changed the mappings before the one it was refused at and nothing from there on; a trace does not say which that is, so the last mapping of a file it covers that no successful call made writable is taken for it (a refusal by a security module at a later mapping is not seen). When the call covers pages no traced call mapped, or a mapping of something the replay does not know, or no such mapping, any mapping it covers may have changed. A file is known by the path strace printed for it. A mapping with `MAP_HUGETLB` is followed as whole huge pages, of the size its flags name (`21<<MAP_HUGE_SHIFT` for 2 MiB, `30<<MAP_HUGE_SHIFT` for 1 GiB, as strace prints them; a size that is no number from 1 to 63, is below a page or above 16 GiB makes the call one not followed) or else the default one for the page size (2 MiB for 4 KiB pages), so its alarm names the whole mapping; a file on hugetlbfs has no flag and is followed in pages of the base size, so an alarm for it can name fewer bytes than the mapping has. Alarms: `writable_to_executable` (pages that were writable since they were mapped are made executable: code the program wrote is about to run), `writable_and_executable` (both at once), `executable_without_file` (anonymous memory, the heap or a memfd made executable). Pages mapped before the first traced call (the program, the loader, the stack) start with an unknown protection and raise no alarm on that.\n\nWhat raises no alarm: memory attached with `shmat`, `remap_file_pages`, the pages a mapping made with `MAP_GROWSDOWN` grows into below it, the pages a `mprotect` with `PROT_GROWSDOWN` or `PROT_GROWSUP` changes beyond the ones it names, and calls whose arguments were not understood, a `mremap` with a flag this command does not know among them (all counted in a note, and the line `alarms:` then says that the count may be incomplete); executable memory from a file that was deleted or opened without a name (`O_TMPFILE`), which counts as a file; pages of a file written through a descriptor, through the same file under another path (strace prints a path, not the file), or through a mapping made by a process that was not traced or in logs without the paths of `-yy`; `personality(READ_IMPLIES_EXEC)`; writes through `/proc/PID/mem`. A program that knows it is traced can also rewrite the trace: the logs of a run are files of the user it runs as, so it can delete them, replace them, or push them past a limit. A clean report means these signs are absent from what was logged; it proves nothing about what was not logged.\n\nThe text output lists the alarms, the files opened, the network endpoints, and the timeline with the calling function of each call (the first frame outside the system call wrapper). `--format json` gives every event and frame, and holds once, by index, what stands behind memory (`backings`) and the functions frames are in (`functions`: a frame is `static_address` less the function's `address` into it).\n\n`--import PATH` reads logs of an earlier run instead: the prefix given to `strace -ff -o PREFIX` (files `PREFIX.<thread id>`), or a single log of one process. Record with `-ttt -T -yy -k` for times, descriptors and stacks. Logs with times of day (`-tt`) are put in order on the assumption that the recording ran for less than a day, and the report says so and marks the count of alarms incomplete. The number after a stack frame is an offset in the file of its module when strace was built with libunwind, and an address as `nm` gives it when built with libdw (`strace -V` says which); a run knows which, and for saved logs from a libdw build `--unwinder libdw` says so (a file whose text address is not its file offset would otherwise have its frames placed wrongly). The placing was checked against strace 6.8 built with either.\n\nLimits: 200,000 events per trace and 64 frames per call; 65,536 thread logs, lowest thread ids first; lines up to 64 KiB; reading stops once 256 MiB of logs are read, and the logs after that point are not opened (the logs are taken by thread id, not by time, lowest first). Frames are placed in 65,536 different files at most and in 1,048,576 different functions from symbol tables, and in as many again from projects, so `functions` in the JSON report holds up to 2,097,152 entries; the projects are asked about 1,048,576 different addresses all together, and a frame is not placed in a file with more than 1,024 loadable segments (the module of the file says so, and a note counts the frames). The replay holds up to 1,048,576 ranges of memory at one time, all processes together, and 1,048,576 runs of pages of shared memory (past that, a memory counts as all its pages, which can only add alarms, and a note says so), and goes over at most 2 ranges per byte of log (8,388,608 at least); past that it stops: the line `alarms:` says that the count is incomplete, `replay_stopped_at` and a note name the last event followed, and after it only the alarms a call raises by itself are reported (`writable_and_executable`, and `executable_without_file` for a new mapping). The function names shown stay within the size of the logs, and within 64 MiB for smaller logs. Module files are read within the limits of `observe snapshot`. A module file on a mount that does not answer (FUSE, a dead NFS server) holds the command for as long as the mount takes, here and in `observe snapshot`; Ctrl-C ends the command at once there; after a run, twice. With `--keep DIR`, DIR must be a directory that only you can write in, in a path of directories that others cannot write in (a sticky one such as /tmp is fine on the way), and a name that begins with `|` or `!` is refused (strace would take it for a command, or refuse it itself with `-ff`); nothing is created in a directory that is refused, and a `..` after a directory that does not exist yet is refused (`../logs` is fine). A signal to the command while the program runs (Ctrl-C, `kill`) is passed on to every process of the program, and the third one kills strace, and with `--seccomp-bpf` (the default) the program with it. When the program ends and the logs are whole, the report is written, with a note that a signal was passed on; when strace itself ended by the signal, was killed for the third, or the logs cannot be used, the directory of the logs is removed unless `--keep` names it and the error `interrupted` is given. A signal after strace has ended stops the analysis with `interrupted`, and a second one ends the command at once with the directory removed (SIGINT, SIGTERM, SIGHUP and SIGQUIT are taken; `--import` and `observe snapshot` take the default action). What is left out is counted in the notes; where it can hold a call that raises an alarm (events, lines or logs that were not read, memory that was not followed, a thread whose log has no end: strace stopped first, or the log was cut), the line `alarms:` says that the count may be incomplete (`alarms_incomplete` in JSON). Logs written to sit at these limits took up to 2.1 GiB of memory, 1.8 GiB of it for 12.8 million frames with a symbol each, and 47 s for the slowest replay; the names of the functions (up to the size of the logs) and the symbol indexes of the module files (1 GiB at most, as in `observe snapshot`) come on top. The report, text or JSON, is written as it is made and is never held whole. The text can be several times the size of the logs, since paths are shown with their control characters escaped; the name of a file on the line of a frame is cut at 255 characters. Linux only; needs `strace` on PATH.\n\nExit codes:\n  0 => success (the program's own exit status is in the output)\n  1 => typed command error (`invalid_args` for an unknown class of calls, `tool_missing`, `tool_failed`, `trace_not_found`, `trace_unreadable`, `trace_unwritable`, `interrupted`, `output_failed`, `unsupported_platform`, `project_not_found`)\n  2 => argument parsing failure"
    )]
    Trace {
        /// Classes of calls to trace: memory, process, files, network, all, or names of single calls; default memory,process,files,network
        #[arg(long = "syscalls", value_name = "CLASSES", value_delimiter = ',')]
        syscalls: Vec<String>,
        /// Project to take function names from, for the module with the project's file name; may be given more than once
        #[arg(long = "project", value_name = "PROJECT")]
        projects: Vec<PathBuf>,
        /// Keep the strace logs in this directory (created when missing; must not hold logs already; only you may be able to write in it, and its name must not begin with `|` or `!`)
        #[arg(long = "keep", value_name = "DIR", conflicts_with = "import")]
        keep: Option<PathBuf>,
        /// Read saved strace logs: the prefix of `strace -ff -o PREFIX`, or one log file
        #[arg(long = "import", value_name = "PATH", conflicts_with_all = ["program", "syscalls"])]
        import: Option<PathBuf>,
        /// Size of a page of memory where the saved logs were recorded, in bytes: 4096 (the default), 16384 or 65536
        #[arg(long = "page-size", value_name = "BYTES", requires = "import", conflicts_with = "program", value_parser = ["4096", "16384", "65536"])]
        page_size: Option<String>,
        /// What strace unwound the stacks of the saved logs with: libunwind (the default; the number after a frame is an offset in its file) or libdw (an address in the file, as `nm` shows it)
        #[arg(long = "unwinder", value_name = "NAME", requires = "import", conflicts_with = "program", value_parser = ["libunwind", "libdw"])]
        unwinder: Option<String>,
        /// Events of the timeline shown in text output; 0 shows all
        #[arg(long = "timeline", value_name = "N", default_value_t = super::observe_trace::DEFAULT_TIMELINE)]
        timeline: usize,
        /// The program to run and its arguments, after `--`
        #[arg(last = true, value_name = "PROGRAM", required_unless_present = "import")]
        program: Vec<std::ffi::OsString>,
    },
    /// Run a program under gdb and save the memory it makes executable after writing it
    #[command(
        long_about = "Run a program under `gdb` and save the memory it makes executable after writing it, at the moment it does so, before the program runs it. This is an aid for unpacking and inspecting programs that unpack themselves: it reads memory and changes nothing in the program.\n\nA generated gdb Python script (version 1, written to the output directory as `capture.py` with its driver `driver.gdb`) runs the program and stops it at `mprotect`, `pkey_mprotect`, `mmap`, `mremap`, `munmap`, `shmat`, `shmdt` and `personality`, by system call number (`munmap` and `shmdt` only to forget memory that was unmapped or detached: a mapping that is still there after the call is kept), and at `execve` (to forget everything that was known of the process). Where pages that are writable, or that were writable earlier and are not executable (RW, then R, then RX; RW, then NONE, then RWX), are made executable (`writable_to_executable`), where pages are made writable and executable at once by `mprotect` (`writable_and_executable`), or where a mapping that is both is moved by `mremap` (`writable_and_executable_moved`), the pages are read before the call runs and saved, with the address, the size, the protection before and after, the thread and its stack. When the call returns the result is checked: a call that failed is marked `call_failed` (nothing became executable), and when the new protection allows no writes the pages are read again, and if another thread wrote in the meantime the file holds the later bytes and the capture is marked `changed_after_capture`. A page that cannot be read (past the end of a mapped file) is left out with a note and does not drop the readable pages around it. What was writable earlier is known from the memory map at each of these calls, whatever made it writable (`mmap`, the heap, `.data`, `.bss`, the stack): every page that is writable when one of the calls is made is remembered until it is unmapped, replaced, or moved by `mremap` (its history moves with it), so RW, then R, then RX is seen for all of them; a call that asks for write counts only if it succeeds. A protection with `PROT_GROWSDOWN` is judged from the start of the mapping that holds the address, as the kernel applies it (the stack). Memory is also followed through `mremap` (moved, shrunk in place, replaced with `MREMAP_FIXED`, and mapped a second time with an old size of 0), and a SysV segment that is attached executable after it was attached writable is saved at the `shmat` (its bytes then; a write after the attach is not seen), and one that was attached writable and is attached again read-only is followed like the memory it is. A segment attached writable and executable (`SHM_EXEC`) is listed in the notes without bytes (`writable_and_executable_mapping`). On arm64 the tag in the top byte of an address is ignored, as the kernel does. A mapping made writable and executable by `mmap` is saved at once when it maps a file (the file's bytes are there); a new anonymous one holds no code yet, so it is listed in the notes without bytes (`writable_and_executable_mapping`) and no later capture is made for it.\n\nA child that the program forks is not followed (gdb 15 does not catch system calls in a child it keeps, and a parent that waits for a held child would not go on): the fork is noted (`child_not_followed`) and a flip in the child is not seen. When the program exits, at the time limit, when `damsel` is stopped, or when `damsel` is killed, every process below gdb is ended with the program: gdb is made the subreaper of its processes, so a process whose parent has exited (a double fork) is still below it, and the walk is repeated, stopping before killing, until none is left (a note, `process_walk_bounded`, says when a bound cut the walk, which also has a limit of 10 s in all). `damsel` is a subreaper too for the time of the run: if something kills gdb (a process of the program can), what gdb left is handed to `damsel`, and whenever gdb has ended, by itself or not, every new child of `damsel` and what is below it is stopped and killed. A run in which gdb ended before the program did is reported as `gdb_stopped` with a note and `damsel` exits with 3 after the report.\n\nFor each region the output directory holds `capture-NNNN.bin` (the bytes) and `capture-NNNN.elf`, the same bytes as a small ELF64 image with one executable segment at the address the region had in the program, so that `damsel` opens it: `damsel analyze capture-0001.elf` makes a project of it (`capture-0001.elf.damsel`) that `damsel disasm`, `decompile`, `functions`, `xrefs` and the rest read, at the addresses the code had. A region is saved in whole pages, so it also holds the zero bytes after the code the program wrote. `capture.jsonl` is the script's own log. The directory is created by this command, readable by this user only, and must not exist.\n\nThe program must be a little-endian ELF64 for x86-64 or arm64: a missing program (`program_not_found`), a script or another kind of file (`program_not_elf64`), a file this user cannot execute (`program_not_executable`) and a 32-bit or other-machine program (`unsupported_architecture`) are refused before gdb starts. The program is started by gdb itself and not through a shell, so its arguments are not expanded. Its standard input, output and error are its own; with `--format json` its output and gdb's go to standard error so that standard output stays JSON. gdb runs with `-nx`, with auto-loading of scripts off and with debuginfod off: neither your init files nor files next to the program are read, and nothing is fetched.\n\nLimits, for everything the program controls: `--max-captures` regions (default 64, at most 4096), `--max-bytes` per region (default 16 MiB, whole pages, at least 4096, at most 1 GiB), `--max-total-bytes` in all (default 256 MiB), `--max-stops` stops at the calls (default 200,000) and `--timeout` seconds for the whole run, the program included (default 120, at most 86,400). When a count or size limit is reached, a note says which, the catching ends and the program runs on untraced; at the time limit gdb is asked to end, which kills the program and its children, and gdb is killed after 3 s if it does not, and so is any process of the program that is left. SIGINT, SIGTERM and SIGHUP to `damsel` end the run the same way, the report says `interrupted` and names the signal (`interrupted_by_signal`), and `damsel` then exits with 128 plus the signal (130, 143, 129) after it has written the report; a signal that was ignored when `damsel` started (as under `nohup`) stays ignored. Ctrl-C at the terminal goes to the program, not to `damsel` (gdb gives the terminal to the program): a program that ignores SIGINT keeps running until the time limit, so send SIGINT or SIGTERM to `damsel` from another terminal, or set `--timeout`. A program that a signal ended is reported with `exit_signal`; if `damsel` is killed, gdb gets SIGTERM and ends the program. A program that kills both `damsel` and gdb leaves its processes running: nothing that runs as the same user can prevent that without a pid namespace or a cgroup. Stacks are cut at 16 frames, names at 256 characters, the memory map read at 8 MiB, the script's log at 64 MiB (a longer log gives a partial report with a `log_cut` note).\n\nWhat is not caught, and is not always noted: a flip in a forked child; a program that calls the 32-bit interface of the kernel (`int 0x80`) or the x32 interface; memory that is writable at one address and executable at another at the same time: only the bytes at the moment the executable mapping appears are saved, and a later write through the other mapping is not seen (noted for a SysV segment attached both ways in either order, or made executable or writable by `mprotect` while another attachment of it is writable or executable, `shared_writable_and_executable`, judged from the memory map at that time, for a second mapping that `mremap` makes, `shared_mapping_aliased`, and for a shared writable mapping of a memory file, `memfd_shared_writable`; a memory file with one writable and one executable mapping, and a mapping of another process, are not followed); `READ_IMPLIES_EXEC` set by `personality` (noted: `read_implies_exec`) or an executable stack, where memory is executable without a call that asks for it; a program that unpacks without a system call that changes protection (for example by running from memory that was executable from the start); a flip of a range that more than 2,048 separate writable ranges pushed out of the history (noted); after more than 2,048 segments were attached writable (noted, `writable_history_full`), every segment attached executable is saved at the attach, written or not, and a segment attached read-only is taken as written (so that `mprotect` making it executable is saved); each `shmdt` reads the memory map twice, so a program that detaches thousands of attachments is slowed by that, within `--max-stops` and `--timeout`. A program can use up the count limit on purpose with many flips of memory that holds no code, and run the real code after the catching has ended; a failed call still counts against the limit. A program can see that it is being debugged. It can also write to the output directory, which is a directory of the user it runs as, so a clean result proves nothing about what was not captured. One ptrace tracer per process: this cannot run together with `observe trace`, which uses strace, so it is a command of its own.\n\nChecked with gdb 15.1 on x86-64 Linux, and on arm64 by CI; another version runs with a note. Needs gdb with Python support on PATH; `observe check` shows what is installed.\n\nExit codes:\n  0 => success (the program's own exit status is in the output)\n  1 => typed command error (`invalid_args` for a limit out of range, `tool_missing`, `tool_failed`, `program_not_found`, `program_not_elf64`, `program_not_executable`, `unsupported_architecture`, `capture_unwritable`, `capture_unreadable`, `output_failed`, `unsupported_platform`)\n  2 => argument parsing failure\n  3 => gdb ended before the program did (`gdb_stopped`; the report is written first), except when the log was cut (`log_cut`): then the note is withheld and the exit is 0\n  129, 130, 143 => the run was ended by SIGHUP, SIGINT or SIGTERM to `damsel` (the report is written first)"
    )]
    Capture {
        /// Directory to create for the captures (must not exist)
        #[arg(long = "out", value_name = "DIR")]
        out: PathBuf,
        /// Most regions saved
        #[arg(long = "max-captures", value_name = "N", default_value_t = 64)]
        max_captures: u32,
        /// Most bytes saved of one region
        #[arg(long = "max-bytes", value_name = "BYTES", default_value_t = 16 << 20)]
        max_bytes: u64,
        /// Most bytes saved in all
        #[arg(long = "max-total-bytes", value_name = "BYTES", default_value_t = 256 << 20)]
        max_total_bytes: u64,
        /// Most stops at the memory calls before catching ends
        #[arg(long = "max-stops", value_name = "N", default_value_t = 200_000)]
        max_stops: u64,
        /// Seconds the whole run may take, the program included
        #[arg(long = "timeout", value_name = "SECONDS", default_value_t = 120)]
        timeout: u64,
        /// The program to run and its arguments, after `--`
        #[arg(last = true, value_name = "PROGRAM", required = true)]
        program: Vec<std::ffi::OsString>,
    },
}

pub(crate) fn handle_observe(
    command: ObserveCommand,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    match command {
        ObserveCommand::Snapshot { pid, projects } => {
            handle_snapshot(pid, &projects, output_settings)
        }
        ObserveCommand::Check => {
            handle_check(output_settings);
            Ok(())
        }
        ObserveCommand::Trace {
            syscalls,
            projects,
            keep,
            import,
            page_size,
            unwinder,
            timeline,
            program,
        } => super::observe_trace::handle_trace(
            super::observe_trace::TraceRequest {
                program: &program,
                import: import.as_deref(),
                syscalls: &syscalls,
                projects: &projects,
                keep: keep.as_deref(),
                page_size: page_size.and_then(|size| size.parse().ok()),
                unwinder: unwinder.as_deref(),
                timeline,
            },
            output_settings,
        ),
        ObserveCommand::Capture {
            out,
            max_captures,
            max_bytes,
            max_total_bytes,
            max_stops,
            timeout,
            program,
        } => super::observe_capture::handle_capture(
            super::observe_capture::CaptureRequest {
                program: &program,
                out: &out,
                limits: damsel_observe::capture::CaptureLimits {
                    max_captures,
                    max_bytes,
                    max_total_bytes,
                    max_stops,
                    timeout_seconds: timeout,
                },
            },
            output_settings,
        ),
    }
}

fn map_observe_error(error: ObserveError) -> CliRunError {
    let message = error.to_string();
    match error {
        ObserveError::UnsupportedPlatform => CliRunError::command("unsupported_platform", message),
        ObserveError::ProcessNotFound { .. } => CliRunError::command("process_not_found", message),
        ObserveError::PermissionDenied { .. } => CliRunError::command(
            "permission_denied",
            format!(
                "{message}: the process belongs to another user, or the kernel restricts who may inspect it; `damsel observe check` reports what this user may read"
            ),
        ),
        ObserveError::Io { .. } => CliRunError::command("observe_read_error", message),
        ObserveError::Parse(_) => CliRunError::command("observe_parse_error", message),
    }
}

/// A project named with `--project`.
struct GivenProject {
    dir: PathBuf,
    /// Name of the file the project is for: the directory name without
    /// `.damsel`.
    file_name: Option<String>,
    used: bool,
}

/// How far a project is known to describe the mapped file. A project
/// does not record the identity of the file it was made from yet, so
/// the match is by path or by file name.
pub(crate) const IDENTITY_UNVERIFIED: &str = "unverified";

fn same_file_on_disk(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

/// Whether `path` itself (a link is not followed) belongs to user `uid`.
pub(crate) fn owned_by(path: &Path, uid: Option<u32>) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::symlink_metadata(path), uid) {
            (Ok(metadata), Some(uid)) => metadata.uid() == uid,
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, uid);
        false
    }
}

/// Whether no user but `uid` and root can change what `dir` names: `dir`
/// is absolute and in plain form, and every directory from the root
/// down to it is a directory (not a link), belongs to one of them and
/// is writable by no one else. Two exceptions: a directory on the way
/// that is sticky (`/tmp`), where others may add entries but not rename
/// or remove ours; and a directory of a user other than root, without
/// an ACL, that only the user's private group can write (umask 002 with
/// user private groups). The project directory itself is never open to
/// others. A project is opened by its path some time after it was
/// looked at; in a directory another user can change, that user could
/// put another project there in between.
pub(crate) fn trusted_dir(dir: &Path, uid: Option<u32>) -> bool {
    trusted_dir_in(dir, uid, None)
}

/// As `trusted_dir`, with the text of `/etc/passwd` and `/etc/group`
/// given (in this order) instead of read: a test can then say whose
/// private group a group is, whoever runs it.
fn trusted_dir_in(dir: &Path, uid: Option<u32>, files: Option<(&str, &str)>) -> bool {
    trusted_dir_at(dir, uid, files, 0)
}

/// As `trusted_dir`, for a directory that is on the way to the one a
/// caller will use (the nearest one that exists, when the rest is yet to
/// be made): a sticky directory such as `/tmp` is fine there, as it is
/// on the way in `trusted_dir`.
pub(crate) fn trusted_dir_on_the_way(dir: &Path, uid: Option<u32>) -> bool {
    trusted_dir_at(dir, uid, None, 1)
}

/// `first_depth` is the depth the last component of `dir` counts as;
/// the project directory itself is depth 0.
fn trusted_dir_at(
    dir: &Path,
    uid: Option<u32>,
    files: Option<(&str, &str)>,
    first_depth: usize,
) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Some(uid) = uid else {
            return false;
        };
        // The path as given, not looked up again: a link anywhere on it
        // is not a directory to `symlink_metadata`, so it is refused.
        // The path must be in its plain form: `..` could leave the
        // directories judged, and a trailing `/` or `/.` would follow a
        // link at the end.
        let plain: PathBuf = dir.components().collect();
        if !dir.is_absolute()
            || plain.as_os_str() != dir.as_os_str()
            || dir
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return false;
        }
        // A directory of the user that only the user's private group can
        // write is the user's alone (umask 002 with user private groups).
        let mut files: Option<(String, String)> =
            files.map(|(passwd, group)| (passwd.to_string(), group.to_string()));
        let mut private_to_user = |gid: u32| {
            let (passwd, group) = files.get_or_insert_with(|| {
                let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
                (read("/etc/passwd"), read("/etc/group"))
            });
            private_group(gid, uid, passwd, group)
        };
        dir.ancestors().enumerate().all(|(depth, component)| {
            let depth = depth + first_depth;
            std::fs::symlink_metadata(component).is_ok_and(|metadata| {
                let owner = metadata.uid();
                if !metadata.is_dir() || (owner != uid && owner != 0) {
                    return false;
                }
                let mode = metadata.mode();
                // Root has no private group of a login user: a group-writable
                // directory of root is one an ACL or an administrator
                // opened. With an ACL the group bits are its mask, and
                // the users it names are not in the group.
                let group_ok = mode & 0o020 == 0
                    || (uid != 0
                        && owner == uid
                        && !has_acl(component)
                        && private_to_user(metadata.gid()));
                let closed = group_ok && mode & 0o002 == 0;
                // Sticky directories (`/tmp`) on the way are fine: others
                // may add entries there but not rename or remove ours.
                // The project directory itself is never open to others.
                closed || (depth > 0 && mode & 0o1000 != 0)
            })
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, uid, files, first_depth);
        false
    }
}

/// Whether `path` itself (a link is not followed) has an access ACL.
/// Anything but a clear "no" counts as yes.
fn has_acl(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return true;
        };
        // SAFETY: both strings are NUL-terminated and live for the call;
        // a null buffer of size 0 asks only for the size.
        let size = unsafe {
            libc::lgetxattr(
                path.as_ptr(),
                c"system.posix_acl_access".as_ptr(),
                std::ptr::null_mut(),
                0,
            )
        };
        if size >= 0 {
            return true;
        }
        let error = std::io::Error::last_os_error().raw_os_error();
        !matches!(error, Some(libc::ENODATA) | Some(libc::ENOTSUP))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        true
    }
}

/// Whether group `gid` is the private group of user `uid`, from the
/// text of `/etc/passwd` and `/etc/group`.
///
/// It is private when it is named after the user, lists no members, and
/// is no other user's primary group. A user or group missing from the
/// files (one served by a directory service) gives false.
pub(crate) fn private_group(gid: u32, uid: u32, passwd: &str, group: &str) -> bool {
    // name:password:id:...
    fn entries(text: &str) -> Vec<Vec<&str>> {
        text.lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| line.split(':').collect::<Vec<_>>())
            .filter(|fields| fields.len() >= 4)
            .collect()
    }
    let users = entries(passwd);
    let Some(user) = users
        .iter()
        .find(|fields| fields[2].parse::<u32>() == Ok(uid))
    else {
        return false;
    };
    // Every entry with the number counts: the system takes members
    // from all of them.
    let groups = entries(group);
    let mut named = groups
        .iter()
        .filter(|fields| fields[2].parse::<u32>() == Ok(gid))
        .peekable();
    if named.peek().is_none() {
        return false;
    }
    let only_the_user = named.all(|entry| entry[0] == user[0] && entry[3].trim().is_empty());
    let others_primary = users.iter().any(|fields| {
        fields[2].parse::<u32>() != Ok(uid) && fields[3].parse::<u32>() == Ok(gid)
    });
    only_the_user && !others_primary
}

/// The project directory beside the file at `path`, when it holds a
/// project.
///
/// The directory is taken by its real path, links resolved: that path
/// is the one `trusted_dir` judges, and the one opened. A link on the
/// way, in a directory of the observed program's owner, could otherwise
/// point at a project that passes the check and then at another one.
pub(crate) fn beside_project(path: &Path) -> Option<PathBuf> {
    let beside = std::fs::canonicalize(project_dir_for(path)).ok()?;
    // The path is carried as text and opened from that text: a path
    // that is not UTF-8 would be opened as another one.
    beside.to_str()?;
    beside.join("project.db").is_file().then_some(beside)
}

/// Text that the observed process or its files chose, made safe to
/// print on a terminal: control characters (escape sequences, carriage
/// returns, newlines) and the characters that reorder text on screen
/// are written as escapes, and a backslash as two, so that an escape
/// in the text itself does not read as one of these.
pub(crate) fn shown(text: &str) -> std::borrow::Cow<'_, str> {
    let unsafe_char = |character: char| {
        character.is_control()
            || matches!(
                character,
                '\\'
                    | '\u{61c}'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
            )
    };
    if !text.chars().any(unsafe_char) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for character in text.chars() {
        if character == '\\' {
            out.push_str("\\\\");
        } else if unsafe_char(character) {
            if (character as u32) < 0x80 {
                out.push_str(&format!("\\x{:02x}", character as u32));
            } else {
                out.push_str(&format!("\\u{{{:x}}}", character as u32));
            }
        } else {
            out.push(character);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// The project to ask for the names of `module`, and what to say when
/// it is not used after all.
///
/// A project named with `--project` is used for the module with its
/// file name. Otherwise the project beside the module is used when it
/// belongs to user `own_uid` and is not older than the file.
fn project_of(
    module: &ModuleReport,
    given: &mut [GivenProject],
    own_uid: Option<u32>,
) -> Option<ProjectUse> {
    let opened_at = module.opened_at.as_deref()?;
    if !module.image {
        return None;
    }
    let path = Path::new(&module.path);
    let file_name = path.file_name()?.to_str()?;
    let project_use = |dir: &Path, used: bool, detail: &str| ProjectUse {
        path: dir.display().to_string(),
        used,
        identity: IDENTITY_UNVERIFIED,
        detail: Some(detail.to_string()),
    };

    if let Some(project) = given
        .iter_mut()
        .find(|project| project.file_name.as_deref() == Some(file_name))
    {
        project.used = true;
        return Some(project_use(
            &project.dir,
            true,
            "given on the command line, matched by file name",
        ));
    }

    let beside = beside_project(path)?;
    let store = beside.join("project.db");
    if !trusted_dir(&beside, own_uid) {
        return Some(project_use(
            &beside,
            false,
            "another user can change the directories the project is in; name it with `--project` to use it",
        ));
    }
    // The path of the memory map is a path of the observed process. A
    // project beside that path here is about the mapped file only when
    // the path names the same file here.
    if !same_file_on_disk(path, Path::new(opened_at)) {
        return None;
    }
    // The directory of the observed program belongs to whoever runs
    // that program. A project found there is opened, and its index is
    // written, with the rights of this process: only a project of this
    // user is taken without being named.
    if !(owned_by(&beside, own_uid) && owned_by(&store, own_uid)) {
        return Some(project_use(
            &beside,
            false,
            "the project belongs to another user; name it with `--project` to use it",
        ));
    }
    let modified = |path: &Path| std::fs::metadata(path).and_then(|metadata| metadata.modified());
    if let (Ok(file), Ok(project)) = (modified(path), modified(&store))
        && file > project
    {
        return Some(project_use(
            &beside,
            false,
            "the project is older than the file: the file changed after the project was last written; `damsel analyze --refresh` makes a new one",
        ));
    }
    Some(project_use(&beside, true, "beside the file"))
}

/// Where the functions of a project are asked for.
pub(crate) trait FunctionSource {
    /// Start of the function that holds `address`.
    fn start_of(&self, address: u64) -> Result<Option<u64>, String>;
    /// Name of the function that starts at `start`: the recovered
    /// name, or the one the analyst gave it.
    fn name_of(&self, start: u64) -> Result<Option<String>, String>;
    /// Length in bytes of that name, without reading it: a name that
    /// will be left out is then not copied out of the store (the store
    /// may still read it into its own buffer to find the row, issue
    /// #562).
    fn name_len_of(&self, start: u64) -> Result<Option<u64>, String>;
}

impl FunctionSource for damsel_project::nav::Nav {
    fn start_of(&self, address: u64) -> Result<Option<u64>, String> {
        self.function_containing(address)
            .map_err(|error| error.to_string())
    }

    fn name_of(&self, start: u64) -> Result<Option<String>, String> {
        Ok(self
            .function_at(start)
            .map_err(|error| error.to_string())?
            .and_then(|function| function.name))
    }

    fn name_len_of(&self, start: u64) -> Result<Option<u64>, String> {
        self.function_name_len(start)
            .map_err(|error| error.to_string())
    }
}

/// What a project says of the name of one function, kept for the
/// threads after the first one in it.
enum KnownName {
    /// The project has no name for it.
    Unnamed,
    /// Its name. It was kept because it fit in what was left of the
    /// budget plus the name the asker held, which goes back to the
    /// budget. So the names kept here are bounded by the budget plus the
    /// names the threads held when the project was asked (about twice
    /// the budget), not by the budget alone.
    Named(String),
    /// Its name, of this many bytes, did not fit in what was left of
    /// the budget, and was not kept (nor copied out of the store: the
    /// length is asked first). A thread of this function that comes later, and is not
    /// named yet, asks the project again when more is left. The thread
    /// that was left out is not asked again: a thread is named by a
    /// project once, so it stays `name_left_out` even if room is freed
    /// afterwards.
    LeftOut(u64),
}

/// A project opened for one snapshot, with what it has said so far.
///
/// The observed process chooses where its threads wait and how many
/// files it maps, and one project can serve many mapped files. So what
/// is kept stays with the project for the whole snapshot: an address
/// keeps the start of its function, and a function keeps its name once.
/// The project is read once for a name, however many threads and
/// modules are in the function and whether the name fits or not.
pub(crate) struct OpenedProject<S> {
    source: S,
    starts: HashMap<u64, Option<u64>>,
    known: HashMap<u64, KnownName>,
}

/// Open the navigation index of the project at `project_dir`. This
/// builds the index when it is missing or stale.
pub(crate) fn open_project(project_dir: &Path) -> Result<OpenedProject<damsel_project::nav::Nav>, String> {
    use damsel_project::{Create, open_store};

    let meta = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(&project_dir.join("project.db"), Create::Existing, &meta)
        .map_err(|error| error.to_string())?;
    let (nav, _) = super::common::open_index_unless_orphaned(&store, project_dir)
        .map_err(|error| error.message)?;
    Ok(OpenedProject::new(nav))
}

/// What is left of the bytes of function names one report may hold.
pub(crate) struct NameBudget {
    left: u64,
    /// Threads whose function name was left out before any project
    /// was asked.
    before: usize,
}

impl NameBudget {
    /// The budget of a report whose threads already hold the names they
    /// hold.
    pub(crate) fn after(threads: &[ThreadReport]) -> Self {
        let held: u64 = threads.iter().map(held_name).sum();
        Self {
            left: damsel_observe::FUNCTION_NAME_BUDGET.saturating_sub(held),
            before: names_left_out(threads),
        }
    }

    /// A budget of `budget` bytes of which `held` are held already,
    /// in a report that came with `left_out` names left out.
    pub(crate) fn holding(budget: u64, held: u64, left_out: usize) -> Self {
        Self {
            left: budget.saturating_sub(held),
            before: left_out,
        }
    }

    /// `bytes` of names are held no longer.
    pub(crate) fn give_back(&mut self, bytes: u64) {
        self.left = self.left.saturating_add(bytes);
    }

    /// Say in `notes` how many names are left out now that projects
    /// have named threads. The count the report came with is replaced:
    /// a project can name a thread whose name was left out, and can
    /// leave a name out itself.
    pub(crate) fn finish(self, notes: &mut Vec<String>, threads: &[ThreadReport]) {
        self.finish_with(
            notes,
            names_left_out(threads),
            damsel_observe::names_left_out_note,
        );
    }

    /// As `finish`, for a report that counts `now` names left out and
    /// tells a count with `note`.
    pub(crate) fn finish_with(
        self,
        notes: &mut Vec<String>,
        now: usize,
        note: impl Fn(usize) -> String,
    ) {
        if now == self.before {
            return;
        }
        if self.before > 0 {
            let told = note(self.before);
            notes.retain(|kept| *kept != told);
        }
        if now > 0 {
            notes.push(note(now));
        }
    }
}

/// Bytes of the function name `thread` holds.
fn held_name(thread: &ThreadReport) -> u64 {
    thread
        .place
        .as_ref()
        .and_then(|place| place.function.as_ref()?.name.as_ref())
        .map_or(0, |name| name.len() as u64)
}

/// Threads in a function whose name was left out.
fn names_left_out(threads: &[ThreadReport]) -> usize {
    threads
        .iter()
        .filter_map(|thread| thread.place.as_ref()?.function.as_ref())
        .filter(|function| function.name_left_out)
        .count()
}

impl<S: FunctionSource> OpenedProject<S> {
    pub(crate) fn new(source: S) -> Self {
        Self {
            source,
            starts: HashMap::new(),
            known: HashMap::new(),
        }
    }

    /// Bytes of names kept for the threads to come.
    #[cfg(test)]
    fn kept_bytes(&self) -> u64 {
        self.known
            .values()
            .map(|known| match known {
                KnownName::Named(name) => name.len() as u64,
                KnownName::Unnamed | KnownName::LeftOut(_) => 0,
            })
            .sum()
    }

    /// Where the function of this project that holds `address` starts.
    /// The project is asked once for an address.
    pub(crate) fn start_at(&mut self, address: u64) -> Result<Option<u64>, String> {
        if let Some(start) = self.starts.get(&address) {
            return Ok(*start);
        }
        let start = self.source.start_of(address)?;
        self.starts.insert(address, start);
        // A function holds its own first address.
        if let Some(start) = start {
            self.starts.insert(start, Some(start));
        }
        Ok(start)
    }

    /// Whether the project knows the function that starts at `start`
    /// and has no name for it. A function with a name is not read here.
    pub(crate) fn has_no_name(&mut self, start: u64) -> Result<bool, String> {
        match self.known.get(&start) {
            Some(KnownName::Unnamed) => return Ok(true),
            Some(_) => return Ok(false),
            None => {}
        }
        let unnamed = self.source.name_len_of(start)?.is_none();
        if unnamed {
            self.known.insert(start, KnownName::Unnamed);
        }
        Ok(unnamed)
    }

    /// How many answers about addresses are kept.
    pub(crate) fn addresses_kept(&self) -> usize {
        self.starts.len()
    }

    /// As `start_at`, for a caller that asks about addresses a log
    /// names: once the project was asked about `limit` addresses, an
    /// address it was not asked about before is not looked up
    /// (`Ok(None)`), so that what is kept of its answers stays within
    /// `limit` entries.
    pub(crate) fn start_at_within(
        &mut self,
        address: u64,
        limit: usize,
    ) -> Result<Option<Option<u64>>, String> {
        if !self.starts.contains_key(&address) && self.starts.len() >= limit {
            return Ok(None);
        }
        self.start_at(address).map(Some)
    }

    /// The function of this project that holds `address`, with a copy
    /// of its name while the budget lasts. `held` is the bytes of name
    /// the asker holds for that address now: they go back to the budget
    /// when the project's answer takes their place.
    ///
    /// `Ok(None)` when the project has no function there, and also when
    /// the asker holds a name and the project has no name that replaces
    /// it (the function is unnamed there, or its name does not fit):
    /// the asker keeps the name it holds, and the budget is not changed.
    pub(crate) fn function_of(
        &mut self,
        address: u64,
        held: u64,
        names: &mut NameBudget,
    ) -> Result<Option<FunctionName>, String> {
        let Some(start) = self.start_at(address)? else {
            return Ok(None);
        };
        // What would be left once the held name is given back.
        let room = names.left.saturating_add(held);
        let fits = |bytes: u64| bytes <= room;
        let name = match self.known.get(&start) {
            Some(KnownName::Unnamed) => None,
            Some(KnownName::Named(name)) if fits(name.len() as u64) => Some(name.clone()),
            Some(KnownName::Named(_)) => return Ok(self.left_out(start, address, held)),
            Some(KnownName::LeftOut(bytes)) if !fits(*bytes) => {
                return Ok(self.left_out(start, address, held));
            }
            // Not asked yet, or left out when there was less room: the
            // length is asked first, and the name is copied out of the
            // store only when it fits, so a name that is left out is not
            // copied. It is kept or given out once it is read.
            Some(KnownName::LeftOut(_)) | None => match self.source.name_len_of(start)? {
                None => {
                    self.known.insert(start, KnownName::Unnamed);
                    None
                }
                Some(bytes) if !fits(bytes) => {
                    self.known.insert(start, KnownName::LeftOut(bytes));
                    return Ok(self.left_out(start, address, held));
                }
                Some(_) => match self.source.name_of(start)? {
                    None => {
                        self.known.insert(start, KnownName::Unnamed);
                        None
                    }
                    Some(name) if fits(name.len() as u64) => {
                        self.known.insert(start, KnownName::Named(name.clone()));
                        Some(name)
                    }
                    // Longer than its length said a moment ago.
                    Some(name) => {
                        self.known
                            .insert(start, KnownName::LeftOut(name.len() as u64));
                        return Ok(self.left_out(start, address, held));
                    }
                },
            },
        };
        // The project knows the function and has no name for it: a name
        // the asker holds stays, with its source.
        if name.is_none() && held > 0 {
            return Ok(None);
        }
        names.left = room - name.as_ref().map_or(0, |name| name.len() as u64);
        Ok(Some(FunctionName {
            name,
            address: start,
            offset: address - start,
            source: NameSource::Project,
            name_left_out: false,
        }))
    }

    /// The answer when the project's name for the function at `start`
    /// does not fit: nothing when the asker holds a name (it keeps it),
    /// else the function with its name left out.
    fn left_out(&self, start: u64, address: u64, held: u64) -> Option<FunctionName> {
        (held == 0).then_some(FunctionName {
            name: None,
            address: start,
            offset: address - start,
            source: NameSource::Project,
            name_left_out: true,
        })
    }

    /// Name the threads at `placed` with the function of this project
    /// that their static address is in: the recovered function, under
    /// the name the analyst gave it. Each thread gets a copy of the
    /// name while the budget lasts.
    pub(crate) fn name_threads(
        &mut self,
        placed: &[usize],
        threads: &mut [ThreadReport],
        names: &mut NameBudget,
    ) -> Result<(), String> {
        for index in placed {
            let held = held_name(&threads[*index]);
            let Some(place) = threads[*index].place.as_mut() else {
                continue;
            };
            let Some(address) = place.static_address else {
                continue;
            };
            // A thread is named by a project once. So a name taken from
            // the budget for a project is never given back, and the
            // names kept here stay within the budget.
            if place
                .function
                .as_ref()
                .is_some_and(|function| function.source == NameSource::Project)
            {
                continue;
            }
            if let Some(function) = self.function_of(address, held, names)? {
                place.function = Some(function);
            }
        }
        Ok(())
    }
}

/// Name the threads of `modules` from the projects the modules use.
/// `choose` says which project a module uses and `open` opens one by
/// its path; they are the seams of the wiring, so that it can be tested
/// without files.
///
/// The observed process chooses how many modules and threads there
/// are: the threads are sorted by module once, and a project is opened
/// once however many modules it is used for. A project that could not
/// be read is given up for every module after it. The modules are taken
/// in the order of their paths, so that the names the budget keeps do
/// not depend on where the system mapped them.
fn name_modules<S: FunctionSource>(
    modules: &mut [ModuleReport],
    threads: &mut [ThreadReport],
    notes: &mut Vec<String>,
    mut choose: impl FnMut(&ModuleReport) -> Option<ProjectUse>,
    mut open: impl FnMut(&str) -> Result<OpenedProject<S>, String>,
) {
    let mut placed: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, thread) in threads.iter().enumerate() {
        if let Some(place) = &thread.place
            && let (Some(module), Some(_)) = (&place.module, place.static_address)
        {
            placed.entry(module.clone()).or_default().push(index);
        }
    }
    let mut opened: HashMap<String, Result<OpenedProject<S>, String>> = HashMap::new();
    let mut names = NameBudget::after(threads);
    // The modules are in the order of their addresses, which the system
    // chooses anew for each run. Which names the budget keeps must not
    // depend on that: the modules are taken by path (and by place for
    // two of one path).
    let mut order: Vec<usize> = (0..modules.len()).collect();
    order.sort_by(|a, b| modules[*a].path.cmp(&modules[*b].path));
    for at in order {
        let module = &mut modules[at];
        let Some(mut project) = choose(module) else {
            continue;
        };
        if project.used {
            let slot = opened
                .entry(project.path.clone())
                .or_insert_with(|| open(&project.path));
            let named = match slot {
                Ok(opened) => opened.name_threads(
                    placed.get(&module.path).map_or(&[], Vec::as_slice),
                    threads,
                    &mut names,
                ),
                Err(error) => Err(error.clone()),
            };
            if let Err(error) = named {
                // A project that failed to be read is not asked again
                // for the next module that uses it.
                *slot = Err(error.clone());
                project.used = false;
                project.detail = Some(format!("the project could not be read: {error}"));
            }
        }
        module.project = Some(project);
    }
    names.finish(notes, threads);
}

fn add_project_names(report: &mut ProcessReport, projects: &[PathBuf]) -> Result<(), CliRunError> {
    let mut given = projects
        .iter()
        .map(|project| {
            let dir = resolve_project_dir(project)?;
            // The path is carried as text and opened from that text: a
            // path that is not UTF-8 would open another project than
            // the one named.
            if dir.to_str().is_none() {
                return Err(CliRunError::command(
                    "project_not_found",
                    format!(
                        "the project path `{}` is not valid UTF-8; name it with a path that is",
                        shown(&dir.to_string_lossy())
                    ),
                ));
            }
            let file_name = dir
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".damsel"))
                .map(str::to_string);
            Ok(GivenProject {
                dir,
                file_name,
                used: false,
            })
        })
        .collect::<Result<Vec<_>, CliRunError>>()?;

    let own_uid = KernelSettings::read().effective_uid;
    let ProcessReport {
        modules,
        threads,
        notes,
        ..
    } = report;
    name_modules(
        modules,
        threads,
        notes,
        |module| project_of(module, &mut given, own_uid),
        |path| open_project(Path::new(path)),
    );

    for project in given.iter().filter(|project| !project.used) {
        report.notes.push(match &project.file_name {
            Some(file_name) => format!(
                "project {} was not used: no file named `{file_name}` is mapped and readable in this process",
                project.dir.display()
            ),
            None => format!(
                "project {} was not used: its directory name does not end in `.damsel`, so the file it is for is not known",
                project.dir.display()
            ),
        });
    }
    Ok(())
}

fn handle_snapshot(
    pid: u32,
    projects: &[PathBuf],
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let mut report = damsel_observe::report(pid).map_err(map_observe_error)?;
    add_project_names(&mut report, projects)?;

    if output_settings.format == output::OutputFormat::Json {
        let mut value = serde_json::to_value(&report).unwrap_or_default();
        if let Some(object) = value.as_object_mut() {
            object.insert("command".to_string(), "observe snapshot".into());
        }
        println!("{}", project_json(value));
    } else {
        print!("{}", snapshot_text(&report));
    }
    Ok(())
}

/// A byte count in the largest binary unit that keeps it above 1.
fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn state_text(state: ThreadState) -> String {
    match state {
        ThreadState::Running => "running".to_string(),
        ThreadState::Sleeping => "sleeping".to_string(),
        ThreadState::Uninterruptible => "uninterruptible".to_string(),
        ThreadState::Stopped => "stopped".to_string(),
        ThreadState::TracingStop => "tracing stop".to_string(),
        ThreadState::Zombie => "zombie".to_string(),
        ThreadState::Dead => "dead".to_string(),
        ThreadState::Idle => "idle".to_string(),
        ThreadState::Other(letter) => format!("state {letter}"),
    }
}

pub(crate) fn function_text(function: &FunctionName) -> String {
    let name = function
        .name
        .clone()
        .unwrap_or_else(|| format!("sub_{:x}", function.address));
    format!("{}+{:#x}", shown(&name), function.offset)
}

fn place_text(thread: &ThreadReport) -> Option<String> {
    let Some(place) = &thread.place else {
        return match thread.activity {
            "unknown" => Some("position not shown by the kernel".to_string()),
            _ => None,
        };
    };
    let address = thread.program_counter.unwrap_or_default();
    if let Some(unresolved) = &place.unresolved {
        return Some(format!(
            "at {address:#x}  not placed ({}): {}",
            unresolved.reason,
            shown(&unresolved.detail)
        ));
    }
    let module = shown(place.module.as_deref().unwrap_or("?"));
    let static_address = place.static_address.unwrap_or_default();
    Some(match &place.function {
        Some(function) => format!(
            "at {} in {module} ({static_address:#x})  [{}{}]",
            function_text(function),
            match function.source {
                NameSource::ElfSymbols => "elf symbols",
                NameSource::Project => "project",
            },
            if function.name_left_out {
                ", name left out"
            } else {
                ""
            }
        ),
        None => format!("at {static_address:#x} in {module}  [no name]"),
    })
}

fn region_lines(out: &mut String, title: &str, regions: &[RegionNote]) {
    if regions.is_empty() {
        out.push_str(&format!("  {title}: none\n"));
        return;
    }
    out.push_str(&format!("  {title}: {}\n", regions.len()));
    for region in regions {
        out.push_str(&format!(
            "    {:#x}-{:#x}  {}  {}  {}\n",
            region.start,
            region.end,
            region.permissions,
            size_text(region.end.saturating_sub(region.start)),
            shown(&region.backing)
        ));
    }
}

fn snapshot_text(report: &ProcessReport) -> String {
    let mut out = format!("process {} {}\n", report.pid, shown(&report.name));
    if let Some(executable) = &report.executable {
        out.push_str(&format!("  executable: {}\n", shown(executable)));
    }

    out.push_str(&format!("threads: {}\n", report.threads.len()));
    for thread in &report.threads {
        let mut line = format!(
            "  {}  {}  {}  cpu ticks {} user {} system",
            thread.tid,
            shown(&thread.name),
            state_text(thread.state),
            thread.user_ticks,
            thread.system_ticks
        );
        if let Some(number) = thread.syscall {
            line.push_str(&format!("  syscall {number}"));
        }
        out.push_str(&line);
        out.push('\n');
        if let Some(place) = place_text(thread) {
            out.push_str(&format!("      {place}\n"));
        }
    }

    out.push_str(&format!("modules: {}\n", report.modules.len()));
    for module in &report.modules {
        out.push_str(&format!("  {}\n", shown(&module.path)));
        let mut line = format!(
            "      {:#x}-{:#x}  {} in {} mappings",
            module.start,
            module.end,
            size_text(module.mapped_bytes),
            module.mappings
        );
        match module.load_biases.as_slice() {
            [] => {}
            [bias] => line.push_str(&format!("  bias {bias:#x}")),
            several => line.push_str(&format!(
                "  loaded {} times, biases {}",
                several.len(),
                several
                    .iter()
                    .map(|bias| format!("{bias:#x}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            )),
        }
        line.push_str(match module.file {
            damsel_observe::FileState::Same => "  file same",
            damsel_observe::FileState::Replaced => "  file replaced",
            damsel_observe::FileState::Deleted => "  file deleted",
            damsel_observe::FileState::Unreadable => "  file unreadable",
            damsel_observe::FileState::OverLimit => "  file over limit",
        });
        if module.image {
            line.push_str(&format!("  {} symbols", module.symbols));
        }
        out.push_str(&line);
        out.push('\n');
        if let Some(detail) = &module.detail {
            out.push_str(&format!("      {}\n", shown(detail)));
        }
        if let Some(project) = &module.project {
            out.push_str(&format!(
                "      project {} ({}, identity {})\n",
                shown(&project.path),
                if project.used { "used" } else { "not used" },
                project.identity
            ));
            if let Some(detail) = project.detail.as_deref().filter(|_| !project.used) {
                out.push_str(&format!("      {}\n", shown(detail)));
            }
        }
    }

    let memory = &report.memory;
    out.push_str(&format!(
        "memory: {} mapped\n",
        size_text(memory.total_bytes)
    ));
    out.push_str(&format!(
        "  file {}  heap {}  stack {}  anonymous {}  kernel {}  other {}\n",
        size_text(memory.file_bytes),
        size_text(memory.heap_bytes),
        size_text(memory.stack_bytes),
        size_text(memory.anonymous_bytes),
        size_text(memory.kernel_bytes),
        size_text(memory.other_bytes)
    ));
    region_lines(
        &mut out,
        "writable and executable",
        &memory.writable_executable,
    );
    region_lines(
        &mut out,
        "executable with no file on disk",
        &memory.executable_without_file,
    );

    if !report.notes.is_empty() {
        out.push_str("notes:\n");
        for note in &report.notes {
            out.push_str(&format!("  {}\n", shown(note)));
        }
    }
    out
}

fn handle_check(output_settings: &output::OutputSettings) {
    let tools = damsel_observe::check_tools(std::env::var_os("PATH").as_deref());
    let settings = KernelSettings::read();
    let collector = cfg!(target_os = "linux");
    let access = collector.then(|| damsel_observe::access(&settings));

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "observe check",
            "platform": { "os": std::env::consts::OS, "collector": collector },
            "tools": tools,
            "kernel": settings,
            "access": access,
        });
        println!("{}", project_json(value));
    } else {
        print!("{}", check_text(&tools, &settings, access.as_ref()));
    }
}

fn check_text(tools: &[ToolReport], settings: &KernelSettings, access: Option<&Access>) -> String {
    let mut out = String::from("tools:\n");
    for tool in tools {
        let state = match tool.state {
            ToolState::Found => shown(tool.version.as_deref().unwrap_or_default()).into_owned(),
            ToolState::Missing => "missing".to_string(),
            ToolState::Unusable => "unusable".to_string(),
        };
        out.push_str(&format!("  {:<9} {:<9} ", tool.name, state));
        match tool.state {
            ToolState::Found => {
                out.push_str(&format!(
                    "{}\n                      for: {}\n",
                    shown(tool.path.as_deref().unwrap_or("?")),
                    tool.purpose
                ));
            }
            ToolState::Missing => {
                out.push_str(&format!(
                    "{}\n                      for: {}\n",
                    tool.install_hint, tool.purpose
                ));
            }
            ToolState::Unusable => {
                out.push_str(&format!(
                    "{}: {}\n                      {}\n                      for: {}\n",
                    shown(tool.path.as_deref().unwrap_or("?")),
                    shown(tool.detail.as_deref().unwrap_or("no version")),
                    tool.install_hint,
                    tool.purpose
                ));
            }
        }
    }

    let Some(access) = access else {
        out.push_str(&format!(
            "no collector for {} yet: `damsel observe` reads Linux processes only\n",
            std::env::consts::OS
        ));
        return out;
    };

    let setting = |value: Option<String>| value.unwrap_or_else(|| "not present".to_string());
    out.push_str("kernel:\n");
    out.push_str(&format!(
        "  kernel.perf_event_paranoid = {}\n",
        setting(settings.perf_event_paranoid.map(|value| value.to_string()))
    ));
    out.push_str(&format!(
        "  kernel.yama.ptrace_scope = {}\n",
        setting(settings.ptrace_scope.map(|value| value.to_string()))
    ));
    out.push_str(&format!(
        "  effective user id = {}  capabilities = {}\n",
        setting(settings.effective_uid.map(|value| value.to_string())),
        setting(settings.capabilities.map(|value| format!("{value:#x}")))
    ));
    out.push_str(&format!(
        "  user namespace = {}\n",
        match settings.initial_user_namespace {
            Some(true) => "the initial one",
            Some(false) => "not the initial one: capabilities hold inside it only",
            None => "not known",
        }
    ));

    out.push_str(&format!(
        "tier: {}\n",
        match access.tier {
            damsel_observe::Tier::Unprivileged => "unprivileged",
            damsel_observe::Tier::Privileged => "privileged",
        }
    ));
    for ability in &access.abilities {
        out.push_str(&format!(
            "  {}  {}\n       {}\n",
            if ability.allowed { "yes" } else { "no " },
            ability.what,
            ability.reason
        ));
        if let Some(unlock) = &ability.unlock {
            out.push_str(&format!("       to allow it: {unlock}\n"));
        }
    }
    if let Some(next) = &access.next_tier {
        out.push_str(&format!("next tier: {next}\n"));
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::{beside_project, owned_by, private_group, shown, trusted_dir};

    #[test]
    fn text_that_could_drive_a_terminal_is_escaped() {
        assert_eq!(shown("/usr/lib/libc.so.6"), "/usr/lib/libc.so.6");
        assert_eq!(shown("a\x1b[2Kb"), "a\\x1b[2Kb");
        assert_eq!(shown("a\nb\rc\x7f"), "a\\x0ab\\x0dc\\x7f");
        assert_eq!(shown("\u{9b}31m"), "\\u{9b}31m");
        assert_eq!(shown("abc\u{202e}fed"), "abc\\u{202e}fed");
        assert_eq!(shown("café"), "café");
        // An escape in the name itself does not pass for one of ours,
        // and the Arabic letter mark reorders text too.
        assert_eq!(shown("a\\x1b"), "a\\\\x1b");
        assert_eq!(shown("a\u{61c}b"), "a\\u{61c}b");
        assert_eq!(shown("a\u{2028}b"), "a\\u{2028}b");
    }

    #[test]
    fn a_directory_others_can_write_is_not_trusted_unless_sticky() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let base = std::env::temp_dir().join(format!(
            "damsel-observe-trust-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let open = base.join("open");
        let project = open.join("app.damsel");
        std::fs::create_dir_all(&project).expect("create");
        for dir in [&base, &open, &project] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let own = std::fs::metadata(&project).expect("metadata").uid();
        if !trusted_dir(&base, Some(own)) {
            // The temporary directory itself is not trusted here (for
            // example another user's); nothing below it can be.
            std::fs::remove_dir_all(&base).expect("remove");
            return;
        }
        assert!(trusted_dir(&project, Some(own)));
        assert!(!trusted_dir(&project, None));

        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).expect("chmod");
        assert!(!trusted_dir(&project, Some(own)));
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o1777)).expect("chmod");
        assert!(trusted_dir(&project, Some(own)));

        // The project directory itself is never open to others, sticky
        // or not: another user could add files beside the store.
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o1777))
            .expect("chmod");
        assert!(!trusted_dir(&project, Some(own)));
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        // A link is never trusted, even to a trusted directory, and
        // neither is a path that ends in one with `/` or `/.`.
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let link = base.join("link");
        std::os::unix::fs::symlink(&project, &link).expect("link");
        assert!(trusted_dir(&project, Some(own)));
        assert!(!trusted_dir(&link, Some(own)));
        let text = link.to_str().expect("utf-8");
        assert!(!trusted_dir(std::path::Path::new(&format!("{text}/")), Some(own)));
        assert!(!trusted_dir(std::path::Path::new(&format!("{text}/.")), Some(own)));
        std::fs::remove_dir_all(&base).expect("remove");
    }

    #[test]
    fn the_project_judged_is_the_project_opened() {
        // A link in a directory another user owns can point at a project
        // that passes the check, and point elsewhere when the project is
        // opened. The project is taken by its real path, the one judged.
        let base = std::env::temp_dir().join(format!(
            "damsel-observe-beside-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        use std::os::unix::fs::PermissionsExt;
        let kept = base.join("kept/lib.so.damsel");
        std::fs::create_dir_all(&kept).expect("create");
        std::fs::write(kept.join("project.db"), b"").expect("store");
        let other = base.join("other");
        std::fs::create_dir_all(&other).expect("create");
        // Whatever the umask: the checks below need a trusted project.
        for dir in [&base, &base.join("kept"), &kept, &other] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        std::fs::write(other.join("lib.so"), b"").expect("file");
        std::os::unix::fs::symlink(&kept, other.join("lib.so.damsel")).expect("link");

        let found = beside_project(&other.join("lib.so")).expect("a project");
        assert_eq!(found, kept.canonicalize().expect("real path"));
        assert!(beside_project(&base.join("kept/none")).is_none());

        // The check judges the path it is given, link by link, and does
        // not look it up again: a directory on the way that is a link
        // (here to a trusted directory, which another user could repoint
        // after the check) makes the path untrusted.
        let own = std::fs::metadata(&found).expect("metadata").uid();
        if trusted_dir(&found, Some(own)) {
            let swapped = base.join("swapped");
            std::os::unix::fs::symlink(base.join("kept"), &swapped).expect("link");
            assert!(!trusted_dir(&swapped.join("lib.so.damsel"), Some(own)));
            assert!(!trusted_dir(&other.join("lib.so.damsel"), Some(own)));
            assert!(!trusted_dir(std::path::Path::new("relative/dir"), Some(own)));
        }

        // A real path that is not UTF-8 would not survive the text the
        // project is carried in: no project is taken for it.
        use std::os::unix::ffi::OsStrExt;
        let odd = std::ffi::OsStr::from_bytes(b"\xff");
        let odd_dir = base.join("odd");
        // A file system that takes only UTF-8 names (APFS) refuses the
        // name, and then no such path can exist there.
        if let Err(error) =
            std::fs::create_dir_all(odd_dir.join(std::ffi::OsStr::from_bytes(b"\xff.damsel")))
        {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
            eprintln!("skipped the non-UTF-8 case: {error}");
            std::fs::remove_dir_all(&base).expect("remove");
            return;
        }
        std::fs::write(
            odd_dir
                .join(std::ffi::OsStr::from_bytes(b"\xff.damsel"))
                .join("project.db"),
            b"",
        )
        .expect("store");
        std::fs::write(odd_dir.join(odd), b"").expect("file");
        // Reached through a link from a file of an ordinary name.
        std::os::unix::fs::symlink(
            odd_dir.join(std::ffi::OsStr::from_bytes(b"\xff.damsel")),
            other.join("lib2.so.damsel"),
        )
        .expect("link");
        std::fs::write(other.join("lib2.so"), b"").expect("file");
        assert!(beside_project(&other.join("lib2.so")).is_none());
        std::fs::remove_dir_all(&base).expect("remove");
    }

    /// A project with one function, which starts at 0x1000 and holds
    /// every address; it counts what it is asked.
    struct OneFunction {
        name: Option<String>,
        starts_asked: std::cell::Cell<usize>,
        names_asked: std::cell::Cell<usize>,
        /// Bytes of name handed out by `name_of`.
        bytes_read: std::cell::Cell<u64>,
    }

    impl OneFunction {
        fn named(name: String) -> super::OpenedProject<Self> {
            Self::with(Some(name))
        }

        /// A project that knows the function and has no name for it.
        fn unnamed() -> super::OpenedProject<Self> {
            Self::with(None)
        }

        fn with(name: Option<String>) -> super::OpenedProject<Self> {
            super::OpenedProject::new(Self {
                name,
                starts_asked: std::cell::Cell::new(0),
                names_asked: std::cell::Cell::new(0),
                bytes_read: std::cell::Cell::new(0),
            })
        }
    }

    impl super::FunctionSource for OneFunction {
        fn start_of(&self, _address: u64) -> Result<Option<u64>, String> {
            self.starts_asked.set(self.starts_asked.get() + 1);
            Ok(Some(0x1000))
        }

        fn name_of(&self, start: u64) -> Result<Option<String>, String> {
            assert_eq!(start, 0x1000);
            self.names_asked.set(self.names_asked.get() + 1);
            self.bytes_read.set(
                self.bytes_read.get() + self.name.as_ref().map_or(0, |name| name.len() as u64),
            );
            Ok(self.name.clone())
        }

        fn name_len_of(&self, start: u64) -> Result<Option<u64>, String> {
            assert_eq!(start, 0x1000);
            Ok(self.name.as_ref().map(|name| name.len() as u64))
        }
    }

    const MIB: usize = 1 << 20;

    /// `count` threads of one module waiting at static addresses
    /// 0x1010, 0x1011 and so on, `distinct` different ones in all. The
    /// first `named` hold `symbol` as the name the symbol table gave
    /// the function; for the others the report left that name out.
    fn threads_at(
        count: u32,
        distinct: u32,
        named: u32,
        symbol: Option<&str>,
    ) -> Vec<damsel_observe::ThreadReport> {
        use damsel_observe::{FunctionName, NameSource, Place, ThreadReport, ThreadState};
        (0..count)
            .map(|tid| {
                let offset = 0x10 + u64::from(tid % distinct);
                ThreadReport {
                    tid,
                    name: "t".to_string(),
                    state: ThreadState::Sleeping,
                    user_ticks: 0,
                    system_ticks: 0,
                    activity: "in_syscall",
                    syscall: Some(230),
                    program_counter: Some(0x7000 + offset),
                    place: Some(Place {
                        module: Some("/opt/app".to_string()),
                        static_address: Some(0x1000 + offset),
                        function: symbol.map(|symbol| FunctionName {
                            name: (tid < named).then(|| symbol.to_string()),
                            address: 0x1000,
                            offset,
                            source: NameSource::ElfSymbols,
                            name_left_out: tid >= named,
                        }),
                        unresolved: None,
                    }),
                }
            })
            .collect()
    }

    fn function_of(thread: &damsel_observe::ThreadReport) -> &damsel_observe::FunctionName {
        thread
            .place
            .as_ref()
            .and_then(|place| place.function.as_ref())
            .expect("a function")
    }

    /// (threads with a name, threads whose name was left out, bytes of
    /// names held).
    fn names_held(threads: &[damsel_observe::ThreadReport]) -> (usize, usize, u64) {
        let functions: Vec<_> = threads.iter().map(function_of).collect();
        (
            functions
                .iter()
                .filter(|function| function.name.is_some())
                .count(),
            functions
                .iter()
                .filter(|function| function.name_left_out)
                .count(),
            functions
                .iter()
                .filter_map(|function| function.name.as_ref())
                .map(|name| name.len() as u64)
                .sum(),
        )
    }

    #[test]
    fn a_project_is_asked_once_for_each_address_and_once_for_each_function() {
        use super::NameBudget;
        // The observed process chooses where its threads wait: 100
        // threads at 10 addresses of one function.
        let mut threads = threads_at(100, 10, 0, None);
        let placed: Vec<usize> = (0..100).collect();
        let mut names = NameBudget::after(&threads);
        let mut project = OneFunction::named("n".repeat(MIB));
        project
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        assert_eq!(project.source.starts_asked.get(), 10);
        assert_eq!(project.source.names_asked.get(), 1);
        for (index, thread) in threads.iter().enumerate() {
            let function = function_of(thread);
            assert_eq!(function.source, damsel_observe::NameSource::Project);
            assert_eq!(function.address, 0x1000);
            assert_eq!(function.offset, 0x10 + (index as u64 % 10));
        }
        // 64 names of 1 MiB fill the budget; the other 36 are left out,
        // and say so.
        assert_eq!(names_held(&threads), (64, 36, 64 * MIB as u64));
        assert_eq!(project.kept_bytes(), MIB as u64);
    }

    #[test]
    fn one_project_is_asked_for_a_name_once_for_all_the_modules_it_names() {
        use super::NameBudget;
        // The observed process also chooses how many files it maps, and
        // one project can be the project of many of them. Here two
        // modules, 50 threads each, every thread at another address.
        let mut threads = threads_at(100, 100, 0, None);
        let (first, second): (Vec<usize>, Vec<usize>) = ((0..50).collect(), (50..100).collect());
        let mut names = NameBudget::after(&threads);
        let mut project = OneFunction::named("n".repeat(MIB));
        project
            .name_threads(&first, &mut threads, &mut names)
            .expect("named");
        project
            .name_threads(&second, &mut threads, &mut names)
            .expect("named");
        assert_eq!(
            project.source.names_asked.get(),
            1,
            "times the name was read from the project"
        );
        assert_eq!(project.source.starts_asked.get(), 100);
        assert_eq!(names_held(&threads), (64, 36, 64 * MIB as u64));
    }

    #[test]
    fn a_thread_is_named_by_a_project_once() {
        use super::NameBudget;
        // Two modules with one path give the same threads twice.
        let mut threads = threads_at(10, 10, 0, None);
        let placed: Vec<usize> = (0..10).collect();
        let mut names = NameBudget::after(&threads);
        let mut project = OneFunction::named("parse".to_string());
        project
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        let left = names.left;
        let mut other = OneFunction::named("other".to_string());
        other
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        assert_eq!(other.source.starts_asked.get(), 0);
        assert_eq!(names.left, left);
        assert_eq!(function_of(&threads[0]).name.as_deref(), Some("parse"));
    }

    #[test]
    fn a_name_longer_than_the_budget_is_not_read_and_not_kept() {
        use super::NameBudget;
        let mut threads = threads_at(40, 40, 0, None);
        let placed: Vec<usize> = (0..40).collect();
        let mut names = NameBudget::after(&threads);
        let over = "n".repeat(damsel_observe::FUNCTION_NAME_BUDGET as usize + 1);
        let mut project = OneFunction::named(over);
        project
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        // Its length is asked first (once: the answer is kept), and the
        // name itself is never read.
        assert_eq!(
            project.source.names_asked.get(),
            0,
            "times the name was read from the project"
        );
        assert_eq!(project.kept_bytes(), 0);
        assert_eq!(names_held(&threads), (0, 40, 0));
        for thread in &threads {
            assert_eq!(function_of(thread).address, 0x1000);
        }
    }

    #[test]
    fn a_name_from_the_symbols_goes_back_to_the_budget_when_a_project_names_the_thread() {
        use super::NameBudget;
        // 64 threads hold 1 MiB each from the symbol table: the budget
        // is used up. The project's names are as long, and take the
        // place of those.
        let symbol = "s".repeat(MIB);
        let mut threads = threads_at(64, 1, 64, Some(&symbol));
        let placed: Vec<usize> = (0..64).collect();
        let mut names = NameBudget::after(&threads);
        assert_eq!(names.left, 0);
        let mut project = OneFunction::named("p".repeat(MIB));
        project
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        assert_eq!(names_held(&threads), (64, 0, 64 * MIB as u64));
        assert_eq!(names.left, 0);
        assert!(threads.iter().all(|thread| {
            function_of(thread)
                .name
                .as_ref()
                .is_some_and(|name| name.starts_with('p'))
        }));
    }

    #[test]
    fn names_held_by_threads_no_project_names_count_against_the_budget() {
        use super::NameBudget;
        // 64 threads of another module hold the whole budget; a project
        // names 10 more threads, and none of its names fit.
        let symbol = "s".repeat(MIB);
        let mut threads = threads_at(64, 1, 64, Some(&symbol));
        threads.extend(threads_at(10, 10, 0, None));
        let placed: Vec<usize> = (64..74).collect();
        let mut names = NameBudget::after(&threads);
        let mut project = OneFunction::named("p".repeat(MIB));
        project
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        assert_eq!(names_held(&threads), (64, 10, 64 * MIB as u64));
        assert_eq!(project.kept_bytes(), 0);
    }

    #[test]
    fn a_symbol_name_stays_when_the_name_of_the_project_does_not_fit() {
        use super::NameBudget;
        // The project's name is longer than the whole budget: the thread
        // keeps the name the symbol table gave, with that source, and
        // the budget still holds it.
        let mut threads = threads_at(1, 1, 1, Some("parse"));
        let mut names = NameBudget::after(&threads);
        let before = names.left;
        let mut project =
            OneFunction::named("n".repeat(damsel_observe::FUNCTION_NAME_BUDGET as usize + 1));
        project
            .name_threads(&[0], &mut threads, &mut names)
            .expect("named");
        let function = function_of(&threads[0]);
        assert_eq!(function.name.as_deref(), Some("parse"));
        assert_eq!(function.source, damsel_observe::NameSource::ElfSymbols);
        assert!(!function.name_left_out);
        assert_eq!(names.left, before);
    }

    #[test]
    fn a_name_that_will_be_left_out_is_not_copied_out_of_the_store() {
        use super::NameBudget;
        // The budget is used up by 64 threads that hold 1 MiB each, and
        // the thread with no name comes first: the project's name of
        // 1 MiB does not fit for it, so it is not read at all. (#350)
        let symbol = "s".repeat(MIB);
        let mut threads = threads_at(65, 65, 64, Some(&symbol));
        let mut names = NameBudget::after(&threads);
        assert_eq!(names.left, 0);
        let mut project = OneFunction::named("p".repeat(MIB));
        project
            .name_threads(&[64], &mut threads, &mut names)
            .expect("named");
        assert!(function_of(&threads[64]).name_left_out);
        assert_eq!(project.source.bytes_read.get(), 0);
        // Asked again while still no room: nothing is read either.
        project
            .name_threads(&[64], &mut threads, &mut names)
            .expect("named");
        assert_eq!(project.source.bytes_read.get(), 0);
    }

    #[test]
    fn a_project_that_knows_the_function_but_not_its_name_leaves_the_symbol_name() {
        use super::NameBudget;
        // The symbol table named the function; the project has it with
        // no name. Both the first thread and one that comes later (the
        // answer is kept) keep the name they hold, and its source.
        let mut threads = threads_at(2, 2, 2, Some("from_symbols"));
        let mut names = NameBudget::after(&threads);
        let mut project = OneFunction::unnamed();
        project
            .name_threads(&[0, 1], &mut threads, &mut names)
            .expect("named");
        for thread in &threads {
            let function = function_of(thread);
            assert_eq!(function.name.as_deref(), Some("from_symbols"));
            assert_eq!(function.source, damsel_observe::NameSource::ElfSymbols);
        }
        assert_eq!(names.left, damsel_observe::FUNCTION_NAME_BUDGET - 24);
        // With no name held, the function is still placed by the project.
        let mut threads = threads_at(1, 1, 0, None);
        let mut names = NameBudget::after(&threads);
        let mut project = OneFunction::unnamed();
        project
            .name_threads(&[0], &mut threads, &mut names)
            .expect("named");
        let function = function_of(&threads[0]);
        assert_eq!(function.name, None);
        assert_eq!(function.source, damsel_observe::NameSource::Project);
        assert!(!function.name_left_out);
    }

    #[test]
    fn a_name_that_did_not_fit_is_taken_once_room_is_freed() {
        use super::NameBudget;
        // 64 threads hold 1 MiB of symbol name each: the budget is used
        // up. The thread with no name comes first, and the project's
        // name does not fit for it. The next thread frees a MiB when the
        // project's name takes the place of its own: the name fits for it.
        let symbol = "s".repeat(MIB);
        let mut threads = threads_at(65, 65, 64, Some(&symbol));
        let mut placed: Vec<usize> = vec![64];
        placed.extend(0..64);
        let mut names = NameBudget::after(&threads);
        assert_eq!(names.left, 0);
        let mut project = OneFunction::named("p".repeat(MIB));
        project
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        assert_eq!(names_held(&threads), (64, 1, 64 * MIB as u64));
        assert!(
            function_of(&threads[0])
                .name
                .as_ref()
                .is_some_and(|name| name.starts_with('p'))
        );
        assert!(function_of(&threads[64]).name_left_out);
        assert_eq!(project.kept_bytes(), MIB as u64);
    }

    #[test]
    fn the_names_left_out_are_counted_once_after_projects_have_named_threads() {
        use super::NameBudget;
        use damsel_observe::names_left_out_note;
        // The report came with 64 names of 1 MiB kept and 36 left out,
        // and says so. The project has the same function under a name
        // as long: 64 fit again and the same 36 threads are left out.
        let symbol = "s".repeat(MIB);
        let mut threads = threads_at(100, 100, 64, Some(&symbol));
        let mut notes = vec!["another note".to_string(), names_left_out_note(36)];
        let placed: Vec<usize> = (0..100).collect();
        let mut names = NameBudget::after(&threads);
        let mut project = OneFunction::named("p".repeat(MIB));
        project
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        names.finish(&mut notes, &threads);
        assert_eq!(names_held(&threads), (64, 36, 64 * MIB as u64));
        assert_eq!(
            notes,
            vec!["another note".to_string(), names_left_out_note(36)]
        );
        assert!(names_left_out_note(36).starts_with("36 function names left out: "));
        assert!(names_left_out_note(1).starts_with("1 function name left out: "));
    }

    #[test]
    fn a_note_of_names_left_out_goes_when_a_project_names_those_threads() {
        use super::NameBudget;
        use damsel_observe::names_left_out_note;
        let symbol = "s".repeat(MIB);
        let mut threads = threads_at(100, 100, 64, Some(&symbol));
        let mut notes = vec![names_left_out_note(36), "another note".to_string()];
        let placed: Vec<usize> = (0..100).collect();
        let mut names = NameBudget::after(&threads);
        let mut project = OneFunction::named("parse".to_string());
        project
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        names.finish(&mut notes, &threads);
        assert_eq!(names_held(&threads), (100, 0, 500));
        assert_eq!(notes, vec!["another note".to_string()]);

        // And one that a project is the first to leave out is told.
        let mut threads = threads_at(65, 65, 0, None);
        let mut notes = Vec::new();
        let placed: Vec<usize> = (0..65).collect();
        let mut names = NameBudget::after(&threads);
        let mut project = OneFunction::named("p".repeat(MIB));
        project
            .name_threads(&placed, &mut threads, &mut names)
            .expect("named");
        names.finish(&mut notes, &threads);
        assert_eq!(notes, vec![names_left_out_note(1)]);
    }

    /// A project of functions 0x100 bytes long, one after the other from
    /// 0x1000, each with the name given (or none). `asked` counts the
    /// questions it was asked; `fail` makes every one an error.
    struct Table {
        names: Vec<Option<String>>,
        fail: bool,
        asked: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl super::FunctionSource for Table {
        fn start_of(&self, address: u64) -> Result<Option<u64>, String> {
            self.asked.set(self.asked.get() + 1);
            if self.fail {
                return Err("the store cannot be read".to_string());
            }
            let index = address.checked_sub(0x1000).map(|offset| offset / 0x100);
            Ok(index
                .filter(|index| (*index as usize) < self.names.len())
                .map(|index| 0x1000 + index * 0x100))
        }

        fn name_of(&self, start: u64) -> Result<Option<String>, String> {
            Ok(self.names[((start - 0x1000) / 0x100) as usize].clone())
        }

        fn name_len_of(&self, start: u64) -> Result<Option<u64>, String> {
            Ok(self.name_of(start)?.map(|name| name.len() as u64))
        }
    }

    fn module(path: &str) -> damsel_observe::ModuleReport {
        damsel_observe::ModuleReport {
            path: path.to_string(),
            start: 0x7000,
            end: 0x8000,
            mapped_bytes: 0x1000,
            mappings: 1,
            file: damsel_observe::FileState::Same,
            opened_at: Some(path.to_string()),
            image: true,
            load_biases: vec![0x7000],
            build_id: None,
            symbols: 0,
            detail: None,
            project: None,
        }
    }

    /// A thread waiting at static address `address` of `module`.
    fn thread_in(tid: u32, module: &str, address: u64) -> damsel_observe::ThreadReport {
        let mut thread = threads_at(1, 1, 0, None).remove(0);
        thread.tid = tid;
        let place = thread.place.as_mut().expect("a place");
        place.module = Some(module.to_string());
        place.static_address = Some(address);
        thread
    }

    fn uses_project(path: &str) -> damsel_observe::ProjectUse {
        damsel_observe::ProjectUse {
            path: path.to_string(),
            used: true,
            identity: super::IDENTITY_UNVERIFIED,
            detail: None,
        }
    }

    /// What `name_modules` makes of `modules` and `threads` when every
    /// module uses the one project `table` (opened `opened` times).
    fn name_with_one_project(
        modules: &mut [damsel_observe::ModuleReport],
        threads: &mut [damsel_observe::ThreadReport],
        table: Table,
    ) -> (Vec<String>, usize) {
        let mut notes = Vec::new();
        let mut table = Some(table);
        let mut opened = 0;
        super::name_modules(
            modules,
            threads,
            &mut notes,
            |_| Some(uses_project("/p/app.damsel")),
            |_| {
                opened += 1;
                Ok(super::OpenedProject::new(
                    table.take().expect("the project is opened once"),
                ))
            },
        );
        (notes, opened)
    }

    fn table(names: &[Option<usize>], fail: bool) -> (Table, std::rc::Rc<std::cell::Cell<usize>>) {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let table = Table {
            names: names
                .iter()
                .map(|bytes| bytes.map(|bytes| "n".repeat(bytes)))
                .collect(),
            fail,
            asked: asked.clone(),
        };
        (table, asked)
    }

    #[test]
    fn the_module_loop_opens_a_project_once_names_every_module_and_tells_what_was_left_out() {
        // 65 threads at 65 addresses of one function with a name of
        // 1 MiB, in two modules of one project: the project is opened
        // once, the budget of 64 MiB is shared by both modules and
        // starts with what the threads hold, and the one name left out
        // is told once.
        let mut modules = vec![module("/opt/a"), module("/opt/b")];
        let mut threads: Vec<_> = (0..65)
            .map(|tid| {
                thread_in(
                    tid,
                    if tid < 30 { "/opt/a" } else { "/opt/b" },
                    0x1000 + u64::from(tid),
                )
            })
            .collect();
        let (table, _) = table(&[Some(MIB)], false);
        let (notes, opened) = name_with_one_project(&mut modules, &mut threads, table);
        assert_eq!(opened, 1);
        assert_eq!(names_held(&threads), (64, 1, 64 * MIB as u64));
        assert_eq!(notes, vec![damsel_observe::names_left_out_note(1)]);
        assert!(
            modules
                .iter()
                .all(|module| module.project.as_ref().is_some_and(|project| project.used))
        );
    }

    #[test]
    fn an_address_two_modules_name_is_asked_of_the_project_once() {
        let mut modules = vec![module("/opt/a"), module("/opt/b")];
        let mut threads = vec![
            thread_in(1, "/opt/a", 0x1010),
            thread_in(2, "/opt/b", 0x1010),
        ];
        let (table, asked) = table(&[Some(5)], false);
        name_with_one_project(&mut modules, &mut threads, table);
        assert_eq!(asked.get(), 1);
        assert_eq!(names_held(&threads), (2, 0, 10));
    }

    #[test]
    fn two_threads_in_a_function_the_project_has_no_name_for_are_not_left_out() {
        let mut modules = vec![module("/opt/a")];
        let mut threads = vec![
            thread_in(1, "/opt/a", 0x1010),
            thread_in(2, "/opt/a", 0x1020),
        ];
        let (table, _) = table(&[None], false);
        let (notes, _) = name_with_one_project(&mut modules, &mut threads, table);
        assert_eq!(names_held(&threads), (0, 0, 0));
        assert!(notes.is_empty(), "{notes:?}");
        assert!(
            threads
                .iter()
                .all(|thread| function_of(thread).source == damsel_observe::NameSource::Project)
        );
    }

    #[test]
    fn a_failed_read_of_a_project_is_not_asked_again_for_the_next_module() {
        let mut modules = vec![module("/opt/a"), module("/opt/b"), module("/opt/c")];
        let mut threads = vec![
            thread_in(1, "/opt/a", 0x1010),
            thread_in(2, "/opt/b", 0x1020),
            thread_in(3, "/opt/c", 0x1030),
        ];
        let (table, asked) = table(&[Some(5)], true);
        let (_, opened) = name_with_one_project(&mut modules, &mut threads, table);
        assert_eq!(opened, 1);
        assert_eq!(asked.get(), 1, "times the failed project was asked");
        for module in &modules {
            let project = module.project.as_ref().expect("a project");
            assert!(!project.used);
            assert!(
                project
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("cannot be read")),
                "{:?}",
                project.detail
            );
        }
    }

    #[test]
    fn the_names_kept_at_the_limit_do_not_depend_on_the_order_of_the_modules() {
        // Two functions of 40 MiB: one of them fits in the budget.
        let run = |order: [&str; 2]| {
            let mut modules: Vec<_> = order.iter().map(|path| module(path)).collect();
            let mut threads = vec![
                thread_in(1, "/opt/a", 0x1010),
                thread_in(2, "/opt/b", 0x1110),
            ];
            let (table, _) = table(&[Some(40 * MIB), Some(40 * MIB)], false);
            name_with_one_project(&mut modules, &mut threads, table);
            let held: Vec<bool> = threads
                .iter()
                .map(|thread| function_of(thread).name.is_some())
                .collect();
            held
        };
        assert_eq!(run(["/opt/a", "/opt/b"]), run(["/opt/b", "/opt/a"]));
    }

    #[test]
    fn a_note_is_replaced_only_when_it_is_exactly_the_note_that_was_told() {
        use damsel_observe::names_left_out_note;
        let near = names_left_out_note(1).replace("1 function", "11 function");
        let mut notes = vec![near.clone(), names_left_out_note(1)];
        super::NameBudget::holding(damsel_observe::FUNCTION_NAME_BUDGET, 0, 1).finish_with(
            &mut notes,
            2,
            names_left_out_note,
        );
        assert_eq!(notes, vec![near, names_left_out_note(2)]);
        // The wording of the count of one.
        assert!(names_left_out_note(1).contains("that thread shows"));
        assert!(names_left_out_note(2).contains("those threads show"));
    }

    #[test]
    fn the_text_says_when_a_name_was_left_out() {
        let mut threads = threads_at(2, 2, 1, Some("parse"));
        assert_eq!(
            super::place_text(&threads[0]).as_deref(),
            Some("at parse+0x10 in /opt/app (0x1010)  [elf symbols]")
        );
        assert_eq!(
            super::place_text(&threads[1]).as_deref(),
            Some("at sub_1000+0x11 in /opt/app (0x1011)  [elf symbols, name left out]")
        );
        // A function the project has no name for is not a name left out.
        let mut names = super::NameBudget::after(&threads);
        let mut project = OneFunction::unnamed();
        project
            .name_threads(&[1], &mut threads, &mut names)
            .expect("named");
        assert_eq!(
            super::place_text(&threads[1]).as_deref(),
            Some("at sub_1000+0x11 in /opt/app (0x1011)  [project]")
        );
    }

    #[test]
    fn a_group_is_private_when_it_is_the_user_s_own_and_no_one_else_s() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\n\
                      rex:x:1000:1000:Rex:/home/rex:/bin/bash\n\
                      ann:x:1001:100:Ann:/home/ann:/bin/bash\n\
                      bob:x:1002:100:Bob:/home/bob:/bin/bash\n\
                      eve:x:1003:1004::/home/eve:/bin/sh\n\
                      mal:x:1005:1000::/home/mal:/bin/sh\n";
        let group = "root:x:0:\n\
                     users:x:100:\n\
                     rex:x:1000:\n\
                     ann:x:1001:\n\
                     eve:x:1003:\n\
                     shared:x:1004:\n\
                     dev:x:1006:rex,ann\n\
                     solo:x:1007:rex\n";
        // Rex's own group, but another user has it as primary group.
        assert!(!private_group(1000, 1000, passwd, group));
        let passwd_alone = passwd.replace("mal:x:1005:1000", "mal:x:1005:1005");
        assert!(private_group(1000, 1000, &passwd_alone, group));
        assert!(private_group(0, 0, passwd, group));
        // A shared primary group.
        assert!(!private_group(100, 1001, passwd, group));
        // A group with members, a group named for someone else.
        assert!(!private_group(1006, 1000, passwd, group));
        assert!(!private_group(1007, 1000, passwd, group));
        assert!(!private_group(1004, 1003, passwd, group));
        // Unknown user or group.
        assert!(!private_group(1000, 4242, passwd, group));
        assert!(!private_group(4242, 1000, passwd, group));
        // A second entry with the same number gives the group members.
        let doubled = format!("{group}other:x:1000:mal\n");
        assert!(!private_group(1000, 1000, &passwd_alone, &doubled));
    }

    #[test]
    fn a_private_group_helps_a_user_but_not_root() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!(
            "damsel-observe-group-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let project = base.join("app.damsel");
        std::fs::create_dir_all(&project).expect("create");
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o775))
            .expect("chmod");
        let metadata = std::fs::metadata(&project).expect("metadata");
        let (own, gid) = (metadata.uid(), metadata.gid());
        if !trusted_dir(&base, Some(own)) {
            std::fs::remove_dir_all(&base).expect("remove");
            return;
        }
        let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        let private = private_group(gid, own, &read("/etc/passwd"), &read("/etc/group"));
        // Root's group is not a private group of a login user: a
        // group-writable directory of root is one an ACL opened.
        assert_eq!(
            trusted_dir(&project, Some(own)),
            own != 0 && private && cfg!(target_os = "linux")
        );

        #[cfg(target_os = "linux")]
        assert!(!super::has_acl(&project));
        std::fs::remove_dir_all(&base).expect("remove");
    }

    /// An ACL shows in the group bits as its mask, and names other
    /// users: the private group says nothing about them. The files the
    /// group is read from are given, so that this tells the check for
    /// an ACL apart whoever runs it and whatever groups the machine has.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_acl_makes_the_directory_of_a_private_group_untrusted() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!(
            "damsel-observe-acl-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _removed = RemoveOnDrop(base.clone());
        let project = base.join("app.damsel");
        std::fs::create_dir_all(&project).expect("create");
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o775)).expect("chmod");
        // Root gives the directory to an ordinary user; any other user
        // already is that user.
        if std::fs::metadata(&project).expect("metadata").uid() == 0 {
            std::os::unix::fs::chown(&project, Some(65534), Some(65534)).expect("chown");
        }
        let metadata = std::fs::metadata(&project).expect("metadata");
        let (own, gid) = (metadata.uid(), metadata.gid());
        let passwd = format!("someone:x:{own}:{gid}::/nonexistent:/bin/sh\n");
        let group = format!("someone:x:{gid}:\n");
        let files = Some((passwd.as_str(), group.as_str()));
        assert!(!super::has_acl(&project));
        assert!(
            super::trusted_dir_in(&project, Some(own), files),
            "a group-writable directory of the user's private group is trusted"
        );

        // `system.posix_acl_access` of an ACL that gives another user
        // access: version 2, then (tag, permissions, id) entries.
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, permissions, id) in [
            (0x01u16, 7u16, u32::MAX),
            (0x02, 7, 12345),
            (0x04, 7, u32::MAX),
            (0x10, 7, u32::MAX),
            (0x20, 5, u32::MAX),
        ] {
            acl.extend_from_slice(&tag.to_le_bytes());
            acl.extend_from_slice(&permissions.to_le_bytes());
            acl.extend_from_slice(&id.to_le_bytes());
        }
        let path = {
            use std::os::unix::ffi::OsStrExt;
            std::ffi::CString::new(project.as_os_str().as_bytes()).expect("no NUL")
        };
        // SAFETY: the strings are NUL-terminated and the value is a
        // buffer of the length given, all alive for the call.
        let set = unsafe {
            libc::lsetxattr(
                path.as_ptr(),
                c"system.posix_acl_access".as_ptr(),
                acl.as_ptr().cast(),
                acl.len(),
                0,
            )
        };
        if set != 0 {
            // A file system without ACLs: nothing to tell apart here,
            // except in CI, where the ACL is set or the test fails.
            let error = std::io::Error::last_os_error();
            assert!(
                !in_ci(std::env::var_os("CI").as_deref()),
                "the ACL could not be set in CI: {error}"
            );
            eprintln!("skipped the ACL case: {error}");
        } else {
            assert!(super::has_acl(&project));
            assert!(!super::trusted_dir_in(&project, Some(own), files));
        }
    }

    /// A directory removed with everything in it when this is dropped,
    /// also when the test fails.
    struct RemoveOnDrop(std::path::PathBuf);

    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Whether the value of the variable `CI` says this is a CI run:
    /// only a value that is not empty and not `false` or `0` does.
    fn in_ci(value: Option<&std::ffi::OsStr>) -> bool {
        value.is_some_and(|value| !(value.is_empty() || value == "false" || value == "0"))
    }

    #[test]
    fn only_a_value_other_than_empty_false_or_zero_says_this_is_ci() {
        use std::ffi::OsStr;
        assert!(!in_ci(None));
        for value in ["", "false", "0"] {
            assert!(!in_ci(Some(OsStr::new(value))), "{value:?}");
        }
        for value in ["true", "1", "yes", "False"] {
            assert!(in_ci(Some(OsStr::new(value))), "{value:?}");
        }
    }

    use std::os::unix::fs::MetadataExt;

    /// `trusted_dir_on_the_way` judges the last component as a way
    /// through: a sticky directory is fine there, and still is not for
    /// `trusted_dir`; one open to others and not sticky never is.
    #[test]
    fn a_sticky_directory_is_fine_on_the_way_and_not_as_the_directory_itself() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!(
            "damsel-observe-way-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&base).expect("create");
        // The temporary directory can be reached through a link (`/var`
        // is one on macOS), which the rule does not take on the way.
        let base = base.canonicalize().expect("canonicalize");
        let sticky = base.join("sticky");
        let open = base.join("open");
        let inside = sticky.join("mine");
        std::fs::create_dir_all(&inside).expect("create");
        std::fs::create_dir_all(&open).expect("create");
        let mode = |path: &std::path::Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
        };
        mode(&base, 0o755);
        mode(&inside, 0o755);
        mode(&sticky, 0o1777);
        mode(&open, 0o777);
        let uid = Some(std::fs::metadata(&base).expect("metadata").uid());
        assert!(super::trusted_dir_on_the_way(&sticky, uid));
        assert!(!super::trusted_dir(&sticky, uid));
        assert!(super::trusted_dir(&inside, uid));
        assert!(super::trusted_dir_on_the_way(&inside, uid));
        assert!(!super::trusted_dir_on_the_way(&open, uid));
        let parent_step = open.join("..").join("sticky");
        assert!(!super::trusted_dir_on_the_way(&parent_step, uid));
        let relative = std::path::Path::new("sticky");
        assert!(!super::trusted_dir_on_the_way(relative, uid));
        // No user: nothing is trusted.
        assert!(!super::trusted_dir_on_the_way(&sticky, None));
        std::fs::remove_dir_all(&base).expect("remove");
    }

    #[test]
    fn ownership_is_of_the_path_itself_and_unknown_users_own_nothing() {
        let dir = std::env::temp_dir().join(format!(
            "damsel-observe-owner-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).expect("create");
        let own = std::fs::metadata(&dir).expect("metadata").uid();
        assert!(owned_by(&dir, Some(own)));
        assert!(!owned_by(&dir, Some(own.wrapping_add(1))));
        assert!(!owned_by(&dir, None));
        assert!(!owned_by(&dir.join("missing"), Some(own)));

        // A link to a directory of another user is this user's link:
        // the link is what is looked at, and what it points to is not
        // taken for this user's.
        let other = std::fs::metadata("/").expect("metadata").uid();
        let link = dir.join("link");
        std::os::unix::fs::symlink("/", &link).expect("link");
        assert!(owned_by(&link, Some(own)));
        if other != own {
            assert!(!owned_by(std::path::Path::new("/"), Some(own)));
        }
        std::fs::remove_dir_all(&dir).expect("remove");
    }
}
