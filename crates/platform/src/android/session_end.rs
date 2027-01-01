//! Session-end stub on Android (Activity lifecycle drives shutdown).

pub use crate::common::session_end::*;

pub fn listen(_on_end: impl FnOnce() + Send + 'static, _show: Option<Show>) -> Result<(), String> {
    Ok(())
}

pub fn saved() {}
