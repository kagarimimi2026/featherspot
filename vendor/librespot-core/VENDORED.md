# Vendored `librespot-core` 0.8.0

Patched from crates.io `librespot-core = "0.8.0"` for experimental Android builds:

- `src/config.rs`: sets `pub const OS: &str = "linux"` on `target_os = "android"` so `client_token` and `login5` consistently use `KEYMASTER_CLIENT_ID` matching the loopback OAuth PKCE credentials instead of mixing `ANDROID_CLIENT_ID` in `client_token` with `KEYMASTER_CLIENT_ID` in `login5`.
- No behavior change on Windows, Linux, or macOS.
