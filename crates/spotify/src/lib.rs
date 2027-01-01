//! Spotify backend for featherspot: OAuth PKCE authentication, reusable librespot sessions,
//! Spotify Web API catalog browsing & library management, and encrypted Ogg/Vorbis audio
//! streaming via `librespot`.

pub mod api;
pub mod auth;
pub mod connect;
pub mod convert;
pub mod spclient;
pub mod stream;

pub use api::SpotifyClient;
pub use auth::{OAuthResult, StoredCredentials, oauth_login, parse_stored_credentials};
pub use connect::{
    ConnectCommand, ConnectDevice, ConnectSnapshot, ConnectTransfer, RemoteConnectState,
    SpotifyConnect,
};
pub use stream::{SpotifyStream, resolve_audio};

/// Returns true if `id` is a 22-character Spotify base62 ID.
pub fn is_spotify_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}
