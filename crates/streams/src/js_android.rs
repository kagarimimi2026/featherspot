//! Stub JS challenge solver on Android (featherspot plays via Spotify/librespot, not YouTube JS).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::native::Answers;

pub(crate) const EJS_VERSION: &str = "0.9.0";
#[allow(dead_code)]
pub(crate) const TEST_N: &str = "featherplayTest0";
#[allow(dead_code)]
pub(crate) const OVER_LIMIT: &str = "the player's challenges timed out in the solver";
#[allow(dead_code)]
pub(crate) const TIMED_OUT: &str = "the solver didn't answer in time";
#[allow(dead_code)]
pub(crate) const STOPPED: &str = "the solver stopped";

pub(crate) fn engine() -> String {
    "disabled (android)".to_string()
}

pub(crate) fn bytecode_path(player: &Path) -> PathBuf {
    player.with_extension("bytecode")
}

#[allow(dead_code)]
pub(crate) fn has_bytecode(_player: &Path) -> bool {
    false
}

pub(crate) async fn for_player<F: std::future::Future>(_waits: bool, resolve: F) -> F::Output {
    resolve.await
}

pub(crate) fn player_waits_now() {}

pub(crate) fn wait_for_runners_under(_dir: &Path, _timeout: Duration) {}

pub(crate) struct Solver;

impl Solver {
    pub(crate) fn start(_player: &Path) -> std::io::Result<Self> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "YouTube JS solver is disabled on Android",
        ))
    }

    pub(crate) async fn solve(self, _n: &[String], _sig: &[String]) -> Result<Answers, String> {
        Err("YouTube JS solver is disabled on Android".into())
    }
}

pub(crate) fn warm(_player: &Path) -> Result<(), String> {
    Err("YouTube JS solver is disabled on Android".into())
}

pub(crate) fn preprocess(_js: &str) -> Result<String, String> {
    Err("YouTube JS solver is disabled on Android".into())
}
