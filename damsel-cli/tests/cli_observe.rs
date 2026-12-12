//! `damsel observe` through the built binary.
//!
//! The snapshot tests run a real program: a static, position-independent
//! ELF file of a few instructions that the test writes itself, so that
//! no compiler is needed. Its entry point `_start` allows any process
//! of the same user to inspect it (`prctl(PR_SET_PTRACER,
//! PR_SET_PTRACER_ANY)`, for systems where Yama restricts that to
//! parents), then calls `park_here`, which waits in a system call for
//! ever. The static addresses below are the ones of that file.

#![cfg(unix)]

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "support/store_gone.rs"]
mod store_gone;

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One test at a time. Each test writes a program or a script and runs
/// it at once. A process started by another thread in between inherits
/// the descriptor the file is written through, and the kernel refuses
/// to run a file that is open for writing ("text file busy").
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A new directory, by its real path: the kernel reports mapped files by
/// real path.
fn work_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damsel-observe-cli-{name}-{}-{nanos}-{}",
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create work dir");
    // Whatever the umask: a project is taken only from a directory no
    // one else can write.
    set_mode(&dir, 0o755);
    dir.canonicalize().expect("real path of the work dir")
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

fn damsel() -> Command {
    Command::cargo_bin("damsel-cli").expect("damsel-cli binary")
}

fn json_of(command: &mut Command) -> Value {
    let output = command.output().expect("run damsel-cli");
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON on stdout")
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod snapshot {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};

    /// Static address of `park_here` in the test program.
    const PARK_HERE: u64 = 0x1020;

    #[cfg(target_arch = "x86_64")]
    mod machine {
        /// `EM_X86_64`.
        pub const ELF_MACHINE: u16 = 62;
        /// `pause`.
        pub const SYSCALL: u64 = 34;
        /// The instruction after `syscall`, from the start of `park_here`.
        pub const RETURN_OFFSET: u64 = 7;

        pub fn start() -> Vec<u8> {
            let mut code = vec![
                0xbf, 0x61, 0x6d, 0x61, 0x59, // mov edi, 0x59616d61 (PR_SET_PTRACER)
                0x48, 0xc7, 0xc6, 0xff, 0xff, 0xff, 0xff, // mov rsi, -1 (any process)
                0xb8, 0x9d, 0x00, 0x00, 0x00, // mov eax, 157 (prctl)
                0x0f, 0x05, // syscall
                0xe8, 0x08, 0x00, 0x00, 0x00, // call park_here
                0x0f, 0x0b, // ud2
            ];
            code.resize(0x20, 0xcc);
            code
        }

        pub fn park_here() -> Vec<u8> {
            vec![
                0xb8, 0x22, 0x00, 0x00, 0x00, // mov eax, 34 (pause)
                0x0f, 0x05, // syscall
                0xeb, 0xf7, // jmp park_here
            ]
        }
    }

    #[cfg(target_arch = "aarch64")]
    mod machine {
        /// `EM_AARCH64`.
        pub const ELF_MACHINE: u16 = 183;
        /// `ppoll`.
        pub const SYSCALL: u64 = 73;
        /// The instruction after `svc`, from the start of `park_here`.
        pub const RETURN_OFFSET: u64 = 0x18;

        fn words(words: &[u32]) -> Vec<u8> {
            words.iter().flat_map(|word| word.to_le_bytes()).collect()
        }

        pub fn start() -> Vec<u8> {
            words(&[
                0x528d_ac20, // mov w0, #0x6d61
                0x72ab_2c20, // movk w0, #0x5961, lsl #16 (PR_SET_PTRACER)
                0x9280_0001, // mov x1, #-1 (any process)
                0xd280_14e8, // mov x8, #167 (prctl)
                0xd400_0001, // svc #0
                0x9400_0003, // bl park_here
                0xd420_0000, // brk #0
                0xd420_0000, // brk #0
            ])
        }

        pub fn park_here() -> Vec<u8> {
            words(&[
                0xd280_0000, // mov x0, #0
                0xd280_0001, // mov x1, #0
                0xd280_0002, // mov x2, #0
                0xd280_0003, // mov x3, #0
                0xd280_0928, // mov x8, #73 (ppoll: no descriptors, no timeout)
                0xd400_0001, // svc #0
                0x17ff_fffa, // b park_here
            ])
        }
    }

    use machine::{ELF_MACHINE, RETURN_OFFSET, SYSCALL};

    fn u16le(out: &mut Vec<u8>, value: u16) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    fn u32le(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    fn u64le(out: &mut Vec<u8>, value: u64) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    /// The test program, with the parking function under `function_name`
    /// in its symbol table.
    ///
    /// Two `PT_LOAD` segments: the headers (read only, file offset 0) and
    /// the code (read and execute, file offset and address 0x1000).
    /// Sections: `.text`, `.symtab`, `.strtab`, `.shstrtab`.
    fn program(function_name: &str) -> Vec<u8> {
        const TEXT: u64 = 0x1000;
        let start = machine::start();
        let park = machine::park_here();
        assert_eq!(TEXT + start.len() as u64, PARK_HERE);
        let code_len = (start.len() + park.len()) as u64;

        let mut strtab = b"\0_start\0".to_vec();
        let function_name_at = strtab.len() as u32;
        strtab.extend_from_slice(function_name.as_bytes());
        strtab.push(0);

        // (name, info, section, value, size)
        let symbols: [(u32, u8, u16, u64, u64); 3] = [
            (0, 0, 0, 0, 0),
            (1, 0x12, 1, TEXT, start.len() as u64), // global function
            (function_name_at, 0x12, 1, PARK_HERE, park.len() as u64),
        ];
        let mut symtab = Vec::new();
        for (name, info, section, value, size) in symbols {
            u32le(&mut symtab, name);
            symtab.push(info);
            symtab.push(0);
            u16le(&mut symtab, section);
            u64le(&mut symtab, value);
            u64le(&mut symtab, size);
        }
        let shstrtab = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";

        let mut file = vec![0u8; TEXT as usize];
        file.extend_from_slice(&start);
        file.extend_from_slice(&park);
        while !file.len().is_multiple_of(8) {
            file.push(0);
        }
        let symtab_at = file.len() as u64;
        file.extend_from_slice(&symtab);
        let strtab_at = file.len() as u64;
        file.extend_from_slice(&strtab);
        let shstrtab_at = file.len() as u64;
        file.extend_from_slice(shstrtab);
        while !file.len().is_multiple_of(8) {
            file.push(0);
        }
        let sections_at = file.len() as u64;

        // (name, type, flags, address, offset, size, link, info, align, entry size)
        type Section = (u32, u32, u64, u64, u64, u64, u32, u32, u64, u64);
        let sections: [Section; 5] = [
            (0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
            (1, 1, 6, TEXT, TEXT, code_len, 0, 0, 16, 0), // PROGBITS, alloc + exec
            (7, 2, 0, 0, symtab_at, symtab.len() as u64, 3, 1, 8, 24), // SYMTAB
            (15, 3, 0, 0, strtab_at, strtab.len() as u64, 0, 0, 1, 0), // STRTAB
            (23, 3, 0, 0, shstrtab_at, shstrtab.len() as u64, 0, 0, 1, 0),
        ];
        for (name, kind, flags, address, offset, size, link, info, align, entry) in sections {
            u32le(&mut file, name);
            u32le(&mut file, kind);
            u64le(&mut file, flags);
            u64le(&mut file, address);
            u64le(&mut file, offset);
            u64le(&mut file, size);
            u32le(&mut file, link);
            u32le(&mut file, info);
            u64le(&mut file, align);
            u64le(&mut file, entry);
        }

        const HEADER: u64 = 64;
        const PROGRAM_HEADER: u64 = 56;
        let mut header = b"\x7fELF".to_vec();
        header.extend_from_slice(&[2, 1, 1, 0]); // 64-bit, little endian, version 1
        header.extend_from_slice(&[0; 8]);
        u16le(&mut header, 3); // ET_DYN
        u16le(&mut header, ELF_MACHINE);
        u32le(&mut header, 1);
        u64le(&mut header, TEXT); // entry
        u64le(&mut header, HEADER); // program headers
        u64le(&mut header, sections_at);
        u32le(&mut header, 0);
        u16le(&mut header, HEADER as u16);
        u16le(&mut header, PROGRAM_HEADER as u16);
        u16le(&mut header, 2);
        u16le(&mut header, 64);
        u16le(&mut header, sections.len() as u16);
        u16le(&mut header, sections.len() as u16 - 1);
        assert_eq!(header.len() as u64, HEADER);

        let headers_len = HEADER + 2 * PROGRAM_HEADER;
        // (flags, offset, address, size)
        for (flags, offset, address, size) in
            [(4u32, 0u64, 0u64, headers_len), (5, TEXT, TEXT, code_len)]
        {
            u32le(&mut header, 1); // PT_LOAD
            u32le(&mut header, flags);
            u64le(&mut header, offset);
            u64le(&mut header, address);
            u64le(&mut header, address);
            u64le(&mut header, size);
            u64le(&mut header, size);
            u64le(&mut header, 0x1000);
        }
        file[..header.len()].copy_from_slice(&header);
        file
    }

    fn write_program(path: &Path, function_name: &str) {
        std::fs::write(path, program(function_name)).expect("write the test program");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("make the test program executable");
    }

    /// A running test program, ended when the value is dropped.
    struct Parked(Child);

    impl Parked {
        fn start(path: &Path) -> Self {
            Self(
                std::process::Command::new(path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("start the test program"),
            )
        }

        fn pid(&self) -> u32 {
            self.0.id()
        }

        fn end(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Drop for Parked {
        fn drop(&mut self) {
            self.end();
        }
    }

    fn status_field(name: &str) -> Option<u64> {
        std::fs::read_to_string("/proc/self/status")
            .ok()?
            .lines()
            .find_map(|line| line.strip_prefix(name))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    }

    /// False where the kernel hides the position of a thread from every
    /// process without `CAP_SYS_PTRACE`: Yama at 2 or 3. The program's
    /// own `prctl` covers Yama at 1.
    fn positions_are_readable() -> bool {
        let scope = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope")
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let readable = scope <= 1 || (scope == 2 && status_field("Uid:") == Some(0));
        if !readable {
            eprintln!(
                "skipped: kernel.yama.ptrace_scope is {scope}, the kernel shows no thread position to this user"
            );
        }
        readable
    }

    fn snapshot(pid: u32, more: &[&std::ffi::OsStr]) -> Value {
        json_of(
            damsel()
                .args(["observe", "snapshot"])
                .arg(pid.to_string())
                .args(more)
                .args(["--format", "json"]),
        )
    }

    /// The snapshot once the program's only thread sleeps in its system
    /// call. The program needs a moment to get there after it starts,
    /// and the state and the system call of a thread are read one after
    /// the other: a thread that goes to sleep in between is seen
    /// running in one and waiting in the other.
    fn snapshot_when_parked(pid: u32, more: &[&std::ffi::OsStr]) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let taken = snapshot(pid, more);
            let thread = &taken["threads"][0];
            if thread["syscall"] == SYSCALL && thread["state"] == "sleeping" {
                return taken;
            }
            assert!(
                Instant::now() < deadline,
                "the test program did not go to sleep in its system call: {taken}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn hex(value: u64) -> String {
        format!("{value:#x}")
    }

    fn number(value: &Value) -> u64 {
        let text = value
            .as_str()
            .unwrap_or_else(|| panic!("not a hex string: {value}"));
        u64::from_str_radix(text.trim_start_matches("0x"), 16).expect("hex number")
    }

    fn analyze(target: &Path) {
        damsel().arg("analyze").arg(target).assert().success();
        let mut project = target.as_os_str().to_owned();
        project.push(".damsel");
        set_mode(Path::new(&project), 0o755);
    }

    fn rename(project: &Path, function: &str, to: &str) {
        damsel()
            .arg("annotate")
            .arg(project)
            .args(["--function", function, "--rename", to])
            .assert()
            .success();
    }

    #[test]
    fn a_waiting_thread_is_named_by_the_symbol_table_of_its_file() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        let dir = work_dir("symbols");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        let parked = Parked::start(&path);
        let taken = snapshot_when_parked(parked.pid(), &[]);
        let path_text = path.to_str().expect("utf-8 path");

        assert_eq!(taken["command"], "observe snapshot");
        assert_eq!(taken["pid"], parked.pid());
        assert_eq!(taken["name"], "parker");
        assert_eq!(taken["executable"], path_text);

        let threads = taken["threads"].as_array().expect("threads");
        assert_eq!(threads.len(), 1);
        let thread = &threads[0];
        assert_eq!(thread["tid"], parked.pid());
        assert_eq!(thread["name"], "parker");
        assert_eq!(thread["state"], "sleeping");
        assert_eq!(thread["activity"], "in_syscall");
        assert_eq!(thread["syscall"], SYSCALL);
        assert!(thread["user_ticks"].is_u64() && thread["system_ticks"].is_u64());
        let place = &thread["place"];
        assert_eq!(place["module"], path_text);
        assert_eq!(place["static_address"], hex(PARK_HERE + RETURN_OFFSET));
        assert_eq!(place["unresolved"], Value::Null);
        assert_eq!(place["function"]["name"], "park_here");
        assert_eq!(place["function"]["address"], hex(PARK_HERE));
        assert_eq!(place["function"]["offset"], RETURN_OFFSET);
        assert_eq!(place["function"]["source"], "elf_symbols");

        let modules = taken["modules"].as_array().expect("modules");
        assert_eq!(modules.len(), 1, "{modules:?}");
        let module = &modules[0];
        assert_eq!(module["path"], path_text);
        assert_eq!(module["file"], "same");
        assert_eq!(module["image"], true);
        assert_eq!(module["mappings"], 2);
        assert_eq!(module["symbols"], 2);
        assert_eq!(module["project"], Value::Null);
        let biases = module["load_biases"].as_array().expect("load biases");
        assert_eq!(biases.len(), 1);
        assert_eq!(
            number(&thread["program_counter"]) - number(&biases[0]),
            PARK_HERE + RETURN_OFFSET
        );
        assert_eq!(number(&biases[0]), number(&module["start"]));

        let memory = &taken["memory"];
        assert_eq!(memory["file_bytes"], module["mapped_bytes"]);
        assert!(memory["stack_bytes"].as_u64().expect("stack") > 0);
        assert!(memory["total_bytes"].as_u64() > memory["stack_bytes"].as_u64());
        assert_eq!(memory["writable_executable"], serde_json::json!([]));
        assert_eq!(memory["executable_without_file"], serde_json::json!([]));
    }

    #[test]
    fn the_text_output_says_where_each_thread_waits_and_whose_name_that_is() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        let dir = work_dir("text");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        let parked = Parked::start(&path);
        snapshot_when_parked(parked.pid(), &[]);

        let output = damsel()
            .args(["observe", "snapshot"])
            .arg(parked.pid().to_string())
            .output()
            .expect("run damsel-cli");
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).expect("utf-8");
        assert!(
            text.contains(&format!("process {} parker", parked.pid())),
            "{text}"
        );
        assert!(
            text.contains(&format!("park_here+{RETURN_OFFSET:#x}")),
            "{text}"
        );
        assert!(text.contains("elf symbols"), "{text}");
        assert!(text.contains(&format!("syscall {SYSCALL}")), "{text}");
        assert!(text.contains(path.to_str().unwrap()), "{text}");
        assert!(text.contains("writable and executable: none"), "{text}");
    }

    /// Edited: a process chooses the names of its file, its threads and
    /// its symbols. Printed as they are, escape sequences in them take
    /// over the terminal of whoever runs the snapshot (set its title,
    /// erase lines, hide the rest of the report).
    #[test]
    fn names_the_process_chose_cannot_drive_the_terminal() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        let dir = work_dir("escape");
        let path = dir.join("evil\x1b[2K\rname\u{202e}");
        write_program(&path, "park\x1b]0;title\x07here");
        let parked = Parked::start(&path);
        snapshot_when_parked(parked.pid(), &[]);

        let output = damsel()
            .args(["observe", "snapshot"])
            .arg(parked.pid().to_string())
            .output()
            .expect("run damsel-cli");
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).expect("utf-8");
        assert!(!text.contains('\x1b'), "{text:?}");
        assert!(!text.contains('\r'), "{text:?}");
        assert!(!text.contains('\x07'), "{text:?}");
        assert!(!text.contains('\u{202e}'), "{text:?}");
        assert!(text.contains("evil\\x1b[2K\\x0dname\\u{202e}"), "{text}");
        assert!(text.contains("park\\x1b]0;title\\x07here"), "{text}");
    }

    #[test]
    fn a_project_beside_the_module_gives_the_name_the_analyst_chose() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        let dir = work_dir("project");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        analyze(&path);
        rename(&path, "park_here", "wait_for_signal");
        let parked = Parked::start(&path);
        let taken = snapshot_when_parked(parked.pid(), &[]);

        let place = &taken["threads"][0]["place"];
        assert_eq!(place["static_address"], hex(PARK_HERE + RETURN_OFFSET));
        assert_eq!(place["function"]["name"], "wait_for_signal");
        assert_eq!(place["function"]["address"], hex(PARK_HERE));
        assert_eq!(place["function"]["offset"], RETURN_OFFSET);
        assert_eq!(place["function"]["source"], "project");
        let project = &taken["modules"][0]["project"];
        assert_eq!(
            project["path"],
            dir.join("parker.damsel").to_str().expect("utf-8 path")
        );
        assert_eq!(project["used"], true);
        // A project does not record which file it was made from yet.
        assert_eq!(project["identity"], "unverified");
    }

    #[test]
    fn a_project_given_on_the_command_line_names_the_module_with_its_file_name() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        // The analyst's copy and its project live elsewhere.
        let desk = work_dir("desk");
        let copy = desk.join("parker");
        write_program(&copy, "park_here");
        analyze(&copy);
        rename(&copy, "park_here", "idle_loop");
        let project = desk.join("parker.damsel");

        let dir = work_dir("target");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        let parked = Parked::start(&path);

        let without = snapshot_when_parked(parked.pid(), &[]);
        assert_eq!(
            without["threads"][0]["place"]["function"]["source"],
            "elf_symbols"
        );

        let with = snapshot_when_parked(parked.pid(), &["--project".as_ref(), project.as_os_str()]);
        let function = &with["threads"][0]["place"]["function"];
        assert_eq!(function["name"], "idle_loop");
        assert_eq!(function["source"], "project");
        assert_eq!(
            with["modules"][0]["project"]["path"],
            project.to_str().expect("utf-8 path")
        );

        // A project of another file name is for no module of this process.
        let other = work_dir("other");
        let unrelated = other.join("unrelated");
        write_program(&unrelated, "park_here");
        analyze(&unrelated);
        rename(&unrelated, "park_here", "wrong_name");
        let taken = snapshot_when_parked(
            parked.pid(),
            &[
                "--project".as_ref(),
                other.join("unrelated.damsel").as_os_str(),
            ],
        );
        assert_eq!(
            taken["threads"][0]["place"]["function"]["name"],
            "park_here"
        );
        assert_eq!(taken["modules"][0]["project"], Value::Null);
        assert!(
            taken["notes"]
                .as_array()
                .expect("notes")
                .iter()
                .any(|note| note.as_str().unwrap_or("").contains("unrelated.damsel")),
            "{taken}"
        );
    }

    #[test]
    fn a_project_of_another_user_is_not_taken_without_being_named() {
        let _alone = alone();
        if status_field("Uid:") != Some(0) {
            eprintln!("skipped: only root can give a project to another user");
            return;
        }
        if !positions_are_readable() {
            return;
        }
        let dir = work_dir("owner");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        analyze(&path);
        rename(&path, "park_here", "name_from_another_user");
        // Whoever runs a program can put a project beside it.
        let project = dir.join("parker.damsel");
        std::os::unix::fs::chown(&project, Some(65534), Some(65534)).expect("chown");
        for entry in std::fs::read_dir(&project).expect("list") {
            std::os::unix::fs::chown(entry.expect("entry").path(), Some(65534), Some(65534))
                .expect("chown");
        }

        let parked = Parked::start(&path);
        let taken = snapshot_when_parked(parked.pid(), &[]);
        let function = &taken["threads"][0]["place"]["function"];
        assert_eq!(function["name"], "park_here");
        assert_eq!(function["source"], "elf_symbols");
        let found = &taken["modules"][0]["project"];
        assert_eq!(found["used"], false);
        assert!(
            found["detail"]
                .as_str()
                .expect("detail")
                .contains("another user"),
            "{found}"
        );

        // Named on the command line it is the user's own choice.
        let taken =
            snapshot_when_parked(parked.pid(), &["--project".as_ref(), project.as_os_str()]);
        assert_eq!(
            taken["threads"][0]["place"]["function"]["name"],
            "name_from_another_user"
        );
    }

    #[test]
    fn a_project_older_than_the_file_is_not_used() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        let dir = work_dir("stale");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        analyze(&path);
        rename(&path, "park_here", "old_name");
        // The file changes after the project was last written.
        let later = SystemTime::now() + Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(later))
            .expect("set the modification time");

        let parked = Parked::start(&path);
        let taken = snapshot_when_parked(parked.pid(), &[]);
        let function = &taken["threads"][0]["place"]["function"];
        assert_eq!(function["name"], "park_here");
        assert_eq!(function["source"], "elf_symbols");
        let project = &taken["modules"][0]["project"];
        assert_eq!(project["used"], false);
        assert!(
            project["detail"]
                .as_str()
                .expect("detail")
                .contains("older"),
            "{project}"
        );
    }

    #[test]
    fn a_file_replaced_on_disk_while_the_program_runs_is_not_read() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        let dir = work_dir("replaced");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        let parked = Parked::start(&path);
        snapshot_when_parked(parked.pid(), &[]);

        // Another build takes the path, as an upgrade does: same code,
        // another name for the function. The running program keeps the
        // old file, which has no path any more, and the kernel prints
        // its mapping as deleted.
        let next = dir.join("parker.next");
        write_program(&next, "name_of_the_new_build");
        std::fs::rename(&next, &path).expect("replace the file");
        // A project of the new build must not be used either.
        analyze(&path);
        rename(&path, "name_of_the_new_build", "renamed_in_the_new_build");

        let taken = snapshot_when_parked(parked.pid(), &[]);
        let module = &taken["modules"][0];
        assert_eq!(module["path"], path.to_str().unwrap());
        assert_eq!(module["file"], "deleted");
        assert_eq!(module["image"], false);
        assert_eq!(module["load_biases"], serde_json::json!([]));
        assert_eq!(module["project"], Value::Null);
        let place = &taken["threads"][0]["place"];
        assert_eq!(place["module"], path.to_str().unwrap());
        assert_eq!(place["static_address"], Value::Null);
        assert_eq!(place["function"], Value::Null);
        assert_eq!(place["unresolved"]["reason"], "file_deleted");
        assert!(
            !taken.to_string().contains("the_new_build"),
            "a name of the file that is not mapped: {taken}"
        );
    }

    #[test]
    fn a_deleted_file_is_reported_as_deleted() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        let dir = work_dir("deleted");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        let parked = Parked::start(&path);
        snapshot_when_parked(parked.pid(), &[]);
        std::fs::remove_file(&path).expect("remove the file");

        let taken = snapshot_when_parked(parked.pid(), &[]);
        let module = &taken["modules"][0];
        assert_eq!(module["path"], path.to_str().unwrap());
        assert_eq!(module["file"], "deleted");
        assert_eq!(module["image"], false);
        let place = &taken["threads"][0]["place"];
        assert_eq!(place["function"], Value::Null);
        assert_eq!(place["unresolved"]["reason"], "file_deleted");
        // Code runs from a file that is gone.
        let listed = taken["memory"]["executable_without_file"]
            .as_array()
            .expect("list");
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0]["permissions"], "r-xp");
    }

    #[test]
    fn a_program_file_of_any_size_is_not_read_whole() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        // The program, with room after it that holds no data (a sparse
        // file): 1 GiB and a page, more than is read for one module.
        let dir = work_dir("large");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_len((1 << 30) + 4096))
            .expect("grow the test program");
        let parked = Parked::start(&path);

        let taken = snapshot_when_parked(parked.pid(), &[]);
        let module = &taken["modules"][0];
        assert_eq!(module["path"], path.to_str().unwrap());
        assert_eq!(module["file"], "over_limit");
        assert_eq!(module["image"], false);
        assert!(
            module["detail"].as_str().expect("detail").contains("MiB"),
            "{module}"
        );
        let place = &taken["threads"][0]["place"];
        assert_eq!(place["function"], Value::Null);
        assert_eq!(place["unresolved"]["reason"], "file_over_limit");

        let text = damsel()
            .args(["observe", "snapshot"])
            .arg(parked.pid().to_string())
            .output()
            .expect("run damsel-cli");
        let text = String::from_utf8(text.stdout).expect("utf-8");
        assert!(text.contains("file over limit"), "{text}");
    }

    #[test]
    fn a_process_of_another_user_is_a_typed_error() {
        let _alone = alone();
        use std::os::unix::fs::MetadataExt;
        // Process 1 belongs to root on an ordinary system.
        let own = status_field("Uid:");
        let owner = std::fs::metadata("/proc/1").map(|metadata| u64::from(metadata.uid()));
        if own == Some(0) || owner.as_ref().ok() == own.as_ref() || owner.is_err() {
            eprintln!("skipped: this user may read the memory map of process 1");
            return;
        }
        let output = damsel()
            .args(["observe", "snapshot", "1", "--format", "json"])
            .output()
            .expect("run damsel-cli");
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error: Value = serde_json::from_slice(&output.stderr).expect("JSON on stderr");
        assert_eq!(error["data"]["code"], "permission_denied");
        let message = error["data"]["message"].as_str().expect("message");
        assert!(message.contains("/proc/1/maps"), "{message}");
        assert!(message.contains("observe check"), "{message}");
    }

    #[test]
    fn a_process_that_does_not_exist_is_a_typed_error() {
        let _alone = alone();
        // The process id of a program that has ended and was waited for.
        let dir = work_dir("gone");
        let path = dir.join("parker");
        write_program(&path, "park_here");
        let mut parked = Parked::start(&path);
        let pid = parked.pid();
        parked.end();

        let output = damsel()
            .args(["observe", "snapshot"])
            .arg(pid.to_string())
            .args(["--format", "json"])
            .output()
            .expect("run damsel-cli");
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error: Value = serde_json::from_slice(&output.stderr).expect("JSON on stderr");
        assert_eq!(error["command"], "error");
        assert_eq!(error["data"]["code"], "process_not_found");
        assert!(
            error["data"]["message"]
                .as_str()
                .expect("message")
                .contains(&pid.to_string())
        );

        damsel()
            .args(["observe", "snapshot"])
            .arg(pid.to_string())
            .assert()
            .code(1)
            .stderr(predicates::str::contains("error [process_not_found]"));
    }

    /// The project beside a module is taken away while `observe` waits for
    /// its navigation index to be built: deleted, or deleted and left as an
    /// empty `project.db` by a failed analysis. The project is reported as
    /// one that could not be read, and no index is left in a directory
    /// that holds no project. The order is fixed by the index's write lock.
    #[test]
    fn a_project_that_goes_away_while_its_index_is_built_leaves_no_index() {
        let _alone = alone();
        if !positions_are_readable() {
            return;
        }
        for empty_store in [false, true] {
            let state = format!("store left empty: {empty_store}");
            let dir = work_dir("project-gone");
            let path = dir.join("parker");
            // A mangled name: the build asks the name display for it.
            write_program(&path, "_Z9park_herev");
            let parked = Parked::start(&path);
            snapshot_when_parked(parked.pid(), &[]);
            analyze(&path);
            let project = dir.join("parker.damsel");
            store_gone::make_index_stale(&project);

            let lock = store_gone::hold_index_lock(&project, &dir.join("holder.damsel"));
            let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("damsel-cli"))
                .args(["observe", "snapshot"])
                .arg(parked.pid().to_string())
                .args(["--format", "json"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("run damsel-cli");
            store_gone::wait_until_store_is_open(&project, &mut child, &state);
            // It has the store open and waits for the index.
            std::thread::sleep(Duration::from_millis(200));
            assert!(
                child.try_wait().unwrap().is_none(),
                "{state}: the command did not wait for the index"
            );
            store_gone::take_store_away(&project, empty_store);
            lock.release();

            let out = child.wait_with_output().expect("the snapshot");
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let mut left: Vec<String> = std::fs::read_dir(&project)
                .expect("project directory")
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            left.sort();
            assert!(out.status.success(), "{state}: {text}");
            assert!(
                text.contains("the project could not be read"),
                "{state}: {text}"
            );
            assert!(
                text.contains("no project database found"),
                "{state}: {text}"
            );
            let expected: &[&str] = if empty_store { &["project.db"] } else { &[] };
            assert_eq!(left, expected, "{state}");
        }
    }

    /// A path that is not UTF-8 is carried as text and opened from that
    /// text, so it would open another project than the one named: it is
    /// refused, as the project beside a module already is.
    #[test]
    fn a_project_path_that_is_not_utf8_is_a_typed_error() {
        use std::os::unix::ffi::OsStrExt;
        let _alone = alone();
        let dir = work_dir("odd-project");
        let project = dir.join(std::ffi::OsStr::from_bytes(b"app\xff.damsel"));
        std::fs::create_dir_all(&project).expect("project directory");
        std::fs::write(project.join("project.db"), b"").expect("store");

        let output = damsel()
            .args(["observe", "snapshot"])
            .arg(std::process::id().to_string())
            .args(["--format", "json", "--project"])
            .arg(&project)
            .output()
            .expect("run damsel-cli");
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
        let error: Value = serde_json::from_slice(&output.stderr).expect("JSON on stderr");
        assert_eq!(error["data"]["code"], "project_not_found");
        assert!(
            error["data"]["message"]
                .as_str()
                .expect("message")
                .contains("UTF-8"),
            "{error}"
        );
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn a_snapshot_outside_linux_is_a_typed_error() {
    let _alone = alone();
    damsel()
        .args(["observe", "snapshot"])
        .arg(std::process::id().to_string())
        .assert()
        .code(1)
        .stderr(predicates::str::contains("error [unsupported_platform]"));
}

/// A stand-in for a tool: a shell script that prints `lines`.
fn stand_in(dir: &Path, name: &str, lines: &[&str]) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let mut script = String::from("#!/bin/sh\n");
    for line in lines {
        assert!(!line.contains('\''));
        script.push_str(&format!("echo '{line}'\n"));
    }
    let path = dir.join(name);
    std::fs::write(&path, script).expect("write the stand-in");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
        .expect("make the stand-in executable");
    path
}

fn tool<'a>(check: &'a Value, name: &str) -> &'a Value {
    check["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == name)
        .unwrap_or_else(|| panic!("no tool {name}"))
}

const TOOLS: [&str; 9] = [
    "strace", "perf", "bpftrace", "gdb", "lldb", "frida", "valgrind", "rr", "uftrace",
];

#[test]
fn check_reads_the_version_each_tool_on_the_path_prints() {
    let _alone = alone();
    let dir = work_dir("tools");
    let strace = stand_in(
        &dir,
        "strace",
        &[
            "strace -- version 6.8",
            "Copyright (c) 1991-2024 The strace developers <https://strace.io>.",
        ],
    );
    stand_in(
        &dir,
        "gdb",
        &[
            "GNU gdb (Ubuntu 15.1-1ubuntu1~24.04.1) 15.1",
            "Copyright (C) 2024 Free Software Foundation, Inc.",
        ],
    );
    stand_in(&dir, "frida", &["17.30.0"]);
    stand_in(&dir, "valgrind", &["valgrind-3.22.0"]);
    // What Ubuntu's `perf` prints for a kernel with no tools package.
    let perf = stand_in(
        &dir,
        "perf",
        &[
            "WARNING: perf not found for kernel 6.8.0-99",
            "",
            "  You may need to install the following packages for this specific kernel:",
            "    linux-tools-6.8.0-99-generic",
        ],
    );
    // A file of the right name that cannot be run is not the tool.
    std::fs::write(dir.join("rr"), "rr version 5.7.0\n").expect("write a plain file");

    let check = json_of(
        damsel()
            .args(["observe", "check", "--format", "json"])
            .env("PATH", &dir),
    );
    assert_eq!(check["command"], "observe check");
    assert_eq!(
        check["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .map(|tool| tool["name"].as_str().expect("name"))
            .collect::<Vec<_>>(),
        TOOLS
    );

    let found = tool(&check, "strace");
    assert_eq!(found["state"], "found");
    assert_eq!(found["version"], "6.8");
    assert_eq!(found["path"], strace.to_str().expect("utf-8 path"));
    assert_eq!(tool(&check, "gdb")["version"], "15.1");
    assert_eq!(tool(&check, "frida")["version"], "17.30.0");
    assert_eq!(tool(&check, "valgrind")["version"], "3.22.0");

    let wrapper = tool(&check, "perf");
    assert_eq!(wrapper["state"], "unusable");
    assert_eq!(wrapper["version"], Value::Null);
    assert_eq!(wrapper["path"], perf.to_str().expect("utf-8 path"));
    assert_eq!(
        wrapper["detail"],
        "WARNING: perf not found for kernel 6.8.0-99"
    );
    assert!(!wrapper["install_hint"].as_str().expect("hint").is_empty());

    for name in ["bpftrace", "lldb", "rr", "uftrace"] {
        let missing = tool(&check, name);
        assert_eq!(missing["state"], "missing", "{name}");
        assert_eq!(missing["path"], Value::Null, "{name}");
        assert_eq!(missing["version"], Value::Null, "{name}");
    }
}

#[test]
fn check_with_no_tool_installed_gives_an_install_hint_for_each() {
    let _alone = alone();
    let dir = work_dir("no-tools");
    for path in [dir.as_os_str(), "".as_ref()] {
        let check = json_of(
            damsel()
                .args(["observe", "check", "--format", "json"])
                .env("PATH", path),
        );
        for name in TOOLS {
            let missing = tool(&check, name);
            assert_eq!(missing["state"], "missing", "{name}");
            assert!(
                missing["install_hint"].as_str().expect("hint").len() > 10,
                "{name}"
            );
            assert!(!missing["purpose"].as_str().expect("purpose").is_empty());
        }
    }
}

#[test]
fn check_reports_the_kernel_settings_and_what_they_allow() {
    let _alone = alone();
    let dir = work_dir("settings");
    let check = json_of(
        damsel()
            .args(["observe", "check", "--format", "json"])
            .env("PATH", &dir),
    );
    let linux = cfg!(target_os = "linux");
    assert_eq!(check["platform"]["os"], std::env::consts::OS);
    assert_eq!(check["platform"]["collector"], linux);

    let kernel = check["kernel"].as_object().expect("kernel");
    for key in [
        "perf_event_paranoid",
        "ptrace_scope",
        "effective_uid",
        "capabilities",
        "initial_user_namespace",
    ] {
        assert!(kernel.contains_key(key), "{key}");
    }
    if linux {
        let expected = std::fs::read_to_string("/proc/sys/kernel/perf_event_paranoid")
            .ok()
            .and_then(|text| text.trim().parse::<i64>().ok());
        assert_eq!(kernel["perf_event_paranoid"].as_i64(), expected);
        assert!(kernel["effective_uid"].is_u64());
    }

    if !linux {
        assert_eq!(check["access"], Value::Null);
        return;
    }
    let access = &check["access"];
    let tier = access["tier"].as_str().expect("tier");
    assert!(tier == "unprivileged" || tier == "privileged", "{tier}");
    assert_eq!(access["next_tier"].is_null(), tier == "privileged");
    let abilities = access["abilities"].as_array().expect("abilities");
    assert_eq!(
        abilities
            .iter()
            .map(|ability| ability["id"].as_str().expect("id"))
            .collect::<Vec<_>>(),
        [
            "process_state",
            "thread_positions",
            "trace_started_program",
            "attach_running",
            "cpu_samples",
            "kernel_events",
        ]
    );
    for ability in abilities {
        assert!(ability["allowed"].is_boolean());
        assert!(!ability["reason"].as_str().expect("reason").is_empty());
        if ability["allowed"] == true {
            assert!(ability["unlock"].is_null(), "{ability}");
        }
    }
    assert_eq!(abilities[0]["allowed"], true);
}

/// `unshare -r` runs a command as user id 0 with every capability in a
/// new user namespace, which any user may do on most systems. Those
/// capabilities hold inside the namespace only.
#[cfg(target_os = "linux")]
#[test]
fn check_inside_a_user_namespace_does_not_claim_the_rest_of_the_machine() {
    let _alone = alone();
    let unshare = Path::new("/usr/bin/unshare");
    let works = std::process::Command::new(unshare)
        .args(["-r", "true"])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !works {
        eprintln!("skipped: this system does not let this user make a user namespace");
        return;
    }
    let dir = work_dir("namespace");
    let check = json_of(
        Command::new(unshare)
            .arg("-r")
            .arg(damsel().get_program())
            .args(["observe", "check", "--format", "json"])
            .env("PATH", &dir),
    );
    assert_eq!(check["kernel"]["initial_user_namespace"], false);
    assert_eq!(check["kernel"]["effective_uid"], 0);
    let access = &check["access"];
    assert_eq!(access["tier"], "unprivileged", "{access}");
    assert!(access["next_tier"].is_string(), "{access}");
    let ability = |id: &str| {
        access["abilities"]
            .as_array()
            .expect("abilities")
            .iter()
            .find(|ability| ability["id"] == id)
            .unwrap_or_else(|| panic!("no ability `{id}`"))
    };
    assert_eq!(ability("kernel_events")["allowed"], false, "{access}");
    let state = ability("process_state")["reason"].as_str().expect("reason");
    assert!(!state.contains("any process"), "{state}");

    let output = Command::new(unshare)
        .arg("-r")
        .arg(damsel().get_program())
        .args(["observe", "check"])
        .env("PATH", &dir)
        .output()
        .expect("run damsel-cli");
    let text = String::from_utf8(output.stdout).expect("utf-8");
    assert!(text.contains("tier: unprivileged"), "{text}");
    assert!(
        text.contains("user namespace = not the initial one"),
        "{text}"
    );
}

#[test]
fn check_prints_a_line_for_each_tool_and_each_ability() {
    let _alone = alone();
    let dir = work_dir("check-text");
    stand_in(&dir, "strace", &["strace -- version 6.8"]);
    let output = damsel()
        .args(["observe", "check"])
        .env("PATH", &dir)
        .output()
        .expect("run damsel-cli");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("utf-8");
    let line = |start: &str| {
        text.lines()
            .find(|line| line.trim_start().starts_with(start))
            .unwrap_or_else(|| panic!("no line for `{start}` in:\n{text}"))
    };
    assert!(line("strace").contains("6.8"), "{text}");
    assert!(line("gdb").contains("missing"), "{text}");
    assert!(line("gdb").contains("install"), "{text}");
    if !cfg!(target_os = "linux") {
        assert!(text.contains("no collector"), "{text}");
        return;
    }
    assert!(text.contains("tier:"), "{text}");
    assert!(text.contains("kernel.perf_event_paranoid"), "{text}");
    assert!(text.contains("kernel.yama.ptrace_scope"), "{text}");
    for ability in ["memory map and thread list", "full system call stream"] {
        assert!(text.contains(ability), "{ability} in:\n{text}");
    }
}
