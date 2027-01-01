//! Window operation stubs on Android.

use raw_window_handle::RawWindowHandle;

pub use crate::common::window::*;

use crate::{Feature, Unsupported};

pub fn pointer() -> Option<(i32, i32)> {
    None
}

pub fn active_point() -> Option<(i32, i32)> {
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Handle(usize);

impl Handle {
    pub fn dummy() -> Handle {
        Handle(0)
    }

    pub fn from_raw(raw: RawWindowHandle) -> Option<Handle> {
        match raw {
            RawWindowHandle::AndroidNdk(h) => Some(Handle(h.a_native_window.as_ptr() as usize)),
            _ => None,
        }
    }
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ANativeWindow {:#x}", self.0)
    }
}

pub fn title_bar(_h: Handle, _dark: bool, _colours: Option<(Rgb, Rgb)>) -> Result<(), String> {
    Err(Unsupported(Feature::TitleBarColour).to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptionState {
    pub hover: Option<CaptionButton>,
    pub pressed: Option<CaptionButton>,
    pub active: bool,
    pub maximised: bool,
}

pub fn own_title_bar(
    _h: Handle,
    _on: bool,
    _bar_height: f32,
    _bar: impl Fn() -> TitleBar + 'static,
    _changed: impl Fn(CaptionState) + 'static,
) -> Result<(), String> {
    Err(Unsupported(Feature::OwnTitleBar).to_string())
}

pub fn set_own_title_bar(_h: Handle, _on: bool) -> Result<(), String> {
    Err(Unsupported(Feature::OwnTitleBar).to_string())
}

pub fn contrast() -> Option<Contrast> {
    None
}

pub fn caption_button(_h: Handle, _button: CaptionButton) {}

pub fn backdrop(_h: Handle, _backdrop: Option<Backdrop>) -> Result<(), String> {
    Err(Unsupported(Feature::Backdrop).to_string())
}

pub fn set_icon(_h: Handle, _scale: f32, _ico: &[u8]) -> Result<(), String> {
    Ok(())
}

pub fn when_colours_change(
    _h: Handle,
    _changed: impl Fn() + 'static,
    _handled: impl Fn() + 'static,
) -> Result<(), String> {
    Ok(())
}

pub fn when_displays_change(_h: Handle, _changed: impl Fn() + 'static) -> Result<(), String> {
    Ok(())
}

pub fn bring_forward(_h: Handle) {}

pub fn minimise(_h: Handle) {}

pub fn when_pressed(_h: Handle, _pressed: impl Fn(bool) + 'static) -> Result<(), String> {
    Ok(())
}

pub fn foreground() -> Option<Foreground> {
    None
}

pub struct PressWatch {
    _none: (),
}

pub fn watch_presses(_on_press: fn(&str)) -> Result<PressWatch, String> {
    Ok(PressWatch { _none: () })
}

pub fn is_minimised(_h: Handle) -> bool {
    false
}

pub fn frame_insets(_scale: f32) -> ScreenRect {
    (0, 0, 0, 0)
}

pub fn taskbar() -> Option<Taskbar> {
    None
}

pub fn work_area_at(_x: i32, _y: i32) -> Option<(ScreenRect, f32)> {
    None
}

pub fn monitors() -> Vec<Monitor> {
    Vec::new()
}

pub fn cloak(_h: Handle, _cloaked: bool) -> Result<(), String> {
    Ok(())
}

pub fn animations_enabled() -> bool {
    true
}
