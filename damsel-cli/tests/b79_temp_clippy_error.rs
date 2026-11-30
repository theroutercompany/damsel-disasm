// TEMPORARY (B79): deliberate deny-level clippy error. Reverted in the next commit.
#[test]
fn b79_temp_clippy_error() {
    loop {
        break;
    }
}
