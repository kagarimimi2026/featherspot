//! Decrypts Spotify tracks/episodes via `librespot-audio` into a local `.ogg` cache file
//! that `featherplay-audio` plays directly through its full DSP/EQ/crossfade/visualizer pipeline.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use librespot_audio::{AudioDecrypt, AudioFile};
use librespot_core::{Session, SpotifyId, SpotifyUri};
use librespot_metadata::audio::AudioFileFormat;
use librespot_metadata::{Episode, Metadata, Track};

/// Spotify prepends a 167-byte header before the Ogg Vorbis stream (`0xA7`).
/// Bytes `144..148` hold the track ReplayGain gain in dB as a little-endian `f32`.
pub const SPOTIFY_OGG_HEADER_LEN: u64 = 0xA7;
const TRACK_GAIN_OFFSET: usize = 144;
const PREFERRED_FORMATS: [AudioFileFormat; 3] = [
    AudioFileFormat::OGG_VORBIS_320,
    AudioFileFormat::OGG_VORBIS_160,
    AudioFileFormat::OGG_VORBIS_96,
];

/// A resolved Spotify audio stream ready for `featherplay-audio`.
#[derive(Clone, Debug)]
pub struct SpotifyStream {
    /// `file://...` URL pointing to the decrypted Ogg/Vorbis file.
    pub file_url: String,
    /// Local path of the decrypted Ogg/Vorbis file.
    pub path: PathBuf,
    /// MIME type (`"audio/ogg"`).
    pub mime: String,
    /// File length in bytes.
    pub content_length: u64,
    /// Track duration from Spotify metadata.
    pub duration: Option<Duration>,
    /// ReplayGain loudness relative to reference (inverted from `track_gain_db` so
    /// `featherplay_audio::loudness_gain` matches Spotify's loudness target).
    pub loudness_db: Option<f32>,
}

/// Parses Spotify's 167-byte Ogg header for ReplayGain `track_gain_db`.
/// Returns `loudness_db = -track_gain_db` (positive means louder than reference).
pub fn parse_spotify_ogg_loudness_db(header: &[u8]) -> Option<f32> {
    if header.len() < TRACK_GAIN_OFFSET + 4 {
        return None;
    }
    let bytes: [u8; 4] = header[TRACK_GAIN_OFFSET..TRACK_GAIN_OFFSET + 4]
        .try_into()
        .ok()?;
    let gain_db = f32::from_le_bytes(bytes);
    if !gain_db.is_finite() || gain_db.abs() > 40.0 || gain_db == 0.0 {
        return None;
    }
    Some(-gain_db)
}

/// Converts a local path to a `file://` URL understood by `featherplay-audio`.
pub fn path_to_file_url(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut encoded = String::with_capacity(raw.len() + 8);
    encoded.push_str("file://");
    if !raw.starts_with('/') {
        encoded.push('/');
    }
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                encoded.push(byte as char);
            }
            other => {
                use std::fmt::Write as _;
                let _ = write!(encoded, "%{other:02X}");
            }
        }
    }
    encoded
}

/// Reconnects a fresh `librespot` AP session using the existing session's reusable credentials.
async fn reconnect_session(session: &Session) -> Result<Session, String> {
    let stored = crate::auth::StoredCredentials {
        credentials: crate::auth::reusable_credentials(session),
        refresh_token: None,
    };
    crate::auth::connect_stored(&stored).await
}

/// Resolves and decrypts a Spotify track or episode ID into `tmp_dir/sp-<id>.ogg`.
pub async fn resolve_audio(
    session: &Session,
    id: &str,
    is_episode: bool,
    tmp_dir: &Path,
) -> Result<SpotifyStream, String> {
    let spotify_id =
        SpotifyId::from_base62(id).map_err(|e| format!("invalid Spotify ID '{id}': {e}"))?;
    let uri = if is_episode {
        SpotifyUri::Episode { id: spotify_id }
    } else {
        SpotifyUri::Track { id: spotify_id }
    };

    let (_uri, file_id, duration) = if is_episode {
        let ep = Episode::get(session, &uri)
            .await
            .map_err(|e| format!("fetching Spotify episode metadata: {e}"))?;
        let file = PREFERRED_FORMATS
            .iter()
            .find_map(|fmt| ep.audio.get(fmt).copied())
            .ok_or_else(|| "no Ogg Vorbis stream available for this episode".to_string())?;
        let dur = (ep.duration > 0).then(|| Duration::from_millis(ep.duration as u64));
        (uri, file, dur)
    } else if let Ok(track) = Track::get(session, &uri).await {
        let mut chosen = PREFERRED_FORMATS
            .iter()
            .find_map(|fmt| track.files.get(fmt).copied());
        if chosen.is_none() {
            // Check alternative tracks (relinked tracks for user's market).
            for alt_uri in track.alternatives.iter() {
                if let Ok(alt) = Track::get(session, alt_uri).await
                    && let Some(file) = PREFERRED_FORMATS
                        .iter()
                        .find_map(|fmt| alt.files.get(fmt).copied())
                {
                    chosen = Some(file);
                    break;
                }
            }
        }
        let file = chosen.ok_or_else(|| {
            "no playable Ogg Vorbis stream available for this track (Spotify Premium required)"
                .to_string()
        })?;
        let dur = (track.duration > 0).then(|| Duration::from_millis(track.duration as u64));
        (uri, file, dur)
    } else {
        // Fallback: ID may belong to a Spotify podcast episode.
        let ep_uri = SpotifyUri::Episode { id: spotify_id };
        let ep = Episode::get(session, &ep_uri)
            .await
            .map_err(|e| format!("fetching Spotify track/episode metadata: {e}"))?;
        let file = PREFERRED_FORMATS
            .iter()
            .find_map(|fmt| ep.audio.get(fmt).copied())
            .ok_or_else(|| "no Ogg Vorbis stream available for this episode".to_string())?;
        let dur = (ep.duration > 0).then(|| Duration::from_millis(ep.duration as u64));
        (ep_uri, file, dur)
    };

    let out_path = tmp_dir.join(format!("sp-{id}.ogg"));
    if let Ok(meta) = tokio::fs::metadata(&out_path).await
        && meta.len() > 1024
    {
        return Ok(SpotifyStream {
            file_url: path_to_file_url(&out_path),
            path: out_path,
            mime: "audio/ogg".into(),
            content_length: meta.len(),
            duration,
            loudness_db: None,
        });
    }

    tokio::fs::create_dir_all(tmp_dir)
        .await
        .map_err(|e| format!("creating audio cache dir: {e}"))?;

    let mut active = if session.is_invalid() {
        log::info!("Spotify AP session closed; reconnecting before audio key request");
        reconnect_session(session).await?
    } else {
        session.clone()
    };

    let key = match active.audio_key().request(spotify_id, file_id).await {
        Ok(k) => k,
        Err(first_err) => {
            log::warn!(
                "Spotify audio key request failed ({first_err}); reconnecting AP session and retrying"
            );
            active = reconnect_session(&active).await?;
            active
                .audio_key()
                .request(spotify_id, file_id)
                .await
                .map_err(|e| format!("requesting Spotify audio key after reconnect: {e}"))?
        }
    };

    let encrypted = AudioFile::open(&active, file_id, 40 * 1024)
        .await
        .map_err(|e| format!("opening Spotify audio stream: {e}"))?;

    let part_path = tmp_dir.join(format!("sp-{id}.ogg.part"));
    let part_for_task = part_path.clone();

    let (written, loudness_db) =
        tokio::task::spawn_blocking(move || -> Result<(u64, Option<f32>), String> {
            let mut decrypted = AudioDecrypt::new(Some(key), encrypted);
            let mut header = [0u8; SPOTIFY_OGG_HEADER_LEN as usize];
            decrypted
                .read_exact(&mut header)
                .map_err(|e| format!("reading Spotify audio header: {e}"))?;
            let loudness_db = parse_spotify_ogg_loudness_db(&header);

            // Verify OggS magic right after the 167-byte header; if the stream had no header,
            // rewind to 0 so plain Ogg files also work.
            let mut magic = [0u8; 4];
            decrypted
                .read_exact(&mut magic)
                .map_err(|e| format!("reading Ogg magic: {e}"))?;

            let mut out = std::fs::File::create(&part_for_task)
                .map_err(|e| format!("creating temp ogg file: {e}"))?;
            let mut total: u64 = 0;

            if &magic == b"OggS" {
                out.write_all(&magic)
                    .map_err(|e| format!("writing ogg magic: {e}"))?;
                total += 4;
            } else {
                decrypted
                    .seek(SeekFrom::Start(0))
                    .map_err(|e| format!("rewinding audio stream: {e}"))?;
            }

            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = decrypted
                    .read(&mut buf)
                    .map_err(|e| format!("decrypting Spotify audio: {e}"))?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])
                    .map_err(|e| format!("writing decrypted audio: {e}"))?;
                total += n as u64;
            }
            out.flush()
                .map_err(|e| format!("flushing decrypted audio: {e}"))?;
            Ok((total, loudness_db))
        })
        .await
        .map_err(|e| format!("audio decryption task failed: {e}"))??;

    tokio::fs::rename(&part_path, &out_path)
        .await
        .map_err(|e| format!("committing cached audio file: {e}"))?;

    Ok(SpotifyStream {
        file_url: path_to_file_url(&out_path),
        path: out_path,
        mime: "audio/ogg".into(),
        content_length: written,
        duration,
        loudness_db,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replaygain_from_spotify_ogg_header() {
        let mut header = [0u8; SPOTIFY_OGG_HEADER_LEN as usize];
        let gain_db: f32 = -7.25;
        header[TRACK_GAIN_OFFSET..TRACK_GAIN_OFFSET + 4].copy_from_slice(&gain_db.to_le_bytes());
        assert_eq!(parse_spotify_ogg_loudness_db(&header), Some(7.25));

        // Zero or absurd values yield None.
        let zeros = [0u8; SPOTIFY_OGG_HEADER_LEN as usize];
        assert_eq!(parse_spotify_ogg_loudness_db(&zeros), None);
    }

    #[test]
    fn converts_paths_to_file_urls() {
        assert_eq!(
            path_to_file_url(Path::new("/tmp/my cache/sp-abc.ogg")),
            "file:///tmp/my%20cache/sp-abc.ogg"
        );
    }
}
