//! Child processes, ended with the app. Linux has the kernel signal a helper (yt-dlp, deno,
//! featherplay's own preprocessing child) when the app goes; macOS has no such call. Here the
//! helpers are ended when their command is dropped (tokio's `kill_on_drop`, which every
//! sidecar command sets), and the long-running preprocessor ([`kill_on_close`]) is also
//! remembered and sent `SIGTERM` when the app exits normally (`atexit`). A crash or `SIGKILL`
//! leaves a helper to end when its pipes close.
//!
//! [`spawn_tied`] runs the spawn on one long-lived thread, as on Linux, so the callers are the
//! same on both.

use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::process::Command;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, Once, OnceLock};

/// Starts `cmd`'s process without a console window. macOS opens none, so nothing to do.
pub fn no_console_window(_cmd: &mut Command) {}

/// Nothing to set on the command: macOS can't tie a child to its parent. See the module's
/// doc for what ends it.
pub fn end_with_app(_cmd: &mut Command) {}

/// The processes whose jobs are still held by the app.
static TIED: Mutex<Vec<libc::pid_t>> = Mutex::new(Vec::new());

extern "C" fn end_tied() {
    let tied = TIED.lock().unwrap_or_else(|e| e.into_inner());
    for &pid in tied.iter() {
        // The waiter can reap the child before its job drops. Signal only a
        // still-running child, even if another process already has that pid.
        // SAFETY: a positive child pid and no status output. WNOHANG never blocks.
        unsafe {
            if libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) == 0 {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
}

/// Whether the process `pid` runs. One that can't be asked about does.
pub fn runs(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    // SAFETY: signal 0 only asks whether the process exists.
    let there = unsafe { libc::kill(pid, 0) } == 0;
    there || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

type Work = Box<dyn FnOnce() + Send>;

/// The thread tied children start on, started on first use; None if it couldn't be.
fn spawner() -> Option<&'static Sender<Work>> {
    static SPAWNER: OnceLock<Option<Sender<Work>>> = OnceLock::new();
    SPAWNER
        .get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Work>();
            std::thread::Builder::new()
                .name("featherplay-spawner".into())
                .spawn(move || {
                    // Never returns while the app runs: the sender lives in the static.
                    for job in rx {
                        job();
                    }
                })
                .inspect_err(|e| log::warn!("the spawner thread: {e}"))
                .ok()
                .map(|_| tx)
        })
        .as_ref()
}

/// Runs `spawn`, which starts a child made with [`end_with_app`], on a thread that lives as
/// long as the app, and returns what it returned. Blocks until it has run. A panic in `spawn`
/// comes back to the caller.
pub fn spawn_tied<T: Send + 'static>(spawn: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::sync_channel(1);
    let job: Work = Box::new(move || {
        let _ = tx.send(panic::catch_unwind(AssertUnwindSafe(spawn)));
    });
    match spawner() {
        Some(spawner) => {
            if let Err(mpsc::SendError(job)) = spawner.send(job) {
                job();
            }
        }
        // No thread for it: here, which is right as long as this thread outlives the child.
        None => job(),
    }
    match rx.recv() {
        Ok(Ok(value)) => value,
        Ok(Err(panicked)) => panic::resume_unwind(panicked),
        Err(_) => unreachable!("the job always answers"),
    }
}

/// What names a started child to [`kill_on_close`]: its process id, as
/// `tokio::process::Child::id` gives it.
pub type ChildHandle = u32;

/// Keep the child's pid registered only for the lifetime of the job.
pub struct Job(libc::pid_t);

impl Job {
    fn remember(pid: libc::pid_t) -> Self {
        TIED.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
        Self(pid)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        let mut tied = TIED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = tied.iter().position(|&pid| pid == self.0) {
            tied.swap_remove(at);
        }
    }
}

/// Remembers the child, to end it when the app exits.
pub fn kill_on_close(process: ChildHandle) -> io::Result<Job> {
    let pid = libc::pid_t::try_from(process)
        .ok()
        .filter(|&pid| pid > 1)
        .ok_or(io::ErrorKind::InvalidInput)?;
    static AT_EXIT: Once = Once::new();
    // SAFETY: registers a plain extern "C" function.
    AT_EXIT.call_once(|| unsafe {
        libc::atexit(end_tied);
    });
    Ok(Job::remember(pid))
}

#[test]
fn a_finished_child_is_not_signalled_at_exit() {
    let pid = 12345;
    let job = Job::remember(pid);
    assert!(TIED.lock().unwrap().contains(&pid));
    drop(job);
    assert!(!TIED.lock().unwrap().contains(&pid));
}
