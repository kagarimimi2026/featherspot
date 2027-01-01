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

use featherplay_core::model::Track as ModelTrack;
use futures_core::Stream;
use librespot_core::dealer::Subscription;
use librespot_core::dealer::manager::Reply;
use librespot_core::dealer::protocol::{Command, Message};
use librespot_core::{Session, SpotifyId, SpotifyUri};
use librespot_metadata::{Metadata, Track as LsTrack};
use librespot_protocol::connect::{
    Capabilities, Cluster, ClusterUpdate, Device, DeviceInfo, MemberType, PrivateDeviceInfo,
    PutStateReason, PutStateRequest, SetVolumeCommand,
};
use librespot_protocol::context::Context as TransferContext;
use librespot_protocol::context_page::ContextPage as TransferContextPage;
use librespot_protocol::context_player_options::ContextPlayerOptions as TransferOptionsProto;
use librespot_protocol::context_track::ContextTrack;
use librespot_protocol::devices::DeviceType;
use librespot_protocol::play_origin::PlayOrigin as TransferPlayOrigin;
use librespot_protocol::playback::Playback;
use librespot_protocol::player::{
    ContextIndex, ContextPlayerOptions, PlayOrigin, PlayerState, ProvidedTrack,
};
use librespot_protocol::queue::Queue as TransferQueue;
use librespot_protocol::session::Session as TransferSession;
use librespot_protocol::transfer_state::TransferState;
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
    /// Optional Spotify context URI (`spotify:playlist:...`, `spotify:album:...`, etc.).
    pub context_uri: Option<String>,
    /// Upcoming 22-character Spotify track IDs in the queue.
    pub next_tracks: Vec<String>,
}

/// Live playback state reported by another active Spotify Connect device.
#[derive(Clone, Debug)]
pub struct RemoteConnectState {
    pub device_id: String,
    pub device_name: String,
    pub track_id: String,
    pub track: Option<ModelTrack>,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub shuffle: bool,
    pub repeat_context: bool,
    pub repeat_track: bool,
    pub updated_at: Instant,
}

impl RemoteConnectState {
    /// Returns the estimated playback position at the current instant.
    pub fn current_position(&self) -> Duration {
        let base = self.position_ms;
        let pos = if self.playing {
            let elapsed = self.updated_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
            let raw = base.saturating_add(elapsed);
            if self.duration_ms > 0 {
                raw.min(self.duration_ms)
            } else {
                raw
            }
        } else {
            base
        };
        Duration::from_millis(pos)
    }
}

/// A Spotify Connect device visible in the user's Connect cluster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectDevice {
    pub id: String,
    pub name: String,
    /// Human-readable device category (e.g. `"Computer"`, `"Smartphone"`, `"Speaker"`).
    pub kind: String,
    pub is_active: bool,
    pub is_self: bool,
}

/// Playback handoff received when another Spotify client transfers playback to `featherspot`.
#[derive(Clone, Debug)]
pub struct ConnectTransfer {
    pub tracks: Vec<ModelTrack>,
    pub position: Duration,
    pub playing: bool,
    pub shuffle: Option<bool>,
    pub repeat_context: Option<bool>,
    pub repeat_track: Option<bool>,
}

/// Remote playback command or cluster update received from Spotify Connect.
#[derive(Clone, Debug)]
pub enum ConnectCommand {
    Play,
    Pause,
    Next,
    Previous,
    SeekTo(Duration),
    SetShuffle(bool),
    SetRepeat {
        context: bool,
        track: bool,
    },
    SetVolume(f32),
    /// Updated list of available Spotify Connect devices in the cluster.
    Devices(Vec<ConnectDevice>),
    /// Another Spotify client transferred playback to `featherspot`.
    Transfer(ConnectTransfer),
    /// Another Spotify Connect device took over active playback.
    Yielded,
    /// Playback state of another active Spotify Connect device (`None` when local/idle).
    RemoteState(Option<Box<RemoteConnectState>>),
}

enum Control {
    Update(ConnectSnapshot),
    Transfer {
        target_id: String,
        position_ms: Option<u64>,
    },
    RemoteCommand {
        target_id: String,
        command: serde_json::Value,
    },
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

    /// Requests Spotify Connect playback transfer to `target_device_id`, optionally flushing
    /// the latest playback position (`position_ms`) immediately beforehand.
    pub fn transfer(&self, target_device_id: String, position_ms: Option<u64>) {
        let _ = self.tx.send(Control::Transfer {
            target_id: target_device_id,
            position_ms,
        });
    }

    /// Sends a Spotify Connect remote player command (e.g. `pause`, `resume`, `skip_next`)
    /// to another active Connect device.
    pub fn remote_command(&self, target_device_id: String, command: serde_json::Value) {
        let _ = self.tx.send(Control::RemoteCommand {
            target_id: target_device_id,
            command,
        });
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
        supports_transfer_command: true,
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
        let next_tracks: Vec<ProvidedTrack> = snap
            .next_tracks
            .iter()
            .enumerate()
            .take(20)
            .map(|(i, id)| ProvidedTrack {
                uri: track_uri(id, false),
                uid: (i + 1).to_string(),
                provider: "context".into(),
                ..Default::default()
            })
            .collect();
        let ctx_uri = snap
            .context_uri
            .clone()
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| uri.clone());
        let playback_id = hex_id(&snap.track_id, started_playing_at);
        let session_id = hex_id(session.device_id(), started_playing_at);
        PlayerState {
            timestamp: ts as i64,
            context_uri: ctx_uri.clone(),
            context_url: format!("context://{ctx_uri}"),
            play_origin: MessageField::some(PlayOrigin {
                feature_identifier: "featherspot".into(),
                feature_version: env!("CARGO_PKG_VERSION").into(),
                view_uri: ctx_uri,
                device_identifier: session.device_id().to_owned(),
                ..Default::default()
            }),
            index: MessageField::some(ContextIndex {
                page: 0,
                track: 0,
                ..Default::default()
            }),
            track: MessageField::some(provided),
            next_tracks,
            playback_id,
            playback_speed: if snap.playing {
                f64::from(snap.speed)
            } else {
                0.0
            },
            position_as_of_timestamp: snap.position_ms as i64,
            position: snap.position_ms as i64,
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

    let transfer_data = if let Some(snap) = snapshot.filter(|s| !s.track_id.is_empty() && is_active)
    {
        let uri = track_uri(&snap.track_id, snap.is_episode);
        let gid = SpotifyId::from_base62(&snap.track_id)
            .ok()
            .map(|id| id.to_raw().to_vec());
        let ctx_track = ContextTrack {
            uri: Some(uri.clone()),
            uid: Some("0".into()),
            gid,
            ..Default::default()
        };
        let queued_tracks: Vec<ContextTrack> = snap
            .next_tracks
            .iter()
            .enumerate()
            .take(20)
            .map(|(i, id)| ContextTrack {
                uri: Some(track_uri(id, false)),
                uid: Some((i + 1).to_string()),
                gid: SpotifyId::from_base62(id).ok().map(|s| s.to_raw().to_vec()),
                ..Default::default()
            })
            .collect();
        let mut page_tracks = Vec::with_capacity(1 + queued_tracks.len());
        page_tracks.push(ctx_track.clone());
        page_tracks.extend(queued_tracks.iter().cloned());
        let ctx_uri = snap
            .context_uri
            .clone()
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| uri.clone());
        let session_id = hex_id(session.device_id(), started_playing_at);
        let ts_proto = TransferState {
            options: MessageField::some(TransferOptionsProto {
                shuffling_context: Some(snap.shuffle),
                repeating_context: Some(snap.repeat_context),
                repeating_track: Some(snap.repeat_track),
                ..Default::default()
            }),
            playback: MessageField::some(Playback {
                timestamp: Some(ts as i64),
                position_as_of_timestamp: Some(snap.position_ms.min(i32::MAX as u64) as i32),
                playback_speed: Some(if snap.playing {
                    f64::from(snap.speed)
                } else {
                    0.0
                }),
                is_paused: Some(!snap.playing),
                current_track: MessageField::some(ctx_track),
                ..Default::default()
            }),
            current_session: MessageField::some(TransferSession {
                play_origin: MessageField::some(TransferPlayOrigin {
                    feature_identifier: Some("featherspot".into()),
                    feature_version: Some(env!("CARGO_PKG_VERSION").into()),
                    view_uri: Some(ctx_uri.clone()),
                    device_identifier: Some(session.device_id().to_owned()),
                    ..Default::default()
                }),
                context: MessageField::some(TransferContext {
                    uri: Some(ctx_uri.clone()),
                    url: Some(format!("context://{ctx_uri}")),
                    pages: vec![TransferContextPage {
                        tracks: page_tracks,
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                current_uid: Some("0".into()),
                original_session_id: Some(session_id),
                ..Default::default()
            }),
            queue: MessageField::some(TransferQueue {
                tracks: queued_tracks,
                ..Default::default()
            }),
            ..Default::default()
        };
        ts_proto.write_to_bytes().unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut req = PutStateRequest {
        device: MessageField::some(Device {
            device_info: MessageField::some(device_info),
            player_state: MessageField::some(player_state),
            private_device_info: MessageField::some(PrivateDeviceInfo {
                platform: platform_name().to_owned(),
                ..Default::default()
            }),
            transfer_data,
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

fn device_type_label(kind: DeviceType) -> &'static str {
    match kind {
        DeviceType::COMPUTER => "Computer",
        DeviceType::TABLET => "Tablet",
        DeviceType::SMARTPHONE => "Smartphone",
        DeviceType::SPEAKER => "Speaker",
        DeviceType::TV => "TV",
        DeviceType::AVR => "Receiver",
        DeviceType::STB => "Set-top box",
        DeviceType::AUDIO_DONGLE => "Audio dongle",
        DeviceType::GAME_CONSOLE => "Game console",
        DeviceType::CAST_VIDEO | DeviceType::CAST_AUDIO => "Cast",
        DeviceType::AUTOMOBILE => "Car",
        DeviceType::SMARTWATCH => "Watch",
        DeviceType::CHROMEBOOK => "Chromebook",
        _ => "Device",
    }
}

fn devices_from_cluster(cluster: &Cluster, self_id: &str) -> Vec<ConnectDevice> {
    let mut devices: Vec<ConnectDevice> = cluster
        .device
        .iter()
        .filter_map(|(id, info)| {
            let hidden = info
                .capabilities
                .as_ref()
                .is_some_and(|c| c.hidden || c.connect_disabled);
            if hidden || info.name.is_empty() {
                return None;
            }
            let dev_id = if info.device_id.is_empty() {
                id.clone()
            } else {
                info.device_id.clone()
            };
            let is_self = dev_id == self_id || id == self_id;
            let is_active = !cluster.active_device_id.is_empty()
                && (cluster.active_device_id == dev_id || cluster.active_device_id == *id);
            let kind = info
                .device_type
                .enum_value()
                .map_or("Device", device_type_label)
                .to_owned();
            Some(ConnectDevice {
                id: dev_id,
                name: info.name.clone(),
                kind,
                is_active,
                is_self,
            })
        })
        .collect();
    devices.sort_by(|a, b| {
        b.is_self
            .cmp(&a.is_self)
            .then_with(|| b.is_active.cmp(&a.is_active))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    devices
}

fn parse_spotify_track_uri(uri: &str) -> Option<String> {
    let id = uri.strip_prefix("spotify:track:")?;
    crate::is_spotify_id(id).then(|| id.to_owned())
}

fn extract_context_track_id(
    track: &librespot_protocol::context_track::ContextTrack,
) -> Option<String> {
    if let Some(uri) = track.uri.as_deref()
        && let Some(id) = parse_spotify_track_uri(uri)
    {
        return Some(id);
    }
    if let Some(gid) = track.gid.as_deref()
        && let Ok(sp_id) = SpotifyId::from_raw(gid)
        && let Ok(b62) = sp_id.to_base62()
    {
        return Some(b62);
    }
    None
}

async fn resolve_transfer_tracks(session: &Session, ids: &[String]) -> Vec<ModelTrack> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids.iter().take(25) {
        let Ok(sp_id) = SpotifyId::from_base62(id) else {
            continue;
        };
        let uri = SpotifyUri::Track { id: sp_id };
        if let Ok(ls) = LsTrack::get(session, &uri).await
            && let Some(track) = crate::spclient::ls_track_to_model(ls)
        {
            out.push(track);
        }
    }
    out
}

async fn resolve_single_track(
    session: &Session,
    id: &str,
    cache: &mut Option<(String, ModelTrack)>,
) -> Option<ModelTrack> {
    if let Some((cached_id, track)) = cache
        && cached_id == id
    {
        return Some(track.clone());
    }
    let sp_id = SpotifyId::from_base62(id).ok()?;
    let uri = SpotifyUri::Track { id: sp_id };
    let ls = LsTrack::get(session, &uri).await.ok()?;
    let track = crate::spclient::ls_track_to_model(ls)?;
    *cache = Some((id.to_owned(), track.clone()));
    Some(track)
}

async fn extract_remote_state(
    session: &Session,
    cluster: &Cluster,
    track_cache: &mut Option<(String, ModelTrack)>,
) -> Option<RemoteConnectState> {
    if cluster.active_device_id.is_empty() || cluster.active_device_id == session.device_id() {
        return None;
    }
    let ps = cluster.player_state.as_ref()?;
    let track_pb = ps.track.as_ref()?;
    let id = parse_spotify_track_uri(&track_pb.uri)?;
    let base_pos = ps.position_as_of_timestamp.max(0) as u64;
    let is_playing = ps.is_playing && !ps.is_paused;
    let elapsed = if is_playing && ps.timestamp > 0 {
        now_ms().saturating_sub(ps.timestamp as u64)
    } else {
        0
    };
    let pos = base_pos.saturating_add(elapsed);
    let device_name = cluster
        .device
        .get(&cluster.active_device_id)
        .map_or_else(String::new, |d| d.name.clone());
    let track = resolve_single_track(session, &id, track_cache).await;
    let opts = ps.options.as_ref();
    Some(RemoteConnectState {
        device_id: cluster.active_device_id.clone(),
        device_name,
        track_id: id,
        track,
        playing: is_playing,
        position_ms: pos,
        duration_ms: ps.duration.max(0) as u64,
        shuffle: opts.is_some_and(|o| o.shuffling_context),
        repeat_context: opts.is_some_and(|o| o.repeating_context),
        repeat_track: opts.is_some_and(|o| o.repeating_track),
        updated_at: Instant::now(),
    })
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
    let mut cluster_sub = match session
        .dealer()
        .add_listen_for("hm://connect-state/v1/cluster")
    {
        Ok(sub) => sub,
        Err(e) => {
            log::warn!("Spotify Connect: failed to subscribe to cluster: {e}");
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
    let mut last_devices: Vec<ConnectDevice> = Vec::new();
    let mut last_cluster_playback: Option<(String, u64, bool)> = None;
    let mut active_remote_id: Option<String> = None;
    let mut track_cache: Option<(String, ModelTrack)> = None;
    let flush_sleep = tokio::time::sleep(Duration::from_secs(3600));
    tokio::pin!(flush_sleep);

    let emit_cluster = |cluster: &Cluster,
                        last_devices: &mut Vec<ConnectDevice>,
                        cmd_tx: &mpsc::UnboundedSender<ConnectCommand>| {
        let next = devices_from_cluster(cluster, session.device_id());
        if next != *last_devices {
            *last_devices = next.clone();
            let _ = cmd_tx.send(ConnectCommand::Devices(next));
        }
    };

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
                    match session.spclient().put_connect_state_request(&req).await {
                        Err(e) => {
                            log::warn!("Spotify Connect: initial put_state failed: {e}");
                            pending_reason = Some(reason);
                            flush_sleep.as_mut().reset(tokio::time::Instant::now() + RATE_LIMIT_RETRY);
                        }
                        Ok(bytes) => {
                            log::info!("Spotify Connect: registered as '{device_name}'");
                            if let Ok(cluster) = Cluster::parse_from_bytes(&bytes) {
                                emit_cluster(&cluster, &mut last_devices, &cmd_tx);
                                let remote =
                                    extract_remote_state(&session, &cluster, &mut track_cache)
                                        .await;
                                if let Some(ref r) = remote {
                                    active_remote_id = Some(r.device_id.clone());
                                    last_cluster_playback =
                                        Some((r.track_id.clone(), r.position_ms, r.playing));
                                } else {
                                    active_remote_id = None;
                                }
                                let _ = cmd_tx.send(ConnectCommand::RemoteState(remote.map(Box::new)));
                            }
                            pending_reason = None;
                            if let Some(snap) = latest.clone() {
                                published = Some(Published { snapshot: snap, at: last_put });
                            }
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
            msg = next_sub(&mut cluster_sub) => {
                let Some(msg) = msg else { break; };
                if let Ok(update) = Message::from_raw::<ClusterUpdate>(msg)
                    && let Some(cluster) = update.cluster.as_ref()
                {
                    emit_cluster(cluster, &mut last_devices, &cmd_tx);
                    let remote =
                        extract_remote_state(&session, cluster, &mut track_cache).await;
                    if let Some(ref r) = remote {
                        active_remote_id = Some(r.device_id.clone());
                        last_cluster_playback =
                            Some((r.track_id.clone(), r.position_ms, r.playing));
                    } else if cluster.active_device_id.is_empty()
                        || cluster.active_device_id == session.device_id()
                    {
                        active_remote_id = None;
                    }
                    let _ = cmd_tx.send(ConnectCommand::RemoteState(remote.map(Box::new)));
                    if active
                        && !cluster.active_device_id.is_empty()
                        && cluster.active_device_id != session.device_id()
                    {
                        active = false;
                        let _ = cmd_tx.send(ConnectCommand::Yielded);
                    }
                }
            }
            req = req_rx.recv() => {
                let Some((request, reply_tx)) = req else { break; };
                log::info!(
                    "Spotify Connect: incoming command '{}' from {}",
                    request.command,
                    request.sent_by_device_id
                );
                match &request.command {
                    Command::Transfer(tcmd) => {
                        let mut track_ids: Vec<String> = Vec::new();
                        let mut position_ms: u64 = 0;
                        let mut playing = true;
                        let mut shuffle = None;
                        let mut repeat_context = None;
                        let mut repeat_track = None;

                        if let Some(data) = &tcmd.data {
                            if let Some(opts) = data.options.as_ref() {
                                shuffle = opts.shuffling_context;
                                repeat_context = opts.repeating_context;
                                repeat_track = opts.repeating_track;
                            }
                            if let Some(pb) = data.playback.as_ref() {
                                let paused = pb.is_paused.unwrap_or(false);
                                playing = !paused;
                                let base_pos = pb.position_as_of_timestamp.unwrap_or(0).max(0) as u64;
                                let elapsed = if !paused
                                    && let Some(ts) = pb.timestamp
                                    && ts > 0
                                {
                                    now_ms().saturating_sub(ts as u64)
                                } else {
                                    0
                                };
                                position_ms = base_pos.saturating_add(elapsed);
                                if let Some(cur) = pb.current_track.as_ref()
                                    && let Some(id) = extract_context_track_id(cur)
                                {
                                    track_ids.push(id);
                                }
                            }
                            if let Some(q) = data.queue.as_ref() {
                                for item in &q.tracks {
                                    if let Some(id) = extract_context_track_id(item)
                                        && !track_ids.contains(&id)
                                    {
                                        track_ids.push(id);
                                    }
                                }
                            }
                        }
                        if track_ids.is_empty()
                            && let Some((id, pos, is_playing)) = last_cluster_playback.clone()
                        {
                            track_ids.push(id);
                            if position_ms == 0 {
                                position_ms = pos;
                            }
                            playing = is_playing;
                        }

                        last_cmd = Some(LastCommand {
                            device_id: request.sent_by_device_id.clone(),
                            message_id: request.message_id,
                        });
                        active = true;
                        started_playing_at = now_ms();
                        let _ = reply_tx.send(Reply::Success);

                        let tracks = resolve_transfer_tracks(&session, &track_ids).await;
                        log::info!(
                            "Spotify Connect: transfer resolved {}/{} tracks (pos={}ms, playing={})",
                            tracks.len(),
                            track_ids.len(),
                            position_ms,
                            playing
                        );
                        let _ = cmd_tx.send(ConnectCommand::Transfer(ConnectTransfer {
                            tracks,
                            position: Duration::from_millis(position_ms),
                            playing,
                            shuffle,
                            repeat_context,
                            repeat_track,
                        }));
                    }
                    Command::Play(pcmd) => {
                        let mut track_ids: Vec<String> = Vec::new();
                        if let Some(uri) = pcmd
                            .options
                            .skip_to
                            .as_ref()
                            .and_then(|s| s.track_uri.as_deref())
                            && let Some(id) = parse_spotify_track_uri(uri)
                        {
                            track_ids.push(id);
                        }
                        if track_ids.is_empty()
                            && let Some(uri) = pcmd.context.uri.as_deref()
                            && let Some(id) = parse_spotify_track_uri(uri)
                        {
                            track_ids.push(id);
                        }
                        if track_ids.is_empty() {
                            let _ = reply_tx.send(Reply::Unanswered);
                        } else {
                            last_cmd = Some(LastCommand {
                                device_id: request.sent_by_device_id.clone(),
                                message_id: request.message_id,
                            });
                            active = true;
                            started_playing_at = now_ms();
                            let _ = reply_tx.send(Reply::Success);
                            let tracks = resolve_transfer_tracks(&session, &track_ids).await;
                            let pos_ms = u64::from(pcmd.options.seek_to.unwrap_or(0));
                            let _ = cmd_tx.send(ConnectCommand::Transfer(ConnectTransfer {
                                tracks,
                                position: Duration::from_millis(pos_ms),
                                playing: !pcmd.options.initially_paused.unwrap_or(false),
                                shuffle: None,
                                repeat_context: None,
                                repeat_track: None,
                            }));
                        }
                    }
                    _ => {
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
                                            emit_cluster(&cluster, &mut last_devices, &cmd_tx);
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
                    Some(Control::Transfer { target_id, position_ms }) => {
                        if ready && !target_id.is_empty() {
                            if active
                                && target_id != session.device_id()
                                && let Some(mut snap) = latest.clone()
                            {
                                if let Some(pos) = position_ms {
                                    snap.position_ms = pos;
                                }
                                let req = build_put_state(
                                    &session,
                                    &device_name,
                                    Some(&snap),
                                    PutStateReason::PLAYER_STATE_CHANGED,
                                    true,
                                    started_playing_at,
                                    last_cmd.as_ref(),
                                );
                                let _ = session.spclient().put_connect_state_request(&req).await;
                            }
                            let from = if active {
                                session.device_id()
                            } else {
                                active_remote_id
                                    .as_deref()
                                    .unwrap_or_else(|| session.device_id())
                            };
                            if let Err(e) = session.spclient().transfer(from, &target_id, None).await {
                                log::warn!("Spotify Connect: transfer to {target_id} failed: {e}");
                            } else {
                                if target_id != session.device_id() {
                                    active = false;
                                    if let Some(pos) = position_ms.filter(|&p| p > 2000) {
                                        let sess = session.clone();
                                        let target = target_id.clone();
                                        tokio::spawn(async move {
                                            tokio::time::sleep(Duration::from_millis(600)).await;
                                            let endpoint = format!(
                                                "/connect-state/v1/player/command/from/{}/to/{target}",
                                                sess.device_id()
                                            );
                                            let body = serde_json::json!({
                                                "command": {
                                                    "endpoint": "seek_to",
                                                    "value": pos + 600,
                                                }
                                            })
                                            .to_string();
                                            let _ = sess
                                                .spclient()
                                                .request(
                                                    &reqwest::Method::POST,
                                                    &endpoint,
                                                    None,
                                                    Some(body.as_bytes()),
                                                )
                                                .await;
                                        });
                                    }
                                }
                                log::info!("Spotify Connect: transferred playback to {target_id}");
                            }
                        }
                    }
                    Some(Control::RemoteCommand { target_id, command }) => {
                        if ready && !target_id.is_empty() {
                            let endpoint = format!(
                                "/connect-state/v1/player/command/from/{}/to/{target_id}",
                                session.device_id()
                            );
                            let name = command
                                .get("endpoint")
                                .and_then(|v| v.as_str())
                                .unwrap_or("?");
                            let body = serde_json::json!({ "command": command }).to_string();
                            match session
                                .spclient()
                                .request(
                                    &reqwest::Method::POST,
                                    &endpoint,
                                    None,
                                    Some(body.as_bytes()),
                                )
                                .await
                            {
                                Ok(_) => log::info!(
                                    "Spotify Connect: sent remote command '{name}' to {target_id}"
                                ),
                                Err(e) => log::warn!(
                                    "Spotify Connect: remote command '{name}' to {target_id} failed: {e}"
                                ),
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
            context_uri: None,
            next_tracks: Vec::new(),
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

    #[test]
    fn devices_from_cluster_sorts_self_and_active_first_and_skips_hidden() {
        let mut cluster = Cluster::new();
        cluster.active_device_id = "dev-phone".into();
        cluster.device.insert(
            "dev-self".into(),
            DeviceInfo {
                device_id: "dev-self".into(),
                name: "featherspot".into(),
                device_type: EnumOrUnknown::new(DeviceType::COMPUTER),
                ..Default::default()
            },
        );
        cluster.device.insert(
            "dev-phone".into(),
            DeviceInfo {
                device_id: "dev-phone".into(),
                name: "Galaxy M34".into(),
                device_type: EnumOrUnknown::new(DeviceType::SMARTPHONE),
                ..Default::default()
            },
        );
        cluster.device.insert(
            "dev-hidden".into(),
            DeviceInfo {
                device_id: "dev-hidden".into(),
                name: "Hidden".into(),
                capabilities: MessageField::some(Capabilities {
                    hidden: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );

        let list = devices_from_cluster(&cluster, "dev-self");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "featherspot");
        assert!(list[0].is_self);
        assert!(!list[0].is_active);
        assert_eq!(list[1].name, "Galaxy M34");
        assert!(list[1].is_active);
        assert_eq!(list[1].kind, "Smartphone");
    }

    #[test]
    fn parse_spotify_track_uri_validates_prefix_and_id() {
        assert_eq!(
            parse_spotify_track_uri("spotify:track:4cOdK2wGLETKBW3PvgPWqT").as_deref(),
            Some("4cOdK2wGLETKBW3PvgPWqT")
        );
        assert_eq!(
            parse_spotify_track_uri("spotify:episode:4cOdK2wGLETKBW3PvgPWqT"),
            None
        );
        assert_eq!(parse_spotify_track_uri("spotify:track:short"), None);
        assert_eq!(parse_spotify_track_uri(""), None);
    }

    #[test]
    fn extract_context_track_id_reads_uri_and_raw_gid_fallback() {
        let base62 = "4cOdK2wGLETKBW3PvgPWqT";
        let by_uri = ContextTrack {
            uri: Some(format!("spotify:track:{base62}")),
            ..Default::default()
        };
        assert_eq!(extract_context_track_id(&by_uri).as_deref(), Some(base62));

        let raw = SpotifyId::from_base62(base62).unwrap().to_raw().to_vec();
        let by_gid = ContextTrack {
            gid: Some(raw),
            ..Default::default()
        };
        assert_eq!(extract_context_track_id(&by_gid).as_deref(), Some(base62));

        let empty = ContextTrack::default();
        assert_eq!(extract_context_track_id(&empty), None);
    }

    #[test]
    fn remote_connect_state_current_position_advances_and_clamps() {
        let now = Instant::now();
        let playing = RemoteConnectState {
            device_id: "remote-1".into(),
            device_name: "Spotify".into(),
            track_id: "4cOdK2wGLETKBW3PvgPWqT".into(),
            track: None,
            playing: true,
            position_ms: 10_000,
            duration_ms: 15_000,
            shuffle: false,
            repeat_context: false,
            repeat_track: false,
            updated_at: now - Duration::from_secs(2),
        };
        let pos = playing.current_position();
        assert!(pos >= Duration::from_secs(12));
        assert!(pos <= Duration::from_secs(15));

        let clamped = RemoteConnectState {
            updated_at: now - Duration::from_secs(30),
            ..playing.clone()
        };
        assert_eq!(clamped.current_position(), Duration::from_secs(15));

        let paused = RemoteConnectState {
            playing: false,
            updated_at: now - Duration::from_secs(10),
            ..playing
        };
        assert_eq!(paused.current_position(), Duration::from_secs(10));
    }

    #[test]
    fn hex_id_produces_32_lowercase_hex_chars() {
        let id = hex_id("4cOdK2wGLETKBW3PvgPWqT", 1_700_000_000_000);
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(id, hex_id("4cOdK2wGLETKBW3PvgPWqT", 1_700_000_000_001));
    }

    #[test]
    fn translate_command_maps_playback_and_option_commands() {
        let parse = |json: &str| serde_json::from_str::<Command>(json).unwrap();

        assert!(matches!(
            translate_command(&parse(r#"{"endpoint":"pause","logging_params":{}}"#)).as_slice(),
            [ConnectCommand::Pause]
        ));
        assert!(matches!(
            translate_command(&parse(r#"{"endpoint":"resume","logging_params":{}}"#)).as_slice(),
            [ConnectCommand::Play]
        ));
        assert!(matches!(
            translate_command(&parse(r#"{"endpoint":"skip_next","logging_params":{}}"#)).as_slice(),
            [ConnectCommand::Next]
        ));
        assert!(matches!(
            translate_command(&parse(r#"{"endpoint":"skip_prev","logging_params":{}}"#)).as_slice(),
            [ConnectCommand::Previous]
        ));
        assert!(matches!(
            translate_command(&parse(
                r#"{"endpoint":"seek_to","value":42000,"position":0,"logging_params":{}}"#
            ))
            .as_slice(),
            [ConnectCommand::SeekTo(d)] if *d == Duration::from_millis(42_000)
        ));
        assert!(matches!(
            translate_command(&parse(
                r#"{"endpoint":"set_shuffling_context","value":true,"logging_params":{}}"#
            ))
            .as_slice(),
            [ConnectCommand::SetShuffle(true)]
        ));
        assert!(matches!(
            translate_command(&parse(
                r#"{"endpoint":"set_options","shuffling_context":true,"repeating_context":true,"repeating_track":false,"logging_params":{}}"#
            ))
            .as_slice(),
            [
                ConnectCommand::SetShuffle(true),
                ConnectCommand::SetRepeat {
                    context: true,
                    track: false
                }
            ]
        ));
    }
}
