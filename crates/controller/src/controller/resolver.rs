//! The stream resolver behind `Controller`: always `YtDlpResolver` in the app, and
//! replaceable in integration tests (`test-support`) so playback can run end to end against
//! a local HTTP server without touching YouTube.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};
#[cfg(feature = "test-support")]
use std::{future::Future, pin::Pin};

use featherplay_core::model::TrackId;
use featherplay_core::sync::RwLockExt;
use featherplay_streams::{
    Ahead, Quality, ResolveError, ResolvedStream, StreamResolver, Via, YtDlpResolver,
};
use featherspot_spotify::SpotifyClient;
use tokio::sync::Notify;

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub type ResolveFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ResolvedStream, ResolveError>> + Send + 'a>>;

/// Test-only stand-in for `YtDlpResolver`, wired into `Controller` via
/// `Controller::start_with_test_resolver`.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub trait TestResolver: Send + Sync {
    fn resolve<'a>(&'a self, id: &'a TrackId) -> ResolveFuture<'a>;
    fn resolve_ahead<'a>(
        &'a self,
        id: &'a TrackId,
        _urgent: &'a Notify,
        _ahead: Ahead,
    ) -> ResolveFuture<'a> {
        self.resolve(id)
    }
    fn refused(&self, id: &TrackId, url: &str, at_byte: u64);
    fn usable(&self, url: &str) -> bool;
    fn health_epoch(&self) -> u64;
}

#[cfg(all(test, feature = "test-support"))]
#[derive(Default)]
pub(super) struct Offline {
    pub(super) refusals: std::sync::Mutex<Vec<(TrackId, String, u64)>>,
}

#[cfg(all(test, feature = "test-support"))]
impl TestResolver for Offline {
    fn resolve(&self, _: &TrackId) -> ResolveFuture<'_> {
        Box::pin(std::future::pending())
    }

    fn refused(&self, id: &TrackId, url: &str, at_byte: u64) {
        self.refusals
            .lock()
            .unwrap()
            .push((id.clone(), url.to_owned(), at_byte));
    }

    fn usable(&self, _: &str) -> bool {
        true
    }

    fn health_epoch(&self) -> u64 {
        0
    }
}

#[derive(Clone)]
pub(super) enum Resolver {
    Live {
        ytdlp: Arc<YtDlpResolver>,
        spotify: Arc<RwLock<Option<SpotifyClient>>>,
        tmp_dir: PathBuf,
    },
    #[cfg(feature = "test-support")]
    Fake(Arc<dyn TestResolver>),
}

impl Resolver {
    pub(super) fn live(ytdlp: Arc<YtDlpResolver>, tmp_dir: PathBuf) -> Self {
        Self::Live {
            ytdlp,
            spotify: Arc::new(RwLock::new(None)),
            tmp_dir,
        }
    }

    pub(super) fn set_spotify(&self, client: Option<SpotifyClient>) {
        match self {
            Self::Live { spotify, .. } => *spotify.write_or_recover() = client,
            #[cfg(feature = "test-support")]
            Self::Fake(_) => {}
        }
    }

    fn spotify_client(&self) -> Option<(SpotifyClient, PathBuf)> {
        match self {
            Self::Live {
                spotify, tmp_dir, ..
            } => spotify
                .read_or_recover()
                .clone()
                .map(|c| (c, tmp_dir.clone())),
            #[cfg(feature = "test-support")]
            Self::Fake(_) => None,
        }
    }

    pub(super) fn station(&self, id: TrackId) -> featherplay_audio::LiveSource {
        let resolver = self.clone();
        Box::new(move || {
            let (resolver, id) = (resolver.clone(), id.clone());
            Box::pin(async move {
                match resolver {
                    Self::Live { ytdlp: r, .. } => r.resolve_live(&id).await,
                    #[cfg(feature = "test-support")]
                    Self::Fake(_) => std::future::pending().await,
                }
            })
        })
    }

    pub(super) async fn resolve(&self, id: &TrackId) -> Result<ResolvedStream, ResolveError> {
        if featherspot_spotify::is_spotify_id(&id.0)
            && let Some((client, tmp_dir)) = self.spotify_client()
        {
            let stream = client
                .resolve_stream(&id.0, false, &tmp_dir)
                .await
                .map_err(|e| {
                    if e.contains("no playable") || e.contains("Premium") {
                        ResolveError::Unavailable(e)
                    } else {
                        ResolveError::Network(e)
                    }
                })?;
            return Ok(ResolvedStream {
                url: stream.file_url,
                mime: stream.mime,
                itag: 0,
                bitrate_kbps: 320,
                content_length: Some(stream.content_length),
                expires_at: SystemTime::now() + Duration::from_secs(24 * 3600),
                duration: stream.duration,
                available_at: None,
                video_title: None,
                first_tag: None,
                loudness_db: stream.loudness_db,
                hls: None,
                via: Via::NativeTv,
            });
        }
        match self {
            Self::Live { ytdlp: r, .. } => StreamResolver::resolve(r.as_ref(), id).await,
            #[cfg(feature = "test-support")]
            Self::Fake(f) => f.resolve(id).await,
        }
    }

    pub(super) async fn resolve_for_play(
        &self,
        id: &TrackId,
        session: Option<u64>,
        ahead: Option<(&Notify, Ahead)>,
    ) -> Result<ResolvedStream, ResolveError> {
        if featherspot_spotify::is_spotify_id(&id.0) && self.spotify_client().is_some() {
            return self.resolve(id).await;
        }
        match self {
            Self::Live { ytdlp: r, .. } => r.resolve_for_play(id, session, ahead).await,
            #[cfg(feature = "test-support")]
            Self::Fake(f) => match ahead {
                Some((urgent, ahead)) => f.resolve_ahead(id, urgent, ahead).await,
                None => f.resolve(id).await,
            },
        }
    }

    pub(super) fn refused(&self, id: &TrackId, url: &str, at_byte: u64) {
        if url.starts_with("file://") {
            return;
        }
        match self {
            Self::Live { ytdlp: r, .. } => r.refused(id, url, at_byte),
            #[cfg(feature = "test-support")]
            Self::Fake(f) => f.refused(id, url, at_byte),
        }
    }

    pub(super) fn usable(&self, url: &str) -> bool {
        if url.starts_with("file://") {
            return true;
        }
        match self {
            Self::Live { ytdlp: r, .. } => r.usable(url),
            #[cfg(feature = "test-support")]
            Self::Fake(f) => f.usable(url),
        }
    }

    pub(super) fn health_epoch(&self) -> u64 {
        match self {
            Self::Live { ytdlp: r, .. } => r.health_epoch(),
            #[cfg(feature = "test-support")]
            Self::Fake(f) => f.health_epoch(),
        }
    }

    pub(super) fn take_fallback_reason(&self, id: &TrackId) -> Option<String> {
        match self {
            Self::Live { ytdlp: r, .. } => r.take_fallback_reason(id),
            #[cfg(feature = "test-support")]
            Self::Fake(_) => None,
        }
    }

    pub(super) fn waits_for_helpers(&self, id: &TrackId) -> bool {
        if featherspot_spotify::is_spotify_id(&id.0) {
            return false;
        }
        match self {
            Self::Live { ytdlp: r, .. } => r.waits_for_helpers(id),
            #[cfg(feature = "test-support")]
            Self::Fake(_) => false,
        }
    }

    pub(super) fn helpers_tried(&self) -> bool {
        match self {
            Self::Live { ytdlp: r, .. } => r.helpers_tried(),
            #[cfg(feature = "test-support")]
            Self::Fake(_) => true,
        }
    }

    pub(super) fn helpers_installed(&self) -> bool {
        match self {
            Self::Live { ytdlp: r, .. } => r.helpers_installed(),
            #[cfg(feature = "test-support")]
            Self::Fake(_) => true,
        }
    }

    pub(super) async fn update_helpers(&self) -> bool {
        match self {
            Self::Live { ytdlp: r, .. } => r.update_helpers().await,
            #[cfg(feature = "test-support")]
            Self::Fake(_) => false,
        }
    }

    pub(super) async fn update_daily(&self) -> bool {
        match self {
            Self::Live { ytdlp: r, .. } => r.update_daily().await,
            #[cfg(feature = "test-support")]
            Self::Fake(_) => false,
        }
    }

    pub(super) async fn install_helpers(&self) -> Result<(), ResolveError> {
        match self {
            Self::Live { ytdlp: r, .. } => r.install_helpers().await,
            #[cfg(feature = "test-support")]
            Self::Fake(_) => Ok(()),
        }
    }

    pub(super) fn route_changed(&self) {
        match self {
            Self::Live { ytdlp: r, .. } => r.route_changed(),
            #[cfg(feature = "test-support")]
            Self::Fake(_) => {}
        }
    }

    pub(super) fn set_quality(&self, q: Quality) {
        match self {
            Self::Live { ytdlp: r, .. } => r.set_quality(q),
            #[cfg(feature = "test-support")]
            Self::Fake(_) => {}
        }
    }
}
