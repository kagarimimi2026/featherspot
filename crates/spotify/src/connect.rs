//! Spotify Connect (`connect-state/v1` + Dealer WebSocket) integration for `featherspot`.
//!
//! Registers `featherspot` as a Spotify Connect device on the user's active `librespot` session,
//! publishes playback state (`PutStateRequest`) so Spotify's servers — and therefore Discord's
//! native "Listening to Spotify" status and other Spotify clients — reflect live playback, and
//! forwards incoming remote Connect commands (play/pause, skip, seek, shuffle, repeat, volume)
//! back to the controller.

use std::collections::HashMap;
use std::pin::Pin;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_core::Stream;
use librespot_core::Session;
use librespot_core::dealer::Subscription;
use librespot_core::dealer::manager::Reply;
use librespot_core::dealer::protocol::{Command, Message};
use librespot_protocol::connect::{
    Capabilities, Cluster, Device, DeviceInfo, MemberType, PrivateDeviceInfo, PutStateReason,
    PutStateRequest, SetVolumeCommand,
};
use librespot_protocol::devices::DeviceType;
use librespot_protocol::player::{
    ContextIndex, ContextPlayerOptions, PlayOrigin, PlayerState, ProvidedTrack,
};
use protobuf::{EnumOrUnknown, Message as _, MessageField};
use tokio::sync::mpsc;

const MAX_VOLUME: f32 = 65535.0;
const MIN_PUT_INTERVAL: Duration = Duration::from_millis(500);
const RATE_LIMIT_RETRY: Duration = Duration::from_secs(2);

/// Current playback state to report to Spotify Connect.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectSnapshot {
    /// 22-character Spotify base62 ID (empty when nothing is loaded).
    pub track_id: String,
    pub is_episode: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub playing: bool,
    pub speed: f32,
    /// Normalized volume in `0.0..=1.0`.
    pub volume: f32,
    pub shuffle: bool,
    pub repeat_context: bool,
    pub repeat_track: bool,
}

/// Remote playback command received from another Spotify Connect client.
#[derive(Clone, Debug, PartialEq)]
pub enum ConnectCommand {
    Play,
    Pause,
    Next,
    Previous,
    SeekTo(Duration),
    SetShuffle(bool),
    SetRepeat { context: bool, track: bool },
    SetVolume(f32),
}

enum Control {
    Update(ConnectSnapshot),
    Shutdown,
}

/// Handle to the background Spotify Connect worker.
pub struct SpotifyConnect {
    tx: mpsc::UnboundedSender<Control>,
}

impl SpotifyConnect {
    /// Starts the Spotify Connect dealer + state reporter on the current Tokio runtime.
    pub fn start(
        session: Session,
        device_name: impl Into<String>,
    ) -> (Self, mpsc::UnboundedReceiver<ConnectCommand>) {
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let device_name = device_name.into();
        tokio::spawn(run_connect(session, device_name, ctrl_rx, cmd_tx));
        (Self { tx: ctrl_tx }, cmd_rx)
    }

    /// Queues a playback state update for Spotify Connect.
    pub fn update(&self, snapshot: ConnectSnapshot) {
        let _ = self.tx.send(Control::Update(snapshot));
    }

    /// Marks the device inactive and closes the Dealer connection.
    pub fn shutdown(&self) {
        let _ = self.tx.send(Control::Shutdown);
    }
}

impl Drop for SpotifyConnect {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Published {
    snapshot: ConnectSnapshot,
    at: Instant,
}

struct LastCommand {
    device_id: String,
    message_id: u32,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn volume_to_spirc(volume: f32) -> u32 {
    (volume.clamp(0.0, 1.0) * MAX_VOLUME).round() as u32
}

fn spirc_to_volume(volume: i32) -> f32 {
    (volume.clamp(0, MAX_VOLUME as i32) as f32) / MAX_VOLUME
}

fn track_uri(track_id: &str, is_episode: bool) -> String {
    if is_episode {
        format!("spotify:episode:{track_id}")
    } else {
        format!("spotify:track:{track_id}")
    }
}

fn device_type() -> DeviceType {
    if cfg!(target_os = "android") {
        DeviceType::SMARTPHONE
    } else {
        DeviceType::COMPUTER
    }
}

fn platform_name() -> &'static str {
    if cfg!(target_os = "android") {
        "Android"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(windows) {
        "Windows"
    } else {
        "Linux"
    }
}

/// Decides whether `next` differs enough from `prev` to warrant a `PutStateRequest`.
fn should_publish(
    prev: Option<&Published>,
    next: &ConnectSnapshot,
    now: Instant,
) -> Option<PutStateReason> {
    let Some(prev) = prev else {
        return Some(if next.track_id.is_empty() {
            PutStateReason::NEW_DEVICE
        } else {
            PutStateReason::PLAYER_STATE_CHANGED
        });
    };

    let p = &prev.snapshot;
    if p.track_id != next.track_id
        || p.is_episode != next.is_episode
        || p.playing != next.playing
        || p.shuffle != next.shuffle
        || p.repeat_context != next.repeat_context
        || p.repeat_track != next.repeat_track
        || (p.speed - next.speed).abs() > 0.01
    {
        return Some(PutStateReason::PLAYER_STATE_CHANGED);
    }

    if (p.volume - next.volume).abs() >= 0.015 {
        return Some(PutStateReason::VOLUME_CHANGED);
    }

    if !next.track_id.is_empty() {
        let elapsed_ms = now.saturating_duration_since(prev.at).as_millis() as f64;
        let predicted = if p.playing {
            p.position_ms as f64 + elapsed_ms * (p.speed.max(0.1) as f64)
        } else {
            p.position_ms as f64
        };
        let drift = (next.position_ms as f64 - predicted).abs();
        let threshold = if p.playing { 2000.0 } else { 1000.0 };
        if drift > threshold {
            return Some(PutStateReason::PLAYER_STATE_CHANGED);
        }
    }

    None
}

fn hex_id(seed: &str, salt: u64) -> String {
    let mut h1: u64 = 0xcbf29ce484222325 ^ salt;
    let mut h2: u64 = 0x84222325cbf29ce4 ^ salt.rotate_left(17);
    for b in seed.bytes() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= u64::from(b).wrapping_mul(31);
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    format!("{h1:016x}{h2:016x}")
}

fn build_put_state(
    session: &Session,
    device_name: &str,
    snapshot: Option<&ConnectSnapshot>,
    reason: PutStateReason,
    is_active: bool,
    started_playing_at: u64,
    last_cmd: Option<&LastCommand>,
) -> PutStateRequest {
    let ts = now_ms();
    let has_track = snapshot.is_some_and(|s| !s.track_id.is_empty());
    let is_active = is_active && has_track;
    let volume = snapshot.map_or(volume_to_spirc(1.0), |s| volume_to_spirc(s.volume));

    let capabilities = Capabilities {
        can_be_player: true,
        gaia_eq_connect_id: true,
        is_observable: true,
        is_controllable: true,
        volume_steps: 64,
        supported_types: vec!["audio/track".into(), "audio/episode".into()],
        command_acks: true,
        supports_playlist_v2: true,
        supports_command_request: true,
        supports_set_options_command: true,
        supports_gzip_pushes: true,
        needs_full_player_state: true,
        ..Default::default()
    };

    let device_info = DeviceInfo {
        can_play: true,
        volume,
        name: device_name.to_owned(),
        capabilities: MessageField::some(capabilities),
        device_software_version: env!("CARGO_PKG_VERSION").to_owned(),
        device_type: EnumOrUnknown::new(device_type()),
        spirc_version: "3.2.6".to_owned(),
        device_id: session.device_id().to_owned(),
        client_id: session.client_id(),
        brand: "featherspot".to_owned(),
        model: "featherspot".to_owned(),
        ..Default::default()
    };

    let player_state = if let Some(snap) = snapshot.filter(|s| !s.track_id.is_empty() && is_active)
    {
        let uri = track_uri(&snap.track_id, snap.is_episode);
        let mut metadata = HashMap::new();
        metadata.insert("entity_uri".into(), uri.clone());
        if !snap.title.is_empty() {
            metadata.insert("title".into(), snap.title.clone());
        }
        if !snap.artist.is_empty() {
            metadata.insert("artist_name".into(), snap.artist.clone());
        }
        if !snap.album.is_empty() {
            metadata.insert("album_title".into(), snap.album.clone());
        }
        if snap.duration_ms > 0 {
            metadata.insert("duration".into(), snap.duration_ms.to_string());
        }
        let provided = ProvidedTrack {
            uri: uri.clone(),
            uid: "0".into(),
            metadata,
            provider: "context".into(),
            ..Default::default()
        };
        let playback_id = hex_id(&snap.track_id, started_playing_at);
        let session_id = hex_id(session.device_id(), started_playing_at);
        PlayerState {
            timestamp: ts as i64,
            context_uri: uri.clone(),
            context_url: format!("context://{uri}"),
            play_origin: MessageField::some(PlayOrigin {
                feature_identifier: "featherspot".into(),
                feature_version: env!("CARGO_PKG_VERSION").into(),
                view_uri: uri,
                device_identifier: session.device_id().to_owned(),
                ..Default::default()
            }),
            index: MessageField::some(ContextIndex {
                page: 0,
                track: 0,
                ..Default::default()
            }),
            track: MessageField::some(provided),
            playback_id,
            playback_speed: if snap.playing {
                f64::from(snap.speed)
            } else {
                0.0
            },
            position_as_of_timestamp: snap.position_ms as i64,
            duration: snap.duration_ms as i64,
            is_playing: true,
            is_paused: !snap.playing,
            is_buffering: false,
            options: MessageField::some(ContextPlayerOptions {
                shuffling_context: snap.shuffle,
                repeating_context: snap.repeat_context,
                repeating_track: snap.repeat_track,
                ..Default::default()
            }),
            session_id,
            ..Default::default()
        }
    } else {
        PlayerState {
            timestamp: ts as i64,
            ..Default::default()
        }
    };

    let mut req = PutStateRequest {
        device: MessageField::some(Device {
            device_info: MessageField::some(device_info),
            player_state: MessageField::some(player_state),
            private_device_info: MessageField::some(PrivateDeviceInfo {
                platform: platform_name().to_owned(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        member_type: EnumOrUnknown::new(MemberType::CONNECT_STATE),
        is_active,
        put_state_reason: EnumOrUnknown::new(reason),
        started_playing_at: if is_active { started_playing_at } else { 0 },
        has_been_playing_for_ms: if is_active && started_playing_at > 0 {
            ts.saturating_sub(started_playing_at)
        } else {
            0
        },
        client_side_timestamp: ts,
        ..Default::default()
    };

    if let Some(cmd) = last_cmd {
        req.last_command_sent_by_device_id = cmd.device_id.clone();
        req.last_command_message_id = cmd.message_id;
    }

    req
}

fn translate_command(cmd: &Command) -> Vec<ConnectCommand> {
    match cmd {
        Command::Pause(_) => vec![ConnectCommand::Pause],
        Command::Resume(_) => vec![ConnectCommand::Play],
        Command::SkipNext(_) => vec![ConnectCommand::Next],
        Command::SkipPrev(_) => vec![ConnectCommand::Previous],
        Command::SeekTo(seek) => vec![ConnectCommand::SeekTo(Duration::from_millis(u64::from(
            seek.value,
        )))],
        Command::SetShufflingContext(v) => vec![ConnectCommand::SetShuffle(v.value)],
        Command::SetRepeatingContext(v) => vec![ConnectCommand::SetRepeat {
            context: v.value,
            track: false,
        }],
        Command::SetRepeatingTrack(v) => vec![ConnectCommand::SetRepeat {
            context: false,
            track: v.value,
        }],
        Command::SetOptions(opts) => {
            let mut out = Vec::new();
            if let Some(shuffle) = opts.shuffling_context {
                out.push(ConnectCommand::SetShuffle(shuffle));
            }
            if opts.repeating_context.is_some() || opts.repeating_track.is_some() {
                out.push(ConnectCommand::SetRepeat {
                    context: opts.repeating_context.unwrap_or(false),
                    track: opts.repeating_track.unwrap_or(false),
                });
            }
            out
        }
        _ => Vec::new(),
    }
}

async fn next_sub(sub: &mut Subscription) -> Option<Message> {
    std::future::poll_fn(|cx| Pin::new(&mut *sub).poll_next(cx)).await
}

fn extract_connection_id(msg: &Message) -> Option<String> {
    msg.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("Spotify-Connection-Id"))
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty())
}

async fn run_connect(
    session: Session,
    device_name: String,
    mut ctrl_rx: mpsc::UnboundedReceiver<Control>,
    cmd_tx: mpsc::UnboundedSender<ConnectCommand>,
) {
    let mut conn_sub = match session
        .dealer()
        .add_listen_for("hm://pusher/v1/connections/")
    {
        Ok(sub) => sub,
        Err(e) => {
            log::warn!("Spotify Connect: failed to subscribe to connection id: {e}");
            return;
        }
    };
    let mut vol_sub = match session
        .dealer()
        .add_listen_for("hm://connect-state/v1/connect/volume")
    {
        Ok(sub) => sub,
        Err(e) => {
            log::warn!("Spotify Connect: failed to subscribe to volume: {e}");
            return;
        }
    };
    let mut req_rx = match session
        .dealer()
        .add_handle_for("hm://connect-state/v1/player/command")
    {
        Ok(rx) => rx,
        Err(e) => {
            log::warn!("Spotify Connect: failed to register command handler: {e}");
            return;
        }
    };

    if let Err(e) = session.dealer().start().await {
        log::warn!("Spotify Connect: failed to start dealer: {e}");
        return;
    }

    let mut ready = false;
    let mut active = false;
    let mut latest: Option<ConnectSnapshot> = None;
    let mut published: Option<Published> = None;
    let mut started_playing_at: u64 = 0;
    let mut last_cmd: Option<LastCommand> = None;
    let mut last_put = Instant::now() - MIN_PUT_INTERVAL;
    let mut pending_reason: Option<PutStateReason> = None;
    let flush_sleep = tokio::time::sleep(Duration::from_secs(3600));
    tokio::pin!(flush_sleep);

    loop {
        tokio::select! {
            msg = next_sub(&mut conn_sub) => {
                let Some(msg) = msg else { break; };
                if let Some(conn_id) = extract_connection_id(&msg) {
                    let reason = if ready {
                        PutStateReason::NEW_CONNECTION
                    } else {
                        PutStateReason::NEW_DEVICE
                    };
                    session.set_connection_id(&conn_id);
                    ready = true;
                    let req = build_put_state(
                        &session,
                        &device_name,
                        latest.as_ref(),
                        reason,
                        active,
                        started_playing_at,
                        last_cmd.as_ref(),
                    );
                    last_put = Instant::now();
                    if let Err(e) = session.spclient().put_connect_state_request(&req).await {
                        log::warn!("Spotify Connect: initial put_state failed: {e}");
                        pending_reason = Some(reason);
                        flush_sleep.as_mut().reset(tokio::time::Instant::now() + RATE_LIMIT_RETRY);
                    } else {
                        log::info!("Spotify Connect: registered as '{device_name}'");
                        pending_reason = None;
                        if let Some(snap) = latest.clone() {
                            published = Some(Published { snapshot: snap, at: last_put });
                        }
                    }
                }
            }
            msg = next_sub(&mut vol_sub) => {
                let Some(msg) = msg else { break; };
                if let Ok(cmd) = Message::from_raw::<SetVolumeCommand>(msg) {
                    let _ = cmd_tx.send(ConnectCommand::SetVolume(spirc_to_volume(cmd.volume)));
                }
            }
            req = req_rx.recv() => {
                let Some((request, reply_tx)) = req else { break; };
                let actions = translate_command(&request.command);
                if actions.is_empty() {
                    let _ = reply_tx.send(Reply::Unanswered);
                } else {
                    last_cmd = Some(LastCommand {
                        device_id: request.sent_by_device_id,
                        message_id: request.message_id,
                    });
                    for action in actions {
                        let _ = cmd_tx.send(action);
                    }
                    let _ = reply_tx.send(Reply::Success);
                }
            }
            () = &mut flush_sleep, if pending_reason.is_some() => {
                let Some(reason) = pending_reason.take() else { continue; };
                if !ready {
                    continue;
                }
                let now = Instant::now();
                let req = build_put_state(
                    &session,
                    &device_name,
                    latest.as_ref(),
                    reason,
                    active,
                    started_playing_at,
                    last_cmd.as_ref(),
                );
                last_put = now;
                if let Err(e) = session.spclient().put_connect_state_request(&req).await {
                    log::warn!("Spotify Connect: put_state retry failed: {e}");
                } else if let Some(snap) = latest.clone() {
                    log::info!(
                        "Spotify Connect: synced (active={active}, playing={}, track={})",
                        snap.playing,
                        snap.track_id
                    );
                    published = Some(Published { snapshot: snap, at: now });
                }
            }
            ctrl = ctrl_rx.recv() => {
                match ctrl {
                    Some(Control::Update(snap)) => {
                        if snap.track_id.is_empty() {
                            active = false;
                            started_playing_at = 0;
                        } else if snap.playing {
                            if !active || started_playing_at == 0 {
                                started_playing_at = now_ms();
                            }
                            active = true;
                        }
                        let now = Instant::now();
                        let reason = should_publish(published.as_ref(), &snap, now);
                        latest = Some(snap.clone());
                        if ready && let Some(reason) = reason {
                            let since = now.saturating_duration_since(last_put);
                            if since < MIN_PUT_INTERVAL {
                                pending_reason = Some(reason);
                                let wait = MIN_PUT_INTERVAL.saturating_sub(since);
                                flush_sleep.as_mut().reset(tokio::time::Instant::now() + wait);
                            } else {
                                pending_reason = None;
                                let req = build_put_state(
                                    &session,
                                    &device_name,
                                    Some(&snap),
                                    reason,
                                    active,
                                    started_playing_at,
                                    last_cmd.as_ref(),
                                );
                                last_put = now;
                                match session.spclient().put_connect_state_request(&req).await {
                                    Err(e) => {
                                        log::warn!("Spotify Connect: put_state failed: {e}");
                                        pending_reason = Some(reason);
                                        flush_sleep.as_mut().reset(tokio::time::Instant::now() + RATE_LIMIT_RETRY);
                                    }
                                    Ok(bytes) => {
                                        if let Ok(cluster) = Cluster::parse_from_bytes(&bytes) {
                                            let ps = cluster.player_state.as_ref();
                                            log::info!(
                                                "Spotify Connect: cluster active_device={} playing={} paused={} track={}",
                                                cluster.active_device_id,
                                                ps.is_some_and(|p| p.is_playing),
                                                ps.is_some_and(|p| p.is_paused),
                                                ps.and_then(|p| p.track.as_ref())
                                                    .map_or("", |t| t.uri.as_str()),
                                            );
                                        }
                                        published = Some(Published { snapshot: snap, at: now });
                                    }
                                }
                            }
                        }
                    }
                    Some(Control::Shutdown) | None => {
                        if ready {
                            let _ = session.spclient().put_connect_state_inactive(false).await;
                        }
                        session.dealer().close().await;
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> ConnectSnapshot {
        ConnectSnapshot {
            track_id: "4cOdK2wGLETKBW3PvgPWqT".into(),
            is_episode: false,
            title: "Never Gonna Give You Up".into(),
            artist: "Rick Astley".into(),
            album: "Whenever You Need Somebody".into(),
            duration_ms: 213_000,
            position_ms: 10_000,
            playing: true,
            speed: 1.0,
            volume: 0.75,
            shuffle: false,
            repeat_context: false,
            repeat_track: false,
        }
    }

    #[test]
    fn volume_conversion_clamps_and_roundtrips() {
        assert_eq!(volume_to_spirc(0.0), 0);
        assert_eq!(volume_to_spirc(1.0), 65535);
        assert_eq!(volume_to_spirc(1.5), 65535);
        assert!((spirc_to_volume(32768) - 0.5).abs() < 0.001);
    }

    #[test]
    fn should_publish_deduplicates_normal_tick_progress_but_detects_seeks_and_changes() {
        let t0 = Instant::now();
        let snap = sample_snapshot();
        assert_eq!(
            should_publish(None, &snap, t0),
            Some(PutStateReason::PLAYER_STATE_CHANGED)
        );
        let prev = Published {
            snapshot: snap.clone(),
            at: t0,
        };

        // Normal playback advancing 1s later: no redundant PUT.
        let mut tick = snap.clone();
        tick.position_ms += 1000;
        assert_eq!(
            should_publish(Some(&prev), &tick, t0 + Duration::from_secs(1)),
            None
        );

        // User seeks forward by 15s: triggers PLAYER_STATE_CHANGED.
        let mut seeked = snap.clone();
        seeked.position_ms += 15_000;
        assert_eq!(
            should_publish(Some(&prev), &seeked, t0 + Duration::from_secs(1)),
            Some(PutStateReason::PLAYER_STATE_CHANGED)
        );

        // Volume change: triggers VOLUME_CHANGED.
        let mut louder = snap.clone();
        louder.volume = 0.9;
        assert_eq!(
            should_publish(Some(&prev), &louder, t0 + Duration::from_millis(500)),
            Some(PutStateReason::VOLUME_CHANGED)
        );

        // Pause: triggers PLAYER_STATE_CHANGED.
        let mut paused = snap;
        paused.playing = false;
        assert_eq!(
            should_publish(Some(&prev), &paused, t0 + Duration::from_millis(500)),
            Some(PutStateReason::PLAYER_STATE_CHANGED)
        );
    }

    #[test]
    fn track_uri_handles_tracks_and_episodes() {
        assert_eq!(
            track_uri("4cOdK2wGLETKBW3PvgPWqT", false),
            "spotify:track:4cOdK2wGLETKBW3PvgPWqT"
        );
        assert_eq!(
            track_uri("4cOdK2wGLETKBW3PvgPWqT", true),
            "spotify:episode:4cOdK2wGLETKBW3PvgPWqT"
        );
    }
}
