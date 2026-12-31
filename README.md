<p align="center">
  <img src="apps/featherplay/ui/logo/tri-vane.svg" width="88" height="88" alt="featherspot logo">
</p>

<h1 align="center">featherspot</h1>

<p align="center">
  <b>A lightweight, native Rust desktop player for Spotify on Windows and Linux.</b><br>
  Built with <a href="https://github.com/anomalyco/rune">Rune</a>, forked from <a href="https://github.com/candygoogy/featherplay">featherplay</a>.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/kagarimimi2026/featherspot?label=licence&amp;labelColor=2c3035&amp;color=149b45" alt="MIT licence"></a>
</p>

> **Spotify powered by librespot.** featherspot is a fork of [featherplay](https://github.com/candygoogy/featherplay)
> rewired for **Spotify** using [librespot](https://github.com/librespot-org/librespot) 0.8
> (OAuth PKCE sign-in, reusable keyring credentials, encrypted Ogg/Vorbis audio streaming)
> and the Spotify Web API. A **Spotify Premium** account is required for audio streaming.

> **Unofficial player.** Spotify does not make, endorse, or support featherspot.
> Spotify is a trademark of Spotify AB.

## Why featherspot?

Official desktop music clients ship a full Chromium/Electron stack that consumes hundreds of
megabytes of RAM even while paused. **featherspot** inherits featherplay's single-binary Rust
architecture and [Rune](https://github.com/anomalyco/rune) UI runtime to deliver a fast,
low-memory native Spotify desktop experience without Electron.

## Inherited & Planned Features

- **Native Rust + Rune UI** — GPU-accelerated rendering with CPU fallback, low memory footprint,
  responsive layouts, and a compact mini player.
- **Synced Lyrics** — Line-by-line and word-by-word lyrics (via LRCLIB / Unison), full-screen
  karaoke view, desktop lyrics overlay, timing sync by tapping, and optional translation/romanization.
- **Audio Engine** — Five-band equalizer, OPRA headphone correction profiles, crossfade, playback
  speed controls, skip silence, and DLNA **Play on** speaker casting.
- **Queue & Library** — Drag-and-drop queue management with undo, local playlist folders,
  playlist import, and local listening stats.
- **Desktop Integration** — System tray with mini player, global hotkeys, quick search (`Ctrl+K`),
  and native media keys (SMTC on Windows, MPRIS on Linux).
- **Scrobbling & Presence** — Discord Rich Presence, Last.fm, ListenBrainz, and an optional
  local HTTP/WebSocket API.
- **Spotify Integration** — One-click **Sign in with Spotify** (OAuth PKCE in your browser with
  reusable credentials saved in the OS keyring), Spotify Web API browsing/search/library/playlists,
  `open.spotify.com` & `spotify:` URI support, and native `librespot` Ogg/Vorbis decryption
  with ReplayGain loudness matching feeding the full EQ/crossfade/visualizer/DLNA audio chain.

## Architecture Overview

The workspace separates UI, controller logic, audio, storage, and service backends cleanly:

| Folder | Role |
|---|---|
| `apps/featherplay` (`featherspot` bin) | Native startup, Rune views, window state, desktop integrations, and offline probe |
| `crates/core` | Pure domain logic: track model, queue, player state machine, scrobble rules, i18n |
| `crates/controller` | Window-independent controller loop, catalog abstraction, stats, scrobbling, presence |
| `crates/audio` | Audio engine, decoding, EQ/crossfade/headphone DSP chain, and output |
| `crates/platform` | OS integrations for Windows, Linux, and macOS (tray, media controls, keyring, autostart) |
| `crates/store` | Config/cache/state paths (`featherspot`), settings, session persistence, OS credential store |
| `crates/lyrics` | LRC/TTML parsing, LRCLIB & Unison lookups, timing sync, translation |
| `crates/integrations` | Hotkeys, Discord Rich Presence, local API, Listen together |
| `crates/speakers` | DLNA speaker discovery and streaming |
| `crates/spotify` | Spotify OAuth PKCE sign-in, reusable `librespot` 0.8 sessions, Spotify Web API catalog, and Ogg/Vorbis audio decryption |
| `crates/ytm` & `crates/streams` | Legacy YouTube Music backend & stream resolver (retained for shared DTOs & offline test fixtures) |

See [ARCHITECTURE.md](ARCHITECTURE.md) for a deep dive into the original featherplay architecture.

## Build from source

Install Rust with [rustup](https://rustup.rs) (`rust-toolchain.toml` pins the version).
On Linux, install the [build dependencies](CONTRIBUTING.md#linux) first.

```sh
cargo build --release -p featherspot
```

The compiled binary is written to `target/release/featherspot` (or `featherspot.exe` on Windows).
For machines with limited RAM or disk space, use the light build alias:

```sh
cargo build-light
```

## Credits

featherspot is forked from **[featherplay](https://github.com/candygoogy/featherplay)** by
[candygoogy](https://github.com/candygoogy) and its contributors.

- [Rune](https://github.com/anomalyco/rune) for the native UI runtime.
- [librespot](https://github.com/librespot-org/librespot) for Spotify protocol, OAuth PKCE, and encrypted audio streaming.
- [Symphonia](https://github.com/pdeljanov/Symphonia), [rodio](https://github.com/RustAudio/rodio),
  and [cpal](https://github.com/RustAudio/cpal) for audio decoding and playback.
- [LRCLIB](https://lrclib.net), [Unison](https://unison.betterlyrics.org),
  [Last.fm](https://www.last.fm), and [ListenBrainz](https://listenbrainz.org) for lyrics and scrobbling.
- [Manrope](https://github.com/googlefonts/manrope) and [Inter](https://github.com/rsms/inter) for typography.

Every crate and its licence is listed in [THIRD_PARTY.md](THIRD_PARTY.md).

## Licence

featherspot is free software under the [MIT licence](LICENSE), preserving the upstream MIT licence
of featherplay.
