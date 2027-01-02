# Vendored `librespot-core` 0.8.0

Patched from crates.io `librespot-core = "0.8.0"` for experimental Android builds:

- `src/config.rs`: sets `pub const OS: &str = "linux"` on `target_os = "android"` so `client_token` and `login5` consistently use `KEYMASTER_CLIENT_ID` matching the loopback OAuth PKCE credentials instead of mixing `ANDROID_CLIENT_ID` in `client_token` with `KEYMASTER_CLIENT_ID` in `login5`.
- `Cargo.toml`, `src/http_client.rs`: replaces unmaintained `hyper-proxy2` 0.1 (which pulled in `rustls` 0.22 / `rustls-webpki` 0.102 / `rustls-pemfile`) with `hyper-http-proxy` 1.2 (`rustls` 0.23).
- `Cargo.toml`, `src/session.rs`: bumps `quick-xml` from 0.38 to 0.41 (`RUSTSEC-2026-0194`, `RUSTSEC-2026-0195`).
- `Cargo.toml`, `src/connection/handshake.rs`: bumps `rsa` from 0.9 to 0.10 (`RUSTSEC-2023-0071`).
- No behavior change on Windows, Linux, or macOS.
