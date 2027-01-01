mod account;
mod album_actions;
mod appearance;
mod art;
mod browse;
mod carry;
mod chrome;
mod controls;
mod desktop;
mod folders;
mod frosted;
#[cfg(all(test, feature = "probe", target_os = "linux"))]
mod glyph_fallback;
mod home;
mod i18n;
mod imports;
mod keep_awake;
#[cfg(not(feature = "probe"))]
mod launch;
#[cfg(all(target_os = "linux", not(feature = "probe")))]
mod linux_startup;
mod lyrics;
mod menus;
mod messages;
mod mini;
#[cfg(all(feature = "perf-harness", not(feature = "probe")))]
mod perf;
#[cfg(not(feature = "probe"))]
mod placement;
mod playing;
mod playlists;
mod preferences;
mod prepare;
#[cfg(feature = "probe")]
mod probe;
mod queue;
mod quick;
mod radio;
mod renderer;
mod rooms;
mod scene;
mod search;
mod shell;
mod song;
mod stage;
mod state;
mod stats;
mod transport;
mod ui;
mod undo;
#[cfg(not(feature = "probe"))]
mod unseen;
mod wheel;

#[cfg(not(feature = "probe"))]
use state::Post;
use state::{Page, State, Wake};

pub fn main_entry() -> std::process::ExitCode {
    // First of all: what loads a library later mustn't look beside the exe either.
    #[cfg(windows)]
    featherplay_platform::process::load_from_system_only();
    #[cfg(all(target_os = "linux", not(feature = "probe")))]
    linux_startup::name_authority_file();
    #[cfg(feature = "probe")]
    let result = probe::run();
    #[cfg(not(feature = "probe"))]
    let result = launch::run();
    if let Err(message) = result {
        failed(&message);
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

/// Entry point invoked by `rune::android_main!` on Android.
#[cfg(all(target_os = "android", not(feature = "probe")))]
pub fn android_entry() {
    if let Some(files_dir) = rune::android::files_dir() {
        // SAFETY: called once on the Android entry thread before spawning worker threads.
        unsafe {
            std::env::set_var("FEATHERSPOT_HOME", &files_dir);
        }
    }
    if let Err(message) = launch::run() {
        failed(&message);
    }
}

#[allow(
    clippy::print_stderr,
    reason = "Report startup failures to the invoking shell"
)]
fn failed(message: &str) {
    log::error!("{message}");
    featherplay_controller::diagnostics::flush();
    eprintln!("{message}");
}
