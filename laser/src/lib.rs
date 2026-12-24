//! Driver for the ComMarker Omni X controller (SEA-LASER USB board).
//!
//! Every list sent to the board is complete in itself: it starts dark, ends dark and
//! holds under a quarter second of work, so a lost link cannot leave a long queue.
//! Lists are never sent twice.

pub mod link;
pub mod profile;
pub mod records;
pub mod run;
pub mod sim;
pub mod store;
pub mod usb;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Fault {
    #[error("USB: {0}")]
    Usb(String),
    #[error("USB reply timed out")]
    Timeout,
    #[error("{0}")]
    Check(String),
    #[error("stopped by {0}")]
    Stopped(String),
    #[error("record keeping: {0}")]
    Store(String),
}

pub(crate) fn require(ok: bool, reason: impl Into<String>) -> Result<(), Fault> {
    if ok {
        Ok(())
    } else {
        Err(Fault::Check(reason.into()))
    }
}
