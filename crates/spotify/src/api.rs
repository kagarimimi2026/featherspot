//! Spotify Web API client + `librespot` session wrapper implementing the catalog operations
//! used by `featherplay-controller`.

use std::fmt;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use featherplay_core::model::{AlbumId, ArtistId, LikeStatus, PlaylistId, Track, TrackId};
use featherplay_core::radio::RadioPage;
use featherplay_ytm::api::LibraryRead;
use featherplay_ytm::{
    AccountIdentity, AccountInfo, Added, Album, AlbumSummary, ApiError, Artist, ArtistSummary,
    Charts, HistoryDay, HomeFeed, HomeItem, HomeShelf, Identity, LinkedTrack, MoodPage,
    MoodSection, Playlist, PlaylistPrivacy, PlaylistRemove, PlaylistSummary, SearchFilter,
    SearchResults, SearchSuggestions,
};
use librespot_core::Session;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;

use crate::auth::{self, OAuthResult, StoredCredentials};
use crate::convert::{
    SpAlbumFull, SpAlbumSimple, SpArtist, SpCategory, SpPage, SpPlaylistFull, SpPlaylistSimple,
    SpPlaylistTrackItem, SpSearchResponse, SpShowSimple, SpTrack, SpUser, build_artist,
    categories_to_moods, shelf,
};
use crate::stream::{SpotifyStream, resolve_audio};

const API_BASE: &str = "https://api.spotify.com/v1";

struct OAuthTokenState {
    access_token: Option<String>,
    expires_at: Instant,
    refresh_token: Option<String>,
}

/// Connected Spotify client holding a live `librespot` session and cached account info.
#[derive(Clone)]
pub struct SpotifyClient {
    session: Arc<Session>,
    user_id: Arc<RwLock<Option<String>>>,
    oauth: Arc<Mutex<OAuthTokenState>>,
}

impl fmt::Debug for SpotifyClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpotifyClient")
            .field("connected", &!self.session.is_invalid())
            .finish()
    }
}

impl SpotifyClient {
    pub fn from_session(session: Session) -> Self {
        Self::new(session, None, None)
    }

    pub fn from_oauth(res: OAuthResult) -> (Self, StoredCredentials) {
        let refresh = res.stored.refresh_token.clone();
        let client = Self::new(res.session, Some(res.access_token), refresh);
        (client, res.stored)
    }

    fn new(session: Session, access_token: Option<String>, refresh_token: Option<String>) -> Self {
        let username = session.username();
        let initial = (!username.is_empty()).then_some(username);
        let expires_at = if access_token.is_some() {
            Instant::now() + Duration::from_secs(3300)
        } else {
            Instant::now()
        };
        Self {
            session: Arc::new(session),
            user_id: Arc::new(RwLock::new(initial)),
            oauth: Arc::new(Mutex::new(OAuthTokenState {
                access_token,
                expires_at,
                refresh_token,
            })),
        }
    }

    pub async fn connect_stored(stored: &StoredCredentials) -> Result<Self, ApiError> {
        let session = auth::connect_stored(stored).await.map_err(|e| {
            if e.contains("BadCredentials") || e.contains("expired") || e.contains("401") {
                ApiError::AuthExpired
            } else {
                ApiError::Network(e)
            }
        })?;
        Ok(Self::new(session, None, stored.refresh_token.clone()))
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Stable non-empty identity key for caching per-account library/folders.
    pub fn account_key(&self) -> String {
        self.user_id
            .read()
            .ok()
            .and_then(|g| g.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "spotify".into())
    }

    /// Resolves and decrypts a Spotify track or episode to a local Ogg/Vorbis file.
    pub async fn resolve_stream(
        &self,
        id: &str,
        is_episode: bool,
        tmp_dir: &Path,
    ) -> Result<SpotifyStream, String> {
        resolve_audio(&self.session, id, is_episode, tmp_dir).await
    }

    async fn token(&self) -> Result<String, ApiError> {
        let mut state = self.oauth.lock().await;
        if let Some(tok) = &state.access_token
            && Instant::now() + Duration::from_secs(60) < state.expires_at
        {
            return Ok(tok.clone());
        }
        if let Some(refresh) = state.refresh_token.clone() {
            match auth::refresh_oauth_token(&refresh).await {
                Ok((access, next_refresh, ttl)) => {
                    state.access_token = Some(access.clone());
                    state.expires_at = Instant::now() + ttl;
                    if let Some(nr) = next_refresh {
                        state.refresh_token = Some(nr);
                    }
                    return Ok(access);
                }
                Err(e) => {
                    log::warn!("spotify oauth refresh failed, falling back to login5: {e}");
                }
            }
        }
        drop(state);
        auth::bearer_token(&self.session).await.map_err(|e| {
            log::warn!("spotify login5 token failed: {e}");
            if e.contains("NoStoredCredentials") || e.contains("FaultyRequest") {
                ApiError::AuthExpired
            } else {
                ApiError::Network(e)
            }
        })
    }

    async fn get_json<T: DeserializeOwned>(&self, path_and_query: &str) -> Result<T, ApiError> {
        let token = self.token().await?;
        let url = if path_and_query.starts_with("https://") {
            path_and_query.to_owned()
        } else {
            format!("{API_BASE}{path_and_query}")
        };
        let resp = featherplay_proxy::shared_api_client()
            .get(&url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| ApiError::Network(format!("error sending request: {e}")))?;
        let res = parse_response(resp).await;
        if let Err(ref e) = res {
            log::warn!("spotify GET {path_and_query}: {e}");
        }
        res
    }

    async fn send_empty(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        body: Option<serde_json::Value>,
    ) -> Result<(), ApiError> {
        let token = self.token().await?;
        let url = format!("{API_BASE}{path_and_query}");
        let mut req = featherplay_proxy::shared_api_client()
            .request(method, &url)
            .bearer_auth(token);
        if let Some(json) = body {
            req = req.json(&json);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ApiError::Network(format!("error sending request: {e}")))?;
        check_status(resp.status())
    }

    async fn send_json<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        body: serde_json::Value,
    ) -> Result<T, ApiError> {
        let token = self.token().await?;
        let url = format!("{API_BASE}{path_and_query}");
        let resp = featherplay_proxy::shared_api_client()
            .request(method, &url)
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .map_err(|e| ApiError::Network(format!("error sending request: {e}")))?;
        parse_response(resp).await
    }

    fn current_user_id(&self) -> Option<String> {
        self.user_id.read().ok().and_then(|g| g.clone())
    }

    pub async fn account_info(&self) -> Result<AccountInfo, ApiError> {
        if let Ok(info) = crate::spclient::account_info(&self.session).await {
            return Ok(info);
        }
        let user: SpUser = self.get_json("/me").await?;
        if let Ok(mut guard) = self.user_id.write() {
            *guard = Some(user.id.clone());
        }
        Ok(user.into_account_info())
    }

    pub async fn accounts(&self) -> Result<Vec<AccountIdentity>, ApiError> {
        let info = self.account_info().await?;
        Ok(vec![AccountIdentity {
            name: info.name,
            handle: info.handle,
            byline: Some("Spotify".into()),
            has_channel: true,
            photo: info.photo,
            account: None,
            active: true,
            identity: Identity::default(),
        }])
    }

    pub async fn home(&self) -> Result<HomeFeed, ApiError> {
        if let Ok(feed) = crate::spclient::home(&self.session).await
            && !feed.shelves.is_empty()
        {
            return Ok(feed);
        }
        let mut shelves = Vec::new();

        // 1. Recently played
        if let Ok(recent) = self
            .get_json::<RecentlyPlayedResp>("/me/player/recently-played?limit=20")
            .await
        {
            let mut seen = std::collections::HashSet::new();
            let items: Vec<HomeItem> = recent
                .items
                .into_iter()
                .filter_map(|it| it.track.into_track(None, None))
                .filter(|t| seen.insert(t.id.0.clone()))
                .map(HomeItem::Track)
                .collect();
            if let Some(s) = shelf("Recently played", items) {
                shelves.push(s);
            }
        }

        // 2. Top tracks
        if let Ok(top) = self
            .get_json::<SpPage<SpTrack>>("/me/top/tracks?limit=20&time_range=short_term")
            .await
        {
            let items: Vec<HomeItem> = top
                .items
                .into_iter()
                .flatten()
                .filter_map(|t| t.into_track(None, None))
                .map(HomeItem::Track)
                .collect();
            if let Some(s) = shelf("On repeat", items) {
                shelves.push(s);
            }
        }

        // 3. Top artists
        if let Ok(top_artists) = self
            .get_json::<SpPage<SpArtist>>("/me/top/artists?limit=15&time_range=medium_term")
            .await
        {
            let items: Vec<HomeItem> = top_artists
                .items
                .into_iter()
                .flatten()
                .map(|a| HomeItem::Artist(a.into_summary()))
                .collect();
            if let Some(s) = shelf("Your top artists", items) {
                shelves.push(s);
            }
        }

        // 4. New releases
        if let Ok(mut releases) = self.new_releases().await {
            shelves.append(&mut releases);
        }

        Ok(HomeFeed {
            shelves,
            more: None,
        })
    }

    pub async fn new_releases(&self) -> Result<Vec<HomeShelf>, ApiError> {
        let resp: NewReleasesResp = self.get_json("/browse/new-releases?limit=20").await?;
        let items: Vec<HomeItem> = resp
            .albums
            .items
            .into_iter()
            .flatten()
            .map(|a| HomeItem::Album(a.into_summary()))
            .collect();
        Ok(shelf("New releases", items).into_iter().collect())
    }

    pub async fn charts(&self, _country: Option<&str>) -> Result<Charts, ApiError> {
        let shelves = self.new_releases().await.unwrap_or_default();
        Ok(Charts {
            country: Some("ZZ".into()),
            countries: Vec::new(),
            shelves,
            artists: Vec::new(),
        })
    }

    pub async fn moods(&self) -> Result<Vec<MoodSection>, ApiError> {
        let resp: CategoriesResp = self.get_json("/browse/categories?limit=40").await?;
        let cats: Vec<SpCategory> = resp.categories.items.into_iter().flatten().collect();
        Ok(categories_to_moods(cats))
    }

    pub async fn mood_playlists(&self, category_id: &str) -> Result<MoodPage, ApiError> {
        let resp: SearchResults = self.search(category_id, SearchFilter::Playlists).await?;
        let items: Vec<HomeItem> = resp.playlists.into_iter().map(HomeItem::Playlist).collect();
        Ok(MoodPage {
            title: category_id.to_owned(),
            shelves: shelf("Playlists", items).into_iter().collect(),
        })
    }

    pub async fn history(&self) -> Result<Vec<HistoryDay>, ApiError> {
        let resp: RecentlyPlayedResp = self
            .get_json("/me/player/recently-played?limit=50")
            .await?;
        let tracks: Vec<Track> = resp
            .items
            .into_iter()
            .filter_map(|it| it.track.into_track(None, None))
            .collect();
        if tracks.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![HistoryDay {
            title: "Recently played".into(),
            tracks,
        }])
    }

    pub async fn liked_songs(&self) -> Result<LibraryRead<Vec<Track>>, ApiError> {
        let mut tracks = Vec::new();
        let mut next = Some("/me/tracks?limit=50".to_owned());
        for _ in 0..10 {
            let Some(url) = next.take() else { break };
            let page: SpPage<SavedTrackItem> = self.get_json(&url).await?;
            for item in page.items.into_iter().flatten() {
                if let Some(mut t) = item.track.into_track(None, None) {
                    t.like = LikeStatus::Like;
                    t.like_known = true;
                    tracks.push(t);
                }
            }
            next = page.next;
        }
        Ok(LibraryRead {
            rows: tracks,
            complete: next.is_none(),
            error: None,
        })
    }

    pub async fn library_playlists(&self) -> Result<LibraryRead<Vec<PlaylistSummary>>, ApiError> {
        if let Ok(read) = crate::spclient::library_playlists(&self.session).await
            && !read.rows.is_empty()
        {
            return Ok(read);
        }
        let me = self.current_user_id();
        let mut rows = Vec::new();
        let mut next = Some("/me/playlists?limit=50".to_owned());
        for _ in 0..10 {
            let Some(url) = next.take() else { break };
            let page: SpPage<SpPlaylistSimple> = self.get_json(&url).await?;
            for pl in page.items.into_iter().flatten() {
                rows.push(pl.into_summary(me.as_deref()));
            }
            next = page.next;
        }
        Ok(LibraryRead {
            rows,
            complete: next.is_none(),
            error: None,
        })
    }

    pub async fn library_albums(&self) -> Result<LibraryRead<Vec<AlbumSummary>>, ApiError> {
        let mut rows = Vec::new();
        let mut next = Some("/me/albums?limit=50".to_owned());
        for _ in 0..10 {
            let Some(url) = next.take() else { break };
            let page: SpPage<SavedAlbumItem> = self.get_json(&url).await?;
            for item in page.items.into_iter().flatten() {
                rows.push(item.album.into_summary());
            }
            next = page.next;
        }
        Ok(LibraryRead {
            rows,
            complete: next.is_none(),
            error: None,
        })
    }

    pub async fn library_artists(&self) -> Result<LibraryRead<Vec<ArtistSummary>>, ApiError> {
        let resp: FollowedArtistsResp = self
            .get_json("/me/following?type=artist&limit=50")
            .await?;
        let rows: Vec<ArtistSummary> = resp
            .artists
            .items
            .into_iter()
            .flatten()
            .map(|a| a.into_summary())
            .collect();
        Ok(LibraryRead::complete(rows))
    }

    pub async fn library_podcasts(&self) -> Result<LibraryRead<Vec<PlaylistSummary>>, ApiError> {
        let page: SpPage<SavedShowItem> = self.get_json("/me/shows?limit=50").await?;
        let rows: Vec<PlaylistSummary> = page
            .items
            .into_iter()
            .flatten()
            .map(|s| s.show.into_playlist_summary())
            .collect();
        Ok(LibraryRead {
            rows,
            complete: page.next.is_none(),
            error: None,
        })
    }

    pub async fn album(&self, id: &AlbumId) -> Result<Album, ApiError> {
        if let Ok(al) = crate::spclient::album(&self.session, id).await {
            return Ok(al);
        }
        let full: SpAlbumFull = self.get_json(&format!("/albums/{}", id.0)).await?;
        let saved = self
            .get_json::<Vec<bool>>(&format!("/me/albums/contains?ids={}", id.0))
            .await
            .ok()
            .and_then(|v| v.first().copied());
        Ok(full.into_album(saved))
    }

    pub async fn artist(&self, id: &ArtistId) -> Result<Artist, ApiError> {
        if let Ok(ar) = crate::spclient::artist(&self.session, id).await {
            return Ok(ar);
        }
        let artist: SpArtist = self.get_json(&format!("/artists/{}", id.0)).await?;
        let top_tracks: TopTracksResp = self
            .get_json(&format!("/artists/{}/top-tracks", id.0))
            .await
            .unwrap_or_default();
        let top_songs: Vec<Track> = top_tracks
            .tracks
            .into_iter()
            .filter_map(|t| t.into_track(None, None))
            .collect();
        let albums_page: SpPage<SpAlbumSimple> = self
            .get_json(&format!(
                "/artists/{}/albums?include_groups=album,single&limit=50",
                id.0
            ))
            .await
            .unwrap_or(SpPage {
                items: Vec::new(),
                next: None,
                total: None,
            });
        let albums: Vec<AlbumSummary> = albums_page
            .items
            .into_iter()
            .flatten()
            .map(|a| a.into_summary())
            .collect();
        let subscribed = self
            .get_json::<Vec<bool>>(&format!(
                "/me/following/contains?type=artist&ids={}",
                id.0
            ))
            .await
            .ok()
            .and_then(|v| v.first().copied())
            .unwrap_or(false);
        Ok(build_artist(artist, top_songs, albums, Vec::new(), subscribed))
    }

    pub async fn playlist(&self, id: &PlaylistId) -> Result<Playlist, ApiError> {
        if let Ok(pl) = crate::spclient::playlist(&self.session, id).await {
            return Ok(pl);
        }
        let me = self.current_user_id();
        let mut full: SpPlaylistFull = self.get_json(&format!("/playlists/{}", id.0)).await?;
        let mut next = full.tracks.next.take();
        let mut playlist = full.into_playlist(me.as_deref());
        for _ in 0..10 {
            let Some(url) = next.take() else { break };
            let page: SpPage<SpPlaylistTrackItem> = self.get_json(&url).await?;
            playlist.pages += 1;
            for item in page.items.into_iter().flatten() {
                if let Some(t) = item.track.and_then(|t| t.into_track(None, None)) {
                    playlist.entries.push(Some(featherplay_ytm::EntryId(t.id.0.clone())));
                    playlist.tracks.push(t);
                }
            }
            next = page.next;
        }
        Ok(playlist)
    }

    pub async fn search(
        &self,
        query: &str,
        filter: SearchFilter,
    ) -> Result<SearchResults, ApiError> {
        if let Ok(res) = crate::spclient::search(&self.session, query, filter).await {
            return Ok(res);
        }
        let types = match filter {
            SearchFilter::Songs | SearchFilter::Videos => "track",
            SearchFilter::Albums => "album",
            SearchFilter::Artists => "artist",
            SearchFilter::Playlists => "playlist",
            SearchFilter::Podcasts => "show",
            SearchFilter::Episodes => "episode",
            SearchFilter::All => "track,album,artist,playlist",
        };
        let encoded = url_encode(query);
        let resp: SpSearchResponse = self
            .get_json(&format!("/search?q={encoded}&type={types}&limit=20"))
            .await?;
        Ok(resp.into_results(self.current_user_id().as_deref()))
    }

    pub async fn search_suggestions(&self, query: &str) -> Result<SearchSuggestions, ApiError> {
        if query.trim().len() < 2 {
            return Ok(SearchSuggestions::default());
        }
        let encoded = url_encode(query);
        let resp: SpSearchResponse = self
            .get_json(&format!("/search?q={encoded}&type=track,artist,album&limit=4"))
            .await?;
        let res = resp.into_results(self.current_user_id().as_deref());
        let mut results = Vec::new();
        for t in res.songs.into_iter().take(3) {
            let subtitle = format!(
                "Song • {}",
                t.artists
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            results.push(featherplay_ytm::SuggestedResult {
                item: HomeItem::Track(t),
                subtitle,
            });
        }
        for a in res.artists.into_iter().take(2) {
            results.push(featherplay_ytm::SuggestedResult {
                item: HomeItem::Artist(a),
                subtitle: "Artist".into(),
            });
        }
        Ok(SearchSuggestions {
            queries: Vec::new(),
            results,
        })
    }

    pub async fn song(&self, id: &TrackId) -> Result<Option<Track>, ApiError> {
        if let Ok(t) = crate::spclient::song(&self.session, id).await {
            return Ok(t);
        }
        let track: SpTrack = self.get_json(&format!("/tracks/{}", id.0)).await?;
        Ok(track.into_track(None, None))
    }

    pub async fn lyrics(&self, id: &TrackId) -> Result<Option<featherplay_ytm::SongLyrics>, ApiError> {
        crate::spclient::lyrics(&self.session, id).await
    }

    pub async fn linked_track(&self, id: &TrackId) -> Result<LinkedTrack, ApiError> {
        match self.song(id).await {
            Ok(Some(t)) => Ok(LinkedTrack::Track(Box::new(t))),
            Ok(None) | Err(ApiError::NotFound) => Ok(LinkedTrack::Missing),
            Err(e) => Err(e),
        }
    }

    pub async fn radio(&self, seed: &TrackId) -> Result<RadioPage, ApiError> {
        // Fetch the seed track's primary artist top tracks as a lightweight radio continuation.
        let track: SpTrack = self.get_json(&format!("/tracks/{}", seed.0)).await?;
        let mut tracks = Vec::new();
        if let Some(artist_id) = track.artists.first().and_then(|a| a.id.as_deref())
            && let Ok(top) = self
                .get_json::<TopTracksResp>(&format!("/artists/{artist_id}/top-tracks"))
                .await
        {
            for t in top.tracks {
                if let Some(tr) = t.into_track(None, None)
                    && tr.id != *seed
                {
                    tracks.push(tr);
                }
            }
        }
        Ok(RadioPage {
            tracks,
            continuation: None,
            tuning: None,
        })
    }

    pub async fn rate_song(&self, id: &TrackId, status: LikeStatus) -> Result<(), ApiError> {
        let method = match status {
            LikeStatus::Like => reqwest::Method::PUT,
            LikeStatus::Dislike | LikeStatus::Indifferent => reqwest::Method::DELETE,
        };
        self.send_empty(method, &format!("/me/tracks?ids={}", id.0), None)
            .await
    }

    pub async fn save_album(&self, id: &AlbumId, save: bool) -> Result<(), ApiError> {
        let method = if save {
            reqwest::Method::PUT
        } else {
            reqwest::Method::DELETE
        };
        self.send_empty(method, &format!("/me/albums?ids={}", id.0), None)
            .await
    }

    pub async fn follow_artist(&self, id: &ArtistId, follow: bool) -> Result<(), ApiError> {
        let method = if follow {
            reqwest::Method::PUT
        } else {
            reqwest::Method::DELETE
        };
        self.send_empty(
            method,
            &format!("/me/following?type=artist&ids={}", id.0),
            None,
        )
        .await
    }

    pub async fn create_playlist(
        &self,
        title: &str,
        description: &str,
        privacy: PlaylistPrivacy,
    ) -> Result<PlaylistId, ApiError> {
        let user_id = match self.current_user_id() {
            Some(id) => id,
            None => {
                let _ = self.account_info().await?;
                self.current_user_id().ok_or(ApiError::AuthExpired)?
            }
        };
        let public = matches!(privacy, PlaylistPrivacy::Public);
        let resp: CreatedPlaylistResp = self
            .send_json(
                reqwest::Method::POST,
                &format!("/users/{user_id}/playlists"),
                serde_json::json!({
                    "name": title,
                    "description": description,
                    "public": public,
                }),
            )
            .await?;
        Ok(PlaylistId(resp.id))
    }

    pub async fn add_to_playlist(
        &self,
        playlist_id: &PlaylistId,
        tracks: &[TrackId],
    ) -> Result<Added, ApiError> {
        let uris: Vec<String> = tracks
            .iter()
            .map(|t| format!("spotify:track:{}", t.0))
            .collect();
        self.send_empty(
            reqwest::Method::POST,
            &format!("/playlists/{}/tracks", playlist_id.0),
            Some(serde_json::json!({ "uris": uris })),
        )
        .await?;
        Ok(Added::Entries(
            tracks
                .iter()
                .map(|t| PlaylistRemove {
                    entry: featherplay_ytm::EntryId(t.0.clone()),
                    track: t.clone(),
                })
                .collect(),
        ))
    }

    pub async fn remove_from_playlist(
        &self,
        playlist_id: &PlaylistId,
        items: &[PlaylistRemove],
    ) -> Result<(), ApiError> {
        let tracks: Vec<serde_json::Value> = items
            .iter()
            .map(|r| serde_json::json!({ "uri": format!("spotify:track:{}", r.track.0) }))
            .collect();
        self.send_empty(
            reqwest::Method::DELETE,
            &format!("/playlists/{}/tracks", playlist_id.0),
            Some(serde_json::json!({ "tracks": tracks })),
        )
        .await
    }

    pub async fn edit_playlist(
        &self,
        playlist_id: &PlaylistId,
        title: Option<&str>,
        privacy: Option<PlaylistPrivacy>,
    ) -> Result<(), ApiError> {
        let mut body = serde_json::Map::new();
        if let Some(name) = title {
            body.insert("name".into(), serde_json::Value::String(name.to_owned()));
        }
        if let Some(p) = privacy {
            body.insert(
                "public".into(),
                serde_json::Value::Bool(matches!(p, PlaylistPrivacy::Public)),
            );
        }
        self.send_empty(
            reqwest::Method::PUT,
            &format!("/playlists/{}", playlist_id.0),
            Some(serde_json::Value::Object(body)),
        )
        .await
    }
}

fn check_status(status: reqwest::StatusCode) -> Result<(), ApiError> {
    if status.is_success() {
        return Ok(());
    }
    match status.as_u16() {
        401 => Err(ApiError::AuthExpired),
        404 => Err(ApiError::NotFound),
        code => Err(ApiError::Network(format!("API error code {code}"))),
    }
}

async fn parse_response<T: DeserializeOwned>(resp: reqwest::Response) -> Result<T, ApiError> {
    check_status(resp.status())?;
    resp.json::<T>()
        .await
        .map_err(|e| ApiError::Parse(format!("spotify json: {e}")))
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push_str("%20"),
            other => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

#[derive(Deserialize)]
struct RecentlyPlayedResp {
    #[serde(default)]
    items: Vec<RecentlyPlayedItem>,
}

#[derive(Deserialize)]
struct RecentlyPlayedItem {
    track: SpTrack,
}

#[derive(Deserialize)]
struct NewReleasesResp {
    albums: SpPage<SpAlbumSimple>,
}

#[derive(Deserialize)]
struct CategoriesResp {
    categories: SpPage<SpCategory>,
}

#[derive(Deserialize)]
struct SavedTrackItem {
    track: SpTrack,
}

#[derive(Deserialize)]
struct SavedAlbumItem {
    album: SpAlbumSimple,
}

#[derive(Deserialize)]
struct SavedShowItem {
    show: SpShowSimple,
}

#[derive(Deserialize)]
struct FollowedArtistsResp {
    artists: SpPage<SpArtist>,
}

#[derive(Default, Deserialize)]
struct TopTracksResp {
    #[serde(default)]
    tracks: Vec<SpTrack>,
}

#[derive(Deserialize)]
struct CreatedPlaylistResp {
    id: String,
}
