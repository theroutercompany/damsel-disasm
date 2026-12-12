//! `run_capture` with `own_children`, called from a host process that has
//! processes of its own: what was below the host before the run is not
//! touched, and what ended and was handed to the host during the run does
//! not stay behind as a zombie.
//!
//! The tests need `gdb` with Python support. Where it is missing they are
//! skipped with a message, except in CI, where the job installs it.

#![cfg(target_os = "linux")]

use damsel_observe::capture::{CaptureLimits, run_capture};
use std::ffi::OsString;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The tests change what is process-wide (the subreaper setting, the
/// children) and end children of the host that they did not start: one at
/// a time.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn subreaper() -> libc::c_int {
    let mut value: libc::c_int = -1;
    // SAFETY: `PR_GET_CHILD_SUBREAPER` writes an int through the pointer.
    unsafe {
        libc::prctl(
            libc::PR_GET_CHILD_SUBREAPER,
            &mut value as *mut libc::c_int as libc::c_ulong,
        );
    }
    value
}

fn set_subreaper(on: bool) {
    // SAFETY: `PR_SET_CHILD_SUBREAPER` takes a number.
    unsafe {
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, libc::c_ulong::from(on));
    }
}

/// The state letter of process `pid`, `None` when it is gone.
fn state_of(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.get(stat.rfind(')')? + 2..)?.chars().next()
}

fn wait_until(seconds: u64, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// A child of this process (`parent`) that has a child of its own
/// (`grandchild`, its pid in the file) and ends when `trigger` exists.
/// The grandchild, too, waits for the trigger; then it sleeps `after`.
fn start_family(dir: &Path, trigger: &Path, after: &str) -> (Child, u32) {
    let pidfile = dir.join("grandchild.pid");
    let script = format!(
        "sh -c 'while [ ! -e \"$0\" ]; do sleep 0.05; done; exec sleep {after}' '{trigger}' & \
         echo $! > '{pidfile}'; \
         while [ ! -e '{trigger}' ]; do sleep 0.05; done; exit 0",
        trigger = trigger.display(),
        pidfile = pidfile.display(),
    );
    let parent = Command::new("sh")
        .arg("-c")
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the parent");
    assert!(wait_until(10, || pidfile.is_file()
        && std::fs::read_to_string(&pidfile)
            .is_ok_and(|text| text.trim().parse::<u32>().is_ok())));
    let grandchild = std::fs::read_to_string(&pidfile)
        .expect("pid")
        .trim()
        .parse()
        .expect("pid");
    (parent, grandchild)
}

/// Runs `sleep 4` under `run_capture`; `trigger` is made 1 s after the
/// start of the run (the program is run by gdb with its arguments split
/// by spaces, so it cannot be a script that makes the file).
/// `None` when gdb is not there and this is not CI.
fn run_with_own_children(trigger: &Path, out: &Path) -> Option<()> {
    let program: Vec<OsString> = vec!["/bin/sleep".into(), "4".into()];
    let limits = CaptureLimits {
        timeout_seconds: 60,
        ..CaptureLimits::default()
    };
    let file = trigger.to_path_buf();
    let maker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        let _ = std::fs::write(file, b"");
    });
    let result = run_capture(&program, out, &limits, true, true);
    let _ = maker.join();
    match result {
        Ok(_) => Some(()),
        Err(error) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "gdb is needed in CI: {error}"
            );
            eprintln!("skipped: {error}");
            None
        }
    }
}

/// One case: the host is a subreaper before the run or not, and the
/// grandchild (a descendant that existed before the run, whose parent
/// ends during it) sleeps for a long time or ends soon after its parent.
fn case(already_subreaper: bool, grandchild_sleeps: &str) -> Option<(char, bool)> {
    set_subreaper(already_subreaper);
    let dir = tempfile::tempdir().expect("dir");
    let trigger = dir.path().join("trigger");
    let (mut parent, grandchild) = start_family(dir.path(), &trigger, grandchild_sleeps);
    let ran = run_with_own_children(&trigger, &dir.path().join("out"));
    let setting_kept = subreaper() == libc::c_int::from(already_subreaper);
    let state = state_of(grandchild);
    // Whatever is left is ended here.
    // SAFETY: a signal to a process of this test.
    unsafe {
        libc::kill(grandchild as i32, libc::SIGKILL);
    }
    let status = parent.wait();
    let _ = wait_until(5, || state_of(grandchild).is_none());
    set_subreaper(false);
    ran?;
    // The host can still wait for its own child, which exits with 0.
    assert!(
        status.as_ref().is_ok_and(|status| status.code() == Some(0)),
        "the host could not wait for its own child: {status:?}"
    );
    Some((state.unwrap_or('-'), setting_kept))
}

#[test]
fn a_descendant_of_the_host_from_before_the_run_is_left_alone_and_nothing_is_left_a_zombie() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // Not a subreaper before; already a subreaper; and each with a
    // grandchild that sleeps on.
    for already in [false, true] {
        let Some((state, kept)) = case(already, "60") else {
            return;
        };
        assert!(kept, "the subreaper setting came back (was {already})");
        assert!(
            matches!(state, 'S' | 'R'),
            "the grandchild from before the run was ended (already a subreaper: {already}): state {state}"
        );
    }
    // A grandchild that ends by itself after its parent ended, during the
    // run, before any look at it: it must be waited for, and not left a
    // zombie of the host.
    for already in [false, true] {
        let Some((state, _)) = case(already, "0.3") else {
            return;
        };
        assert_eq!(
            state, '-',
            "an adopted process that ended during the run is a zombie (already a subreaper: {already})"
        );
    }
}

/// A child of the host that ended before the run and was not waited for yet
/// (a zombie when the run starts): the host waits for it itself, and the
/// run leaves it, with its exit status.
#[test]
fn a_child_of_the_host_that_ended_before_the_run_can_still_be_waited_for() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for already in [false, true] {
        set_subreaper(already);
        let dir = tempfile::tempdir().expect("dir");
        let mut ended = Command::new("sh")
            .arg("-c")
            .arg("exit 7")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn");
        assert!(
            wait_until(10, || state_of(ended.id()) == Some('Z')),
            "the child did not end"
        );
        let ran = run_with_own_children(&dir.path().join("trigger"), &dir.path().join("out"));
        let status = ended.wait();
        set_subreaper(false);
        if ran.is_none() {
            return;
        }
        assert!(
            status.as_ref().is_ok_and(|status| status.code() == Some(7)),
            "the run took a child of the host that had ended before it (already a subreaper: {already}): {status:?}"
        );
    }
}
