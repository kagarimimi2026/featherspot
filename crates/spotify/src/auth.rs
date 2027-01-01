//! Spotify OAuth PKCE login and reusable `librespot` session credentials.

use std::fmt;

use librespot_core::Session;
use librespot_core::authentication::Credentials;
use librespot_core::config::SessionConfig;
#[cfg(not(target_os = "android"))]
use librespot_oauth::OAuthClientBuilder;
use librespot_protocol::authentication::AuthenticationType;
use serde::{Deserialize, Serialize};

/// Local loopback redirect URI registered for Spotify's desktop OAuth client.
pub const REDIRECT_URI: &str = "http://127.0.0.1:8898/login";

/// Spotify Keymaster (desktop) OAuth client ID, which accepts the loopback `REDIRECT_URI`.
/// Used only for OAuth PKCE authorize/token/refresh; `SessionConfig::default()` keeps the
/// platform's own client ID so `librespot`'s `client_token` and `login5` client IDs match.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const KEYMASTER_CLIENT_ID: &str = "65b708073fc0480ea92a077233ca87bd";

fn session_config() -> SessionConfig {
    let mut config = SessionConfig::default();
    if let Some(home) = std::env::var_os("FEATHERSPOT_HOME").filter(|v| !v.is_empty()) {
        config.tmp_dir = std::path::PathBuf::from(home).join("cache").join("tmp");
    }
    config
}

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
h1{color:#1ED760;margin:0 0 8px;font-size:22px;}p{color:#aaa;margin:0 0 18px;}\
a.btn{display:inline-block;background:#1ED760;color:#111;font-weight:600;text-decoration:none;\
padding:10px 20px;border-radius:999px;}</style></head>\
<body><div class=\"card\"><h1>Signed in to Spotify</h1>\
<p>Returning to featherspot…</p>\
<a class=\"btn\" href=\"featherspot://oauth-done\">Open featherspot</a></div>\
<script>setTimeout(function(){window.location.href='featherspot://oauth-done';},150);</script>\
</body></html>";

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
    let config = session_config();
    #[cfg(not(target_os = "android"))]
    let client_id = config.client_id.clone();

    #[cfg(not(target_os = "android"))]
    let (access_token, refresh_token) = {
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
        let refresh = (!token.refresh_token.is_empty()).then(|| token.refresh_token.clone());
        (token.access_token, refresh)
    };

    #[cfg(target_os = "android")]
    let (access_token, refresh_token) = android_oauth_pkce(KEYMASTER_CLIENT_ID).await?;

    #[cfg(not(target_os = "android"))]
    let session = {
        let session = Session::new(config, None);
        session
            .connect(Credentials::with_access_token(&access_token), false)
            .await
            .map_err(|e| format!("connecting to Spotify: {e}"))?;
        session
    };

    #[cfg(target_os = "android")]
    let session = {
        let mut last_err = String::new();
        let mut connected = None;
        for attempt in 0..10 {
            let s = Session::new(config.clone(), None);
            match s
                .connect(Credentials::with_access_token(&access_token), false)
                .await
            {
                Ok(()) => {
                    connected = Some(s);
                    break;
                }
                Err(e) => {
                    last_err = format!("connecting to Spotify: {e}");
                    log::warn!(
                        "Spotify session connect attempt {} failed: {last_err}",
                        attempt + 1
                    );
                    if attempt < 9 {
                        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    }
                }
            }
        }
        connected.ok_or(last_err)?
    };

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
    let config = session_config();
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
    #[cfg(not(target_os = "android"))]
    {
        let config = session_config();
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
    #[cfg(target_os = "android")]
    {
        android_refresh_token(KEYMASTER_CLIENT_ID, refresh_token).await
    }
}

#[cfg(target_os = "android")]
async fn android_oauth_pkce(client_id: &str) -> Result<(String, Option<String>), String> {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let mut raw = [0u8; 48];
    getrandom::fill(&mut raw).map_err(|e| format!("PKCE randomness: {e}"))?;
    let verifier = URL_SAFE_NO_PAD.encode(raw);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = URL_SAFE_NO_PAD.encode(&raw[..16]);

    let listener = TcpListener::bind("127.0.0.1:8898")
        .await
        .map_err(|e| format!("binding Spotify OAuth callback listener: {e}"))?;

    let scope = percent_encode(&SCOPES.join(" "));
    let redirect = percent_encode(REDIRECT_URI);
    let auth_url = format!(
        "https://accounts.spotify.com/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}&code_challenge_method=S256&code_challenge={}&state={}",
        percent_encode(client_id),
        redirect,
        scope,
        challenge,
        state,
    );

    featherplay_platform::open::url(&auth_url)
        .map_err(|e| format!("opening Spotify sign-in in browser: {e}"))?;

    let code = loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|e| format!("accepting OAuth callback: {e}"))?;
        let mut buf = [0u8; 4096];
        let n = stream
            .read(&mut buf)
            .await
            .map_err(|e| format!("reading OAuth callback: {e}"))?;
        let req = String::from_utf8_lossy(&buf[..n]);
        let target = req
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("");
        if let Some(query) = target.split_once('?').map(|(_, q)| q) {
            let mut got_code = None;
            let mut got_error = None;
            let mut got_state = None;
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    match k {
                        "code" => got_code = Some(percent_decode(v)),
                        "error" => got_error = Some(percent_decode(v)),
                        "state" => got_state = Some(percent_decode(v)),
                        _ => {}
                    }
                }
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                CALLBACK_HTML.len(),
                CALLBACK_HTML
            );
            let _ = stream.write_all(reply.as_bytes()).await;
            let _ = stream.shutdown().await;
            if let Some(err) = got_error {
                return Err(format!("Spotify sign-in cancelled or failed: {err}"));
            }
            if let Some(code) = got_code {
                if got_state.as_deref() != Some(state.as_str()) {
                    return Err("Spotify sign-in state mismatch".into());
                }
                break code;
            }
        } else {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n")
                .await;
        }
    };

    let body = format!(
        "grant_type=authorization_code&code={}&redirect_uri={}&client_id={}&code_verifier={}",
        percent_encode(&code),
        redirect,
        percent_encode(client_id),
        percent_encode(&verifier),
    );
    let http = featherplay_proxy::client()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| format!("building HTTP client: {}", error_chain(&e)))?;
    let mut last_err = String::new();
    let mut resp = None;
    for attempt in 0..10 {
        match http
            .post("https://accounts.spotify.com/api/token")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body.clone())
            .send()
            .await
        {
            Ok(r) => {
                resp = Some(r);
                break;
            }
            Err(e) => {
                last_err = error_chain(&e);
                log::warn!(
                    "Spotify token exchange attempt {} failed: {last_err}",
                    attempt + 1
                );
                if attempt < 9 {
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                }
            }
        }
    }
    let resp = resp.ok_or_else(|| format!("exchanging Spotify OAuth code: {last_err}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Spotify token exchange failed ({status}): {text}"));
    }
    #[derive(Deserialize)]
    struct TokenResp {
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
    }
    let tok: TokenResp = resp
        .json()
        .await
        .map_err(|e| format!("parsing Spotify token response: {e}"))?;
    let refresh = tok.refresh_token.filter(|r| !r.is_empty());
    Ok((tok.access_token, refresh))
}

#[cfg(target_os = "android")]
async fn android_refresh_token(
    client_id: &str,
    refresh_token: &str,
) -> Result<(String, Option<String>, std::time::Duration), String> {
    let body = format!(
        "grant_type=refresh_token&refresh_token={}&client_id={}",
        percent_encode(refresh_token),
        percent_encode(client_id),
    );
    let http = featherplay_proxy::client()
        .build()
        .map_err(|e| format!("building HTTP client: {e}"))?;
    let resp = http
        .post("https://accounts.spotify.com/api/token")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("refreshing Spotify OAuth token: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Spotify token refresh failed ({status}): {text}"));
    }
    #[derive(Deserialize)]
    struct RefreshResp {
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
        #[serde(default = "default_expires_in")]
        expires_in: u64,
    }
    fn default_expires_in() -> u64 {
        3600
    }
    let tok: RefreshResp = resp
        .json()
        .await
        .map_err(|e| format!("parsing Spotify refresh response: {e}"))?;
    let next_refresh = tok.refresh_token.filter(|r| !r.is_empty());
    Ok((
        tok.access_token,
        next_refresh,
        std::time::Duration::from_secs(tok.expires_in),
    ))
}

#[cfg(target_os = "android")]
fn error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut cur = err.source();
    while let Some(src) = cur {
        out.push_str(": ");
        out.push_str(&src.to_string());
        cur = src.source();
    }
    out
}

#[cfg(target_os = "android")]
fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

#[cfg(target_os = "android")]
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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

    #[test]
    fn oauth_callback_and_android_constants_are_valid() {
        assert!(REDIRECT_URI.starts_with("http://127.0.0.1:"));
        assert_eq!(KEYMASTER_CLIENT_ID.len(), 32);
        assert!(
            KEYMASTER_CLIENT_ID
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert!(CALLBACK_HTML.contains("featherspot://oauth-done"));
        assert!(CALLBACK_HTML.contains("window.location.href='featherspot://oauth-done'"));
    }

    #[cfg(target_os = "android")]
    #[test]
    fn android_percent_encode_and_decode_roundtrip() {
        let encoded = percent_encode("http://127.0.0.1:8898/login?a=b c");
        assert_eq!(encoded, "http%3A%2F%2F127.0.0.1%3A8898%2Flogin%3Fa%3Db%20c");
        assert_eq!(
            percent_decode(&encoded),
            "http://127.0.0.1:8898/login?a=b c"
        );
        assert_eq!(percent_decode("hello%20world+ok%2F1"), "hello world ok/1");
    }
}
