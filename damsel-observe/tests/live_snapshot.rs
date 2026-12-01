//! The Linux collector on a real process: this test binary itself.
#![cfg(target_os = "linux")]

use damsel_observe::{
    ObserveError, SymbolIndex, ThreadActivity, ThreadState, module_layout, region_containing,
    resolve, snapshot,
};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A function with a known symbol name in this test binary.
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn damsel_observe_test_anchor(value: u32) -> u32 {
    std::hint::black_box(value).wrapping_mul(3)
}

fn own_executable() -> String {
    std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .expect("test binary path")
        .to_str()
        .expect("utf-8 path")
        .to_string()
}

#[test]
fn snapshot_of_this_process_lists_its_regions_and_a_parked_thread() {
    let (release, wait) = mpsc::channel::<()>();
    let parked = std::thread::Builder::new()
        .name("observe-parked".to_string())
        .spawn(move || {
            let _ = wait.recv();
        })
        .expect("thread starts");

    let pid = std::process::id();
    let deadline = Instant::now() + Duration::from_secs(20);
    let (snapshot_taken, thread) = loop {
        let taken = snapshot(pid).expect("own process is readable");
        let found = taken
            .threads
            .iter()
            .find(|thread| thread.name == "observe-parked")
            .filter(|thread| matches!(thread.activity, ThreadActivity::InSyscall(_)))
            .cloned();
        if let Some(thread) = found {
            break (taken, thread);
        }
        assert!(
            Instant::now() < deadline,
            "the parked thread never showed up blocked in a system call: {:?}",
            taken.threads
        );
        std::thread::sleep(Duration::from_millis(20));
    };

    assert_eq!(snapshot_taken.pid, pid);
    assert_eq!(thread.state, ThreadState::Sleeping);
    assert_ne!(thread.tid, pid, "the parked thread is not the main thread");
    assert!(thread.voluntary_switches.is_some());

    // The thread waits in a system call made from mapped, executable code.
    let pc = thread.activity.program_counter().expect("blocked thread has a pc");
    let region = region_containing(&snapshot_taken.regions, pc).expect("pc is mapped");
    assert!(region.permissions.execute, "pc region: {region:?}");

    // The map holds this test binary as executable code, and a stack.
    let exe = own_executable();
    assert!(
        snapshot_taken
            .regions
            .iter()
            .any(|region| region.permissions.execute && region.file_path() == Some(exe.as_str())),
        "no executable mapping of {exe}"
    );
    assert!(
        snapshot_taken
            .regions
            .windows(2)
            .all(|pair| pair[0].end <= pair[1].start)
    );
    assert!(
        snapshot_taken.threads.windows(2).all(|pair| pair[0].tid < pair[1].tid),
        "threads are sorted by id"
    );
    assert!(snapshot_taken.threads.iter().any(|thread| thread.tid == pid));

    release.send(()).expect("thread is still waiting");
    parked.join().expect("thread ends");
}

#[test]
fn runtime_address_of_a_function_resolves_to_its_symbol_in_the_file() {
    let runtime = damsel_observe_test_anchor as extern "C" fn(u32) -> u32 as usize as u64;
    assert_eq!(damsel_observe_test_anchor(2), 6);

    let taken = snapshot(std::process::id()).expect("own process is readable");
    let region = region_containing(&taken.regions, runtime).expect("code is mapped");
    let path = region.file_path().expect("code comes from a file");
    assert_eq!(path, own_executable());

    // The real loader on the real file.
    let image = damsel_elf::load(path).expect("test binary loads");
    let layout = module_layout(&image);
    assert!(!layout.segments.is_empty());

    let location = resolve(&taken.regions, runtime, &layout).expect("resolves");
    let symbol = image
        .symbols
        .iter()
        .find(|symbol| symbol.defined && symbol.name == "damsel_observe_test_anchor")
        .expect("the anchor is in the symbol table");
    assert_eq!(location.static_address, symbol.address);
    assert_eq!(location.path, path);
    assert_eq!(runtime.wrapping_sub(location.load_bias), symbol.address);
    assert_eq!(
        image.vaddr_to_offset(location.static_address),
        Some(location.file_offset),
        "the file offset agrees with the loader's own translation"
    );

    let index = SymbolIndex::from_elf(&image);
    assert!(!index.is_empty());
    let hit = index.lookup(location.static_address).expect("symbol found");
    assert_eq!(hit.address, symbol.address);
    assert_eq!(hit.offset, 0);
    // Several names can share one address; the anchor's is among them.
    assert!(
        image
            .symbols
            .iter()
            .any(|other| other.address == hit.address && other.name == hit.name)
    );
    let inside = index.lookup(location.static_address + 1).expect("inside the function");
    assert_eq!((inside.address, inside.offset), (symbol.address, 1));
    assert_eq!(index.lookup(0), None, "address 0 is the file header, not code");
}

#[test]
fn a_process_that_does_not_exist_is_a_typed_error() {
    // Above the largest process id Linux can assign (4194304).
    let pid = 4_194_305;
    assert_eq!(snapshot(pid), Err(ObserveError::ProcessNotFound { pid }));
}
