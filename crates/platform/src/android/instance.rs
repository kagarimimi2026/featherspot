//! Single-instance stub on Android (Android's Activity lifecycle manages task instances).

use std::ffi::OsStr;
use std::time::Duration;

use crate::common::identity::AUMID;
use crate::session_end::{Ask, Show};

pub fn key(_home: Option<&OsStr>) -> String {
    AUMID.to_string()
}

pub fn mutex_name(key: &str) -> String {
    key.to_string()
}

pub fn show_message(_key: &str) -> Result<u32, String> {
    Ok(1)
}

pub struct Guard(());

pub struct Running(());

impl Running {
    pub fn wait(self, _limit: Duration) -> Result<Guard, Running> {
        Ok(Guard(()))
    }
}

pub enum Claim {
    First(Guard),
    Running(Running),
}

pub fn claim(_name: &str) -> Result<Claim, String> {
    Ok(Claim::First(Guard(())))
}

pub fn ask(_key: &str, _ask: Ask) -> Result<bool, String> {
    Ok(false)
}

pub(crate) fn serve(_show: Show) -> Result<(), String> {
    Ok(())
}
