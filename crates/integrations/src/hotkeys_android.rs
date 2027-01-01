//! Global hotkey stubs on Android.

use crate::{Sender, UiCommand};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HotkeyModifiers(u8);

impl HotkeyModifiers {
    pub const CONTROL: Self = Self(1);
    pub const ALT: Self = Self(2);
    pub const SHIFT: Self = Self(4);
    pub const META: Self = Self(8);

    pub fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotKey {
    pub mods: HotkeyModifiers,
    pub key: String,
}

pub fn parse_hotkey(s: &str) -> Result<HotKey, String> {
    Err(format!(
        "hotkey {s:?}: global hotkeys aren't supported on Android"
    ))
}

pub fn same_hotkey(_a: &str, _b: &str) -> bool {
    false
}

pub struct Hotkeys;

impl Hotkeys {
    pub fn new(_tx: Sender<UiCommand>) -> Result<Self, String> {
        Err("global hotkeys aren't supported on Android".into())
    }

    pub fn hear(&mut self, _cfg: &featherplay_store::Hotkeys) -> Result<(), String> {
        Err("global hotkeys aren't supported on Android".into())
    }

    pub fn change(
        &mut self,
        _old: Option<&featherplay_store::Hotkeys>,
        _new: &featherplay_store::Hotkeys,
    ) -> Result<(), KeyError> {
        Err(KeyError::Failed(
            "global hotkeys aren't supported on Android".into(),
        ))
    }

    pub fn heard(&self) -> [bool; 3] {
        [false; 3]
    }

    pub fn taken(&self) -> [bool; 3] {
        [false; 3]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    Invalid(String),
    Taken(String),
    Failed(String),
}

impl KeyError {
    pub fn taken(&self) -> bool {
        matches!(self, Self::Taken(_))
    }
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Invalid(why) | Self::Taken(why) | Self::Failed(why)) = self;
        f.write_str(why)
    }
}

pub struct QuickKey;

impl QuickKey {
    pub fn register(
        _text: &str,
        _on_press: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, KeyError> {
        Err(KeyError::Failed(
            "global hotkeys aren't supported on Android".into(),
        ))
    }
}
