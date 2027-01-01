//! Experimental Android platform backend.
//!
//! Desktop-only features (tray, global hotkeys, taskbar buttons, desktop browsers,
//! single-instance sockets, in-place updates) return [`crate::Unsupported`] or safe no-ops.

pub mod autostart;
pub mod browsers;
pub mod clipboard;
pub mod credentials;
pub mod fonts;
pub mod identity;
pub mod installer;
pub mod instance;
pub mod media_controls;
pub mod memory;
pub mod network;
pub mod notify;
pub mod open;
pub mod process;
pub mod session_end;
pub mod system;
pub mod thread;
pub mod tray;
pub mod window;
