//! Notification stubs on Android.

pub fn available() -> bool {
    false
}

pub fn alert(title: &str, text: &str) {
    log::error!("{title}: {text}");
}

pub fn notify(_title: &str, _text: &str) {}
