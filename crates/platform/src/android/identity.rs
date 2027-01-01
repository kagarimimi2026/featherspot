//! App identity stub on Android (handled by AndroidManifest.xml).

use std::path::{Path, PathBuf};

pub use crate::common::identity::*;

const NOT_YET: &str = "registering the app isn't supported on Android";

pub fn set_process_app_id() -> Result<(), String> {
    Ok(())
}

impl Registration {
    pub fn for_current_user(_exe: PathBuf, _data_dir: &Path) -> Result<Registration, String> {
        Err(NOT_YET.into())
    }
}

pub fn register(_reg: &Registration, _icon: &[u8]) -> Result<Changes, String> {
    Err(NOT_YET.into())
}

pub fn unregister(_reg: &Registration) -> Result<(), String> {
    Err(NOT_YET.into())
}
