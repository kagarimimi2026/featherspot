//! Opening URLs on Android via a host-registered handler (wired to Rune's `open_url` bridge).

use std::path::Path;
use std::sync::OnceLock;

type UrlOpener = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

static URL_OPENER: OnceLock<UrlOpener> = OnceLock::new();

/// Registers the Android URL launcher (called once by the app entrypoint).
pub fn set_url_opener(opener: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static) {
    let _ = URL_OPENER.set(Box::new(opener));
}

pub fn url(url: &str) -> Result<(), String> {
    if let Some(opener) = URL_OPENER.get() {
        opener(url)
    } else {
        Err("no Android URL opener registered".into())
    }
}

pub fn path(_path: &Path) -> Result<(), String> {
    Err("opening local paths isn't supported on Android".into())
}
