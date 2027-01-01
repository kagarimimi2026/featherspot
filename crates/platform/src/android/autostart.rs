//! Autostart stub on Android.

use std::path::{Path, PathBuf};

pub use crate::common::autostart::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Autostart;

impl Autostart {
    pub fn for_user() -> Result<Autostart, String> {
        Err("autostart isn't supported on Android".into())
    }

    #[doc(hidden)]
    pub fn for_tests(_name: &str) -> Autostart {
        Autostart
    }

    #[doc(hidden)]
    pub fn turn_off_for_tests(&self) -> Result<(), String> {
        Err("autostart isn't supported on Android".into())
    }

    #[doc(hidden)]
    pub fn remove_for_tests(&self) {}

    pub fn state(&self) -> State {
        State::Off
    }

    pub fn command(&self) -> Option<String> {
        None
    }

    pub fn enable(&self, _exe: &Path) -> Result<(), String> {
        Err("autostart isn't supported on Android".into())
    }

    pub fn disable(&self) -> Result<(), String> {
        Ok(())
    }

    pub fn refresh(&self, _exe: &Path) -> Result<bool, String> {
        Ok(false)
    }
}

pub fn launch_path() -> Result<PathBuf, String> {
    Err("autostart isn't supported on Android".into())
}
