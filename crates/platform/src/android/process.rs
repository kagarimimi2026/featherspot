//! Child process helpers on Android.

use std::io;
use std::process::Command;

pub fn no_console_window(_cmd: &mut Command) {}

pub fn end_with_app(_cmd: &mut Command) {}

pub fn runs(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    // SAFETY: signal 0 only checks whether the process exists.
    let there = unsafe { libc::kill(pid, 0) } == 0;
    there || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

pub fn spawn_tied<T: Send + 'static>(spawn: impl FnOnce() -> T + Send + 'static) -> T {
    spawn()
}

pub type ChildHandle = u32;

pub struct Job(());

pub fn kill_on_close(_process: ChildHandle) -> io::Result<Job> {
    Ok(Job(()))
}
