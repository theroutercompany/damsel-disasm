//! Pseudocode of an Objective-C binary shows message sends in bracket
//! form.

use assert_cmd::cargo_bin;
use std::path::Path;
use std::process::{Command, Stdio};

#[test]
fn objc_sample_message_sends_print_in_bracket_form() {
    let dir = std::env::temp_dir().join(format!("damsel-decompile-objc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let target = dir.join("objc-sample");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("fixtures/bin/objc-sample");
    std::fs::copy(fixture, &target).expect("copy fixture");
    let status = Command::new(cargo_bin!("damsel-cli"))
        .arg("analyze")
        .arg(&target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("analyze");
    assert!(status.success(), "analyze failed");
    let output = Command::new(cargo_bin!("damsel-cli"))
        .arg("decompile")
        .arg(&target)
        .arg("--all")
        .output()
        .expect("decompile");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = text.lines().map(str::trim).collect();

    assert!(
        !text.contains("objc:_objc_msgSend$"),
        "a selector stub still prints as a stub name"
    );
    // No argument, and one argument in x2.
    assert!(lines.contains(&"[x0 title];"), "{text}");
    assert!(
        lines.contains(&"[x0 stringWithFormat:x2]; /* arguments as integer registers */"),
        "{text}"
    );
    // The variant whose receiver is not x0 keeps its form.
    assert!(
        lines.contains(&"objc:_objc_msgSendSuper2(x0, x1);"),
        "{text}"
    );
}
