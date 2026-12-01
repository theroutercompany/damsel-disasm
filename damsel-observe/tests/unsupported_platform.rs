//! Outside Linux there is no collector yet: the answer is a typed error.
#![cfg(not(target_os = "linux"))]

use damsel_observe::{ObserveError, snapshot};

#[test]
fn snapshot_reports_an_unsupported_platform() {
    assert_eq!(
        snapshot(std::process::id()),
        Err(ObserveError::UnsupportedPlatform)
    );
}
