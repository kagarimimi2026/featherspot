//! Tray icon stub on Android.

pub use crate::common::tray::*;

pub const TIMED_TOOLTIP: bool = false;

pub struct Tray;

impl Tray {
    pub fn new(
        _tip: &str,
        _on_event: impl Fn(TrayEvent) + Send + Sync + 'static,
    ) -> Result<Tray, String> {
        Err(crate::Unsupported(crate::Feature::Tray).to_string())
    }

    pub fn refresh_icon(&self) {}

    pub fn set_tooltip(&self, _s: &str) {}

    pub fn set_menu(&self, _s: &MenuState) {}
}
