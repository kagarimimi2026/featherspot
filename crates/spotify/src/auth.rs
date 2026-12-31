//! Spotify OAuth PKCE login and reusable `librespot` session credentials.

use std::fmt;

use librespot_core::Session;
use librespot_core::authentication::Credentials;
use librespot_core::config::SessionConfig;
use librespot_oauth::OAuthClientBuilder;
use librespot_protocol::authentication::AuthenticationType;
use serde::{Deserialize, Serialize};

/// Local loopback redirect URI registered for Spotify's desktop OAuth client.
pub const REDIRECT_URI: &str = "http://127.0.0.1:8898/login";

/// Scopes requested during Spotify OAuth PKCE sign-in.
pub const SCOPES: &[&str] = &[
    "streaming",
    "user-read-private",
    "user-read-email",
    "user-library-read",
    "user-library-modify",
    "user-read-recently-played",
    "user-top-read",
    "user-follow-read",
    "user-follow-modify",
    "playlist-read-private",
    "playlist-read-collaborative",
    "playlist-modify-public",
    "playlist-modify-private",
];

const CALLBACK_HTML: &str = "<!doctype html><html><head><meta charset=\"utf-8\">\
<title>featherspot</title><style>body{font-family:system-ui,sans-serif;background:#161617;\
color:#fff;display:flex;align-items:center;justify-content:center;height:100vh;margin:0;}\
.card{background:#222223;padding:32px 40px;border-radius:16px;text-align:center;}\
h1{color:#1ED760;margin:0 0 8px;font-size:22px;}p{color:#aaa;margin:0;}</style></head>\
<body><div class=\"card\"><h1>Signed in to Spotify</h1>\
<p>You can close this tab and return to featherspot.</p></div></body></html>";

/// Reusable Spotify credentials serialized into the OS credential store.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredCredentials {
    pub credentials: Credentials,
    /// Optional OAuth refresh token for refreshing Web API scopes if needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
}

impl fmt::Debug for StoredCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredentials")
            .field(
                "username",
                &self.credentials.username.as_deref().map(|_| ".."),
            )
            .field("has_refresh_token", &self.refresh_token.is_some())
            .finish()
    }
}

impl StoredCredentials {
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|e| format!("serializing spotify credentials: {e}"))
    }

    pub fn from_json(raw: &str) -> Result<Self, String> {
        serde_json::from_str(raw).map_err(|e| format!("parsing spotify credentials: {e}"))
    }
}

/// Parse stored credentials from the keyring JSON string.
pub fn parse_stored_credentials(raw: &str) -> Result<StoredCredentials, String> {
    StoredCredentials::from_json(raw)
}

/// Result of an interactive browser OAuth PKCE login.
pub struct OAuthResult {
    pub session: Session,
    pub stored: StoredCredentials,
    pub access_token: String,
}

/// Starts an interactive Spotify OAuth PKCE login in the user's default browser,
/// connects a `librespot` session, and extracts reusable credentials for future launches.
pub async fn oauth_login() -> Result<OAuthResult, String> {
    featherplay_proxy::ensure_crypto_provider();
    let config = SessionConfig::default();
    let client_id = config.client_id.clone();

    let token = tokio::task::spawn_blocking(move || {
        let client = OAuthClientBuilder::new(&client_id, REDIRECT_URI, SCOPES.to_vec())
            .open_in_browser()
            .with_custom_message(CALLBACK_HTML)
            .build()
            .map_err(|e| format!("building Spotify OAuth client: {e}"))?;
        client
            .get_access_token()
            .map_err(|e| format!("Spotify sign-in failed: {e}"))
    })
    .await
    .map_err(|e| format!("Spotify sign-in task failed: {e}"))??;

    let access_token = token.access_token.clone();
    let refresh_token = (!token.refresh_token.is_empty()).then(|| token.refresh_token.clone());

    let session = Session::new(config, None);
    session
        .connect(Credentials::with_access_token(&access_token), false)
        .await
        .map_err(|e| format!("connecting to Spotify: {e}"))?;

    let stored = StoredCredentials {
        credentials: reusable_credentials(&session),
        refresh_token,
    };

    Ok(OAuthResult {
        session,
        stored,
        access_token,
    })
}

/// Connects a `librespot` session using previously stored reusable credentials.
pub async fn connect_stored(stored: &StoredCredentials) -> Result<Session, String> {
    featherplay_proxy::ensure_crypto_provider();
    let config = SessionConfig::default();
    let session = Session::new(config, None);
    session
        .connect(stored.credentials.clone(), false)
        .await
        .map_err(|e| format!("reconnecting to Spotify: {e}"))?;
    Ok(session)
}

/// Extracts a reusable stored credential from an already-connected `librespot` session.
pub fn reusable_credentials(session: &Session) -> Credentials {
    let username = session.username();
    Credentials {
        username: (!username.is_empty()).then_some(username),
        auth_type: AuthenticationType::AUTHENTICATION_STORED_SPOTIFY_CREDENTIALS,
        auth_data: session.auth_data(),
    }
}

/// Fetches a fresh OAuth access token using a stored refresh token.
pub async fn refresh_oauth_token(
    refresh_token: &str,
) -> Result<(String, Option<String>, std::time::Duration), String> {
    featherplay_proxy::ensure_crypto_provider();
    let config = SessionConfig::default();
    let client = OAuthClientBuilder::new(&config.client_id, REDIRECT_URI, SCOPES.to_vec())
        .build()
        .map_err(|e| format!("building Spotify OAuth client: {e}"))?;
    let tok = client
        .refresh_token_async(refresh_token)
        .await
        .map_err(|e| format!("refreshing Spotify OAuth token: {e}"))?;
    let ttl = tok
        .expires_at
        .saturating_duration_since(std::time::Instant::now());
    let next_refresh = (!tok.refresh_token.is_empty()).then_some(tok.refresh_token);
    Ok((tok.access_token, next_refresh, ttl))
}

/// Fetches a valid Web API Bearer token from the session's `login5` manager.
pub async fn bearer_token(session: &Session) -> Result<String, String> {
    session
        .login5()
        .auth_token()
        .await
        .map(|t| t.access_token)
        .map_err(|e| format!("fetching Spotify access token: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_credentials_roundtrip_json_and_redact_debug() {
        let creds = StoredCredentials {
            credentials: Credentials::with_access_token("secret-token-value"),
            refresh_token: Some("secret-refresh".into()),
        };
        let json = creds.to_json().expect("serialize");
        let back = parse_stored_credentials(&json).expect("deserialize");
        assert_eq!(creds, back);
        let dbg = format!("{creds:?}");
        assert!(!dbg.contains("secret-token-value"));
        assert!(!dbg.contains("secret-refresh"));
    }
}
