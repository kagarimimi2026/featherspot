//! Desktop browser sign-in stubs on Android (Spotify OAuth uses system browser intents).

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use crate::common::browsers::*;

pub mod cookies {
    use std::path::Path;

    use featherplay_core::session::Cookie;

    use super::Kind;

    #[derive(Debug, PartialEq, Eq)]
    pub enum Unreadable {
        Keyring,
        Store(String),
    }

    pub fn read(_profile: &Path, _kind: Kind) -> Result<Vec<Cookie>, Unreadable> {
        Err(Unreadable::Store(
            "browser cookies aren't used on Android".into(),
        ))
    }

    pub fn has_youtube_session(_profile: &Path, _kind: Kind) -> bool {
        false
    }
}

pub trait Lookup {
    fn env(&self, var: &str) -> Option<OsString>;
    fn is_file(&self, path: &Path) -> bool;
    fn https_handler(&self) -> Option<PathBuf>
    where
        Self: Sized,
    {
        None
    }
}

pub struct ThisPc;

impl Lookup for ThisPc {
    fn env(&self, var: &str) -> Option<OsString> {
        std::env::var_os(var).filter(|v| !v.is_empty())
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sandbox {
    None,
}

impl Sandbox {
    pub fn profiles(&self, _pc: &impl Lookup) -> Option<PathBuf> {
        None
    }
}

pub fn sandbox_profile_folders() -> Vec<PathBuf> {
    Vec::new()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Located {
    pub exe: PathBuf,
    pub sandbox: Sandbox,
}

impl Browser {
    pub fn find(&self, _pc: &impl Lookup) -> Option<PathBuf> {
        None
    }

    pub fn locate(&self, _pc: &impl Lookup) -> Option<Located> {
        None
    }

    pub fn sandbox_of(&self, _exe: &Path, _pc: &impl Lookup) -> Sandbox {
        Sandbox::None
    }
}

pub fn found(_pc: &impl Lookup) -> Vec<Found> {
    Vec::new()
}

pub fn default_elsewhere(_pc: &impl Lookup, _found: &[Found]) -> bool {
    false
}

#[derive(Clone, Debug)]
pub struct ProfileLock;

impl ProfileLock {
    pub fn new(_profile: &Path, _kind: Kind) -> Self {
        Self
    }

    pub fn holder(&self) -> Option<u32> {
        None
    }
}

pub struct Running {
    pub pid: u32,
}

impl Running {
    pub fn exited(&self) -> bool {
        true
    }

    pub fn wait(&self, _limit: Duration) -> bool {
        true
    }

    pub fn quit(&self) {}

    pub fn kill(&self) {}
}

pub struct Pipes {
    pub to_browser: std::fs::File,
    pub from_browser: std::fs::File,
}

pub fn launch_plain(
    _exe: &Path,
    _args: &[OsString],
    _lock: Option<ProfileLock>,
) -> io::Result<Running> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "desktop browser launch isn't supported on Android",
    ))
}

pub fn launch(_exe: &Path, _args: &[OsString]) -> io::Result<(Running, Pipes)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "desktop browser launch isn't supported on Android",
    ))
}
