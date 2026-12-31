# Changelog

Notable changes to featherspot, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the version numbers follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased](https://github.com/kagarimimi2026/featherspot/compare/v0.1.0...HEAD)

## [0.1.0](https://github.com/kagarimimi2026/featherspot/compare/810bff4f270761915f36d4248f73785272524c0d...v0.1.0) - 2027-01-01

Initial release of featherspot based on `featherplay@810bff4f`.

### Added

- Native Spotify backend powered by `librespot` 0.8 (`featherspot-spotify` crate), using OAuth PKCE browser sign-in and encrypted Ogg/Vorbis audio streaming (320/160/96 kbps) through the full `featherplay-audio` DSP/EQ/crossfade/visualizer pipeline.
- Internal `spclient` + `librespot-metadata` catalog support for Home, Explore, Search, Library (Playlists, Liked songs, Saved albums, Saved podcasts, Artists), History, Radio, and Lyrics.
- Spotify Rich Presence links (`open.spotify.com`) and **"Play on Spotify"** Discord button, plus a 1024×1024 featherspot PNG app icon.
- Isolated `featherspot` binary, green Tri-vane branding, `FEATHERSPOT_HOME` data directories, keyring namespace, and single-instance lock/socket so `featherspot` and `featherplay` run side by side.
