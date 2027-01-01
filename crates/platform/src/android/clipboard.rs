//! Clipboard stubs on Android.

pub use crate::common::clipboard::*;

pub fn copy_secret(_text: &str) -> Result<(), String> {
    Err("clipboard isn't wired on Android yet".into())
}

pub fn copy_text(_text: &str) -> Result<(), String> {
    Err("clipboard isn't wired on Android yet".into())
}

pub fn state() -> ClipboardState {
    ClipboardState::Closed { error: 0 }
}
