//! Linux collector: reads `/proc/<pid>`.

use crate::error::ObserveError;
use crate::model::ProcessSnapshot;

pub(crate) fn snapshot(pid: u32) -> Result<ProcessSnapshot, ObserveError> {
    let _ = pid;
    unimplemented!("linux::snapshot")
}
