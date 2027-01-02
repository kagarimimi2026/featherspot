//! Shared Linux and macOS implementations, including Windows-only feature stubs.

#[cfg(not(target_os = "android"))]
pub(crate) mod cookies;
pub mod display;
pub mod files;
pub mod heap;
pub mod peer;
#[cfg(feature = "perf")]
pub mod perf;
pub mod proxy;
pub mod taskbar;
