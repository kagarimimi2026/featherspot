//! In-place update stub on Android.

use std::fs::File;
use std::io;
use std::path::Path;
use std::process::Command;

pub fn replace_file(
    _target: &Path,
    _write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "in-place updates aren't supported on Android",
    ))
}

pub fn start_setup(_command: impl Fn() -> Command) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "in-place updates aren't supported on Android",
    ))
}
