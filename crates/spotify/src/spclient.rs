//! Internal Spotify `spclient` + `librespot-metadata` catalog implementation.
//!
//! Uses `spclient.wg.spotify.com` (via `librespot_core::Session`) rather than
//! `api.spotify.com/v1`, avoiding the shared Keymaster client ID's 429 rate limits.

use std::collections::HashSet;
use std::time::Duration;

use featherplay_core::model::{
    AlbumId, AlbumRef, ArtistId, ArtistRef, LikeStatus, PlaylistId, Track, TrackId, VideoType,
    known_length,
};
use featherplay_ytm::api::LibraryRead;
use featherplay_ytm::{
    AccountInfo, Album, AlbumSummary, ApiError, Artist, ArtistSummary, EntryId, HomeFeed, HomeItem,
    Playlist, PlaylistSummary, SearchFilter, SearchResults, SongLyrics, TimedLine, TimedLyrics,
};
use librespot_core::{FileId, Session, SpotifyId, SpotifyUri};
use librespot_metadata::album::AlbumType;
use librespot_metadata::image::Images;
use librespot_metadata::{
    Album as LsAlbum, Artist as LsArtist, Episode as LsEpisode, Lyrics as LsLyrics, Metadata,
    Show as LsShow, Track as LsTrack,
};
use librespot_protocol::playlist4_external::SelectedListContent as ProtoSelectedListContent;
use protobuf::{CodedInputStream, CodedOutputStream, Message};
use serde::Deserialize;
use tokio::task::JoinSet;

use crate::convert::shelf;

const MAX_CONCURRENT: usize = 8;

/// Converts a `librespot` image `FileId` to a Spotify CDN URL.
fn image_url(id: &FileId) -> Option<String> {
    id.to_base16()
        .ok()
        .map(|hex| format!("https://i.scdn.co/image/{hex}"))
}

fn best_meta_image(images: &Images) -> Option<String> {
    images
        .iter()
        .max_by_key(|img| img.width)
        .or_else(|| images.first())
        .and_then(|img| image_url(&img.id))
}

fn uri_base62(uri: &SpotifyUri) -> Option<String> {
    match uri {
        SpotifyUri::Track { id }
        | SpotifyUri::Album { id }
        | SpotifyUri::Artist { id }
        | SpotifyUri::Playlist { id, .. }
        | SpotifyUri::Episode { id }
        | SpotifyUri::Show { id } => id.to_base62().ok(),
        _ => None,
    }
}

fn spotify_uri_to_id(uri: &str) -> Option<String> {
    let id = uri.rsplit(':').next()?;
    (id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_owned())
}

fn normalize_image_uri(uri: Option<String>) -> Option<String> {
    let raw = uri?;
    if raw.starts_with("https://") {
        Some(raw)
    } else {
        raw.strip_prefix("spotify:image:")
            .map(|hex| format!("https://i.scdn.co/image/{hex}"))
    }
}

pub fn ls_track_to_model(t: LsTrack) -> Option<Track> {
    let id = uri_base62(&t.id)?;
    let duration = (t.duration > 0)
        .then(|| Duration::from_millis(t.duration as u64))
        .and_then(known_length);
    let album_id = uri_base62(&t.album.id);
    let thumbnail =
        best_meta_image(&t.album.covers).or_else(|| best_meta_image(&t.album.cover_group));
    let album = album_id.map(|aid| AlbumRef {
        id: AlbumId(aid),
        title: t.album.name.clone(),
    });
    let artists = t
        .artists
        .iter()
        .map(|a| ArtistRef {
            id: uri_base62(&a.id).map(ArtistId),
            name: a.name.clone(),
        })
        .collect();
    Some(Track {
        episode: None,
        id: TrackId(id),
        title: t.name,
        artists,
        album,
        duration,
        video_type: VideoType::Song,
        thumbnail,
        like: LikeStatus::Indifferent,
        like_known: false,
        counterpart: None,
        library: None,
        explicit: t.is_explicit,
    })
}

fn ls_album_summary(a: &LsAlbum) -> Option<AlbumSummary> {
    let id = uri_base62(&a.id)?;
    let year = (a.date.year() > 0).then(|| a.date.year().to_string());
    let single = matches!(a.album_type, AlbumType::SINGLE | AlbumType::EP);
    Some(AlbumSummary {
        id: AlbumId(id),
        title: a.name.clone(),
        artists: a
            .artists
            .iter()
            .map(|ar| ArtistRef {
                id: uri_base62(&ar.id).map(ArtistId),
                name: ar.name.clone(),
            })
            .collect(),
        year,
        thumbnail: best_meta_image(&a.covers).or_else(|| best_meta_image(&a.cover_group)),
        single,
        list: None,
    })
}

#[derive(Debug, Deserialize)]
struct ProfilePlaylist {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    image_url: Option<String>,
    #[serde(default)]
    owner_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProfileArtist {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    image_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserProfileView {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    image_url: Option<String>,
    #[serde(default)]
    public_playlists: Vec<ProfilePlaylist>,
    #[serde(default)]
    recently_played_artists: Vec<ProfileArtist>,
}

async fn fetch_profile(session: &Session) -> Result<UserProfileView, ApiError> {
    let username = session.username();
    if username.is_empty() {
        return Err(ApiError::AuthExpired);
    }
    let bytes = session
        .spclient()
        .get_user_profile(&username, Some(20), Some(15))
        .await
        .map_err(|e| ApiError::Network(format!("spclient profile: {e}")))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::Parse(format!("spclient profile json: {e}")))
}

pub async fn account_info(session: &Session) -> Result<AccountInfo, ApiError> {
    let username = session.username();
    match fetch_profile(session).await {
        Ok(p) => Ok(AccountInfo {
            name: p
                .name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| username.clone()),
            handle: (!username.is_empty()).then(|| format!("@{username}")),
            photo: normalize_image_uri(p.image_url),
        }),
        Err(_) if !username.is_empty() => Ok(AccountInfo {
            name: username.clone(),
            handle: Some(format!("@{username}")),
            photo: None,
        }),
        Err(e) => Err(e),
    }
}

/// Fetches playlist URIs from the user's Spotify rootlist.
async fn rootlist_playlist_ids(
    session: &Session,
    limit: usize,
) -> Result<Vec<SpotifyId>, ApiError> {
    let bytes = session
        .spclient()
        .get_rootlist(0, Some(limit))
        .await
        .map_err(|e| ApiError::Network(format!("spclient rootlist: {e}")))?;
    let proto = ProtoSelectedListContent::parse_from_bytes(&bytes)
        .map_err(|e| ApiError::Parse(format!("rootlist protobuf: {e}")))?;
    let mut ids = Vec::new();
    for item in &proto.contents.items {
        if let Some(id_str) = spotify_uri_to_id(item.uri())
            && let Ok(sid) = SpotifyId::from_base62(&id_str)
        {
            ids.push(sid);
        }
    }
    Ok(ids)
}

fn proto_playlist_thumbnail(proto: &ProtoSelectedListContent) -> Option<String> {
    proto
        .attributes
        .picture_size
        .iter()
        .find_map(|p| normalize_image_uri(Some(p.url().to_owned())))
        .or_else(|| {
            let pic = proto.attributes.picture();
            (!pic.is_empty())
                .then(|| FileId::from_raw(pic))
                .and_then(|fid| image_url(&fid))
        })
}

async fn playlist_summary_from_id(
    session: &Session,
    id: SpotifyId,
    me: &str,
) -> Option<PlaylistSummary> {
    let base62 = id.to_base62().ok()?;
    let bytes = session.spclient().get_playlist(&id).await.ok()?;
    let proto = ProtoSelectedListContent::parse_from_bytes(&bytes).ok()?;
    let thumbnail = proto_playlist_thumbnail(&proto);
    let owner = proto.owner_username();
    let owned = !me.is_empty() && (owner.is_empty() || owner == me);
    let author = if !owner.is_empty() {
        Some(owner.to_owned())
    } else if !me.is_empty() {
        Some(me.to_owned())
    } else {
        None
    };
    let len = proto.length();
    Some(PlaylistSummary {
        id: PlaylistId(base62),
        title: proto.attributes.name().to_owned(),
        author,
        count: (len >= 0).then_some(len as u32),
        views: None,
        avatar: None,
        thumbnail,
        owned,
        web_only: false,
    })
}

pub async fn library_playlists(
    session: &Session,
) -> Result<LibraryRead<Vec<PlaylistSummary>>, ApiError> {
    let ids = rootlist_playlist_ids(session, 80).await?;
    let me = session.username();
    let mut out = vec![None; ids.len()];
    let mut set = JoinSet::new();
    let mut iter = ids.into_iter().enumerate();

    loop {
        while set.len() < MAX_CONCURRENT
            && let Some((idx, sid)) = iter.next()
        {
            let sess = session.clone();
            let me_clone = me.clone();
            set.spawn(async move { (idx, playlist_summary_from_id(&sess, sid, &me_clone).await) });
        }
        let Some(res) = set.join_next().await else {
            break;
        };
        if let Ok((idx, Some(summary))) = res {
            out[idx] = Some(summary);
        }
    }

    let rows: Vec<PlaylistSummary> = out.into_iter().flatten().collect();
    Ok(LibraryRead::complete(rows))
}

pub async fn home(session: &Session) -> Result<HomeFeed, ApiError> {
    let mut shelves = Vec::new();
    let mut seen_playlists = HashSet::new();

    if let Ok(profile) = fetch_profile(session).await {
        let artists: Vec<HomeItem> = profile
            .recently_played_artists
            .into_iter()
            .filter_map(|a| {
                let id = spotify_uri_to_id(&a.uri)?;
                Some(HomeItem::Artist(ArtistSummary {
                    id: ArtistId(id),
                    name: a.name,
                    thumbnail: normalize_image_uri(a.image_url),
                }))
            })
            .collect();
        if let Some(s) = shelf("Recently played artists", artists) {
            shelves.push(s);
        }

        let public_lists: Vec<HomeItem> = profile
            .public_playlists
            .into_iter()
            .filter_map(|p| {
                let id = spotify_uri_to_id(&p.uri)?;
                seen_playlists.insert(id.clone());
                Some(HomeItem::Playlist(PlaylistSummary {
                    id: PlaylistId(id),
                    title: p.name,
                    author: p.owner_name,
                    count: None,
                    views: None,
                    avatar: None,
                    thumbnail: normalize_image_uri(p.image_url),
                    owned: true,
                    web_only: false,
                }))
            })
            .collect();
        if let Some(s) = shelf("Your playlists", public_lists) {
            shelves.push(s);
        }
    }

    if let Ok(lib) = library_playlists(session).await {
        let items: Vec<HomeItem> = lib
            .rows
            .into_iter()
            .filter(|p| seen_playlists.insert(p.id.0.clone()))
            .take(20)
            .map(HomeItem::Playlist)
            .collect();
        if let Some(s) = shelf("Library playlists", items) {
            shelves.push(s);
        }
    }

    Ok(HomeFeed {
        shelves,
        more: None,
    })
}

async fn fetch_tracks_concurrent(session: &Session, uris: Vec<SpotifyUri>) -> Vec<Track> {
    let mut out = vec![None; uris.len()];
    let mut set = JoinSet::new();
    let mut iter = uris.into_iter().enumerate();

    loop {
        while set.len() < MAX_CONCURRENT
            && let Some((idx, uri)) = iter.next()
        {
            let sess = session.clone();
            set.spawn(async move {
                let track = LsTrack::get(&sess, &uri)
                    .await
                    .ok()
                    .and_then(ls_track_to_model);
                (idx, track)
            });
        }
        let Some(res) = set.join_next().await else {
            break;
        };
        if let Ok((idx, Some(track))) = res {
            out[idx] = Some(track);
        }
    }
    out.into_iter().flatten().collect()
}

async fn show_as_playlist(
    session: &Session,
    id: &PlaylistId,
    sid: SpotifyId,
) -> Result<Playlist, ApiError> {
    let uri = SpotifyUri::Show { id: sid };
    let show = LsShow::get(session, &uri)
        .await
        .map_err(|e| ApiError::Network(format!("spclient show: {e}")))?;
    let show_thumb = best_meta_image(&show.covers);
    let show_name = show.name.clone();
    let publisher = (!show.publisher.is_empty()).then(|| show.publisher.clone());

    let ep_uris: Vec<SpotifyUri> = show.episodes.iter().take(50).cloned().collect();
    let mut out = vec![None; ep_uris.len()];
    let mut set = JoinSet::new();
    let mut iter = ep_uris.into_iter().enumerate();
    loop {
        while set.len() < MAX_CONCURRENT
            && let Some((idx, euri)) = iter.next()
        {
            let sess = session.clone();
            let sname = show_name.clone();
            let sthumb = show_thumb.clone();
            set.spawn(async move {
                let ep = LsEpisode::get(&sess, &euri).await.ok()?;
                let eid = uri_base62(&ep.id)?;
                let duration = (ep.duration > 0)
                    .then(|| Duration::from_millis(ep.duration as u64))
                    .and_then(known_length);
                let thumb = best_meta_image(&ep.covers).or(sthumb);
                Some((
                    idx,
                    Track {
                        episode: None,
                        id: TrackId(eid),
                        title: ep.name,
                        artists: vec![ArtistRef {
                            id: None,
                            name: if ep.show_name.is_empty() {
                                sname
                            } else {
                                ep.show_name
                            },
                        }],
                        album: None,
                        duration,
                        video_type: VideoType::Episode,
                        thumbnail: thumb,
                        like: LikeStatus::Indifferent,
                        like_known: false,
                        counterpart: None,
                        library: None,
                        explicit: ep.is_explicit,
                    },
                ))
            });
        }
        let Some(res) = set.join_next().await else {
            break;
        };
        if let Ok(Some((idx, tr))) = res {
            out[idx] = Some(tr);
        }
    }
    let tracks: Vec<Track> = out.into_iter().flatten().collect();
    let entries = tracks
        .iter()
        .map(|t| Some(EntryId(t.id.0.clone())))
        .collect();
    let summary = PlaylistSummary {
        id: id.clone(),
        title: show_name,
        author: publisher,
        count: Some(show.episodes.len() as u32),
        views: None,
        avatar: None,
        thumbnail: show_thumb,
        owned: false,
        web_only: false,
    };
    Ok(Playlist {
        show_order: None,
        from_show_card: true,
        summary,
        tracks,
        pages: 1,
        missing_shelf: false,
        entries,
        added: Vec::new(),
        gone: 0,
        gone_at: Vec::new(),
        editable: false,
        privacy: None,
        saved: None,
    })
}

pub async fn playlist(session: &Session, id: &PlaylistId) -> Result<Playlist, ApiError> {
    if matches!(id.0.as_str(), "LM" | "VLLM") {
        let liked = liked_songs(session).await?;
        let tracks = liked.rows;
        let entries = tracks
            .iter()
            .map(|t| Some(EntryId(t.id.0.clone())))
            .collect();
        let summary = PlaylistSummary {
            id: id.clone(),
            title: "Liked songs".into(),
            author: None,
            count: Some(tracks.len() as u32),
            views: None,
            avatar: None,
            thumbnail: tracks.first().and_then(|t| t.thumbnail.clone()),
            owned: true,
            web_only: false,
        };
        return Ok(Playlist {
            show_order: None,
            from_show_card: false,
            summary,
            tracks,
            pages: 1,
            missing_shelf: false,
            entries,
            added: Vec::new(),
            gone: 0,
            gone_at: Vec::new(),
            editable: false,
            privacy: None,
            saved: None,
        });
    }
    let sid = SpotifyId::from_base62(&id.0).map_err(|_| ApiError::NotFound)?;
    let bytes = match session.spclient().get_playlist(&sid).await {
        Ok(b) => b,
        Err(e) => {
            if let Ok(show_pl) = show_as_playlist(session, id, sid).await {
                return Ok(show_pl);
            }
            log::warn!("spclient playlist({}) failed: {e}", id.0);
            return Err(ApiError::Network(format!("spclient playlist: {e}")));
        }
    };
    let proto = ProtoSelectedListContent::parse_from_bytes(&bytes)
        .map_err(|e| ApiError::Parse(format!("spclient playlist proto: {e}")))?;

    let thumbnail = proto_playlist_thumbnail(&proto);
    let track_uris: Vec<SpotifyUri> = proto
        .contents
        .items
        .iter()
        .filter_map(|item| {
            let uri = item.uri();
            if !uri.starts_with("spotify:track:") {
                return None;
            }
            let tid = spotify_uri_to_id(uri)?;
            let tsid = SpotifyId::from_base62(&tid).ok()?;
            Some(SpotifyUri::Track { id: tsid })
        })
        .take(100)
        .collect();
    let tracks = fetch_tracks_concurrent(session, track_uris).await;
    let entries = tracks
        .iter()
        .map(|t| Some(EntryId(t.id.0.clone())))
        .collect();

    let owner = proto.owner_username();
    let me = session.username();
    let owned = !me.is_empty() && owner == me;
    let len = proto.length();
    let summary = PlaylistSummary {
        id: id.clone(),
        title: proto.attributes.name().to_owned(),
        author: (!owner.is_empty()).then(|| owner.to_owned()),
        count: (len >= 0).then_some(len as u32),
        views: None,
        avatar: None,
        thumbnail,
        owned,
        web_only: false,
    };

    Ok(Playlist {
        show_order: None,
        from_show_card: false,
        summary,
        tracks,
        pages: 1,
        missing_shelf: false,
        entries,
        added: Vec::new(),
        gone: 0,
        gone_at: Vec::new(),
        editable: owned,
        privacy: None,
        saved: None,
    })
}

pub async fn album(session: &Session, id: &AlbumId) -> Result<Album, ApiError> {
    let sid = SpotifyId::from_base62(&id.0).map_err(|_| ApiError::NotFound)?;
    let uri = SpotifyUri::Album { id: sid };
    let al = LsAlbum::get(session, &uri)
        .await
        .map_err(|e| ApiError::Network(format!("spclient album: {e}")))?;
    let summary = ls_album_summary(&al).ok_or(ApiError::NotFound)?;
    let track_uris: Vec<SpotifyUri> = al.tracks().cloned().collect();
    let tracks = fetch_tracks_concurrent(session, track_uris).await;
    Ok(Album {
        summary,
        artist_thumbnail: None,
        tracks,
        plays: Vec::new(),
        saved: None,
        playlist: None,
    })
}

pub async fn artist(session: &Session, id: &ArtistId) -> Result<Artist, ApiError> {
    let sid = SpotifyId::from_base62(&id.0).map_err(|_| ApiError::NotFound)?;
    let uri = SpotifyUri::Artist { id: sid };
    let ar = LsArtist::get(session, &uri)
        .await
        .map_err(|e| ApiError::Network(format!("spclient artist: {e}")))?;

    let summary = ArtistSummary {
        id: id.clone(),
        name: ar.name.clone(),
        thumbnail: best_meta_image(&ar.portraits).or_else(|| best_meta_image(&ar.portrait_group)),
    };

    let top_uris: Vec<SpotifyUri> = ar
        .top_tracks
        .iter()
        .flat_map(|c| c.tracks.iter())
        .take(10)
        .cloned()
        .collect();
    let top_songs = fetch_tracks_concurrent(session, top_uris).await;

    let mut album_uris: Vec<SpotifyUri> = ar
        .albums
        .iter()
        .filter_map(|g| g.0.first().cloned())
        .take(12)
        .collect();
    let single_uris: Vec<SpotifyUri> = ar
        .singles
        .iter()
        .filter_map(|g| g.0.first().cloned())
        .take(12)
        .collect();
    album_uris.extend(single_uris);

    let mut albums = Vec::new();
    let mut singles = Vec::new();
    let mut set = JoinSet::new();
    for u in album_uris {
        let sess = session.clone();
        set.spawn(async move {
            LsAlbum::get(&sess, &u)
                .await
                .ok()
                .and_then(|a| ls_album_summary(&a))
        });
    }
    while let Some(res) = set.join_next().await {
        if let Ok(Some(sum)) = res {
            if sum.single {
                singles.push(sum);
            } else {
                albums.push(sum);
            }
        }
    }

    let related: Vec<ArtistSummary> = ar
        .related
        .iter()
        .filter_map(|rel| {
            Some(ArtistSummary {
                id: ArtistId(uri_base62(&rel.id)?),
                name: rel.name.clone(),
                thumbnail: best_meta_image(&rel.portraits)
                    .or_else(|| best_meta_image(&rel.portrait_group)),
            })
        })
        .collect();

    Ok(Artist {
        summary,
        top_songs,
        albums,
        singles,
        videos: Vec::new(),
        live: Vec::new(),
        playlists: Vec::new(),
        featured_on: Vec::new(),
        related,
        songs_all: None,
        albums_all: None,
        singles_all: None,
        videos_all: None,
        channel: None,
        subscribed: false,
        subscribers: None,
        podcast: false,
        no_subscribe: false,
    })
}

pub async fn song(session: &Session, id: &TrackId) -> Result<Option<Track>, ApiError> {
    let sid = SpotifyId::from_base62(&id.0).map_err(|_| ApiError::NotFound)?;
    let uri = SpotifyUri::Track { id: sid };
    let track = LsTrack::get(session, &uri)
        .await
        .map_err(|e| ApiError::Network(format!("spclient track: {e}")))?;
    Ok(ls_track_to_model(track))
}

pub async fn lyrics(session: &Session, id: &TrackId) -> Result<Option<SongLyrics>, ApiError> {
    let sid = SpotifyId::from_base62(&id.0).map_err(|_| ApiError::NotFound)?;
    let Ok(lyrics) = LsLyrics::get(session, &sid).await else {
        return Ok(None);
    };
    let lines: Vec<TimedLine> = lyrics
        .lyrics
        .lines
        .into_iter()
        .filter_map(|l| {
            let ms: u64 = l.start_time_ms.parse().ok()?;
            Some(TimedLine {
                start: Duration::from_millis(ms),
                text: l.words,
            })
        })
        .collect();
    if lines.is_empty() {
        return Ok(None);
    }
    Ok(Some(SongLyrics::Timed(TimedLyrics {
        lines,
        source: Some(lyrics.lyrics.provider_display_name),
    })))
}

#[derive(Debug, Deserialize)]
struct SearchViewResp {
    #[serde(default)]
    results: SearchViewResults,
}

#[derive(Debug, Default, Deserialize)]
struct SearchViewResults {
    #[serde(default)]
    tracks: SearchViewSection,
    #[serde(default)]
    albums: SearchViewSection,
    #[serde(default)]
    artists: SearchViewSection,
    #[serde(default)]
    playlists: SearchViewSection,
}

#[derive(Debug, Default, Deserialize)]
struct SearchViewSection {
    #[serde(default)]
    hits: Vec<SearchViewHit>,
}

#[derive(Debug, Deserialize)]
struct SearchViewHit {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    duration: Option<u64>,
    #[serde(default)]
    explicit: bool,
    #[serde(default)]
    artists: Vec<SearchViewArtist>,
    #[serde(default)]
    album: Option<SearchViewAlbum>,
}

#[derive(Debug, Deserialize)]
struct SearchViewArtist {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct SearchViewAlbum {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
}

/// Spotify's internal search endpoint on `spclient.wg.spotify.com` (zero Web API 429s).
pub async fn search(
    session: &Session,
    query: &str,
    _filter: SearchFilter,
) -> Result<SearchResults, ApiError> {
    let encoded: String = query
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "%20".to_owned(),
            other => format!("%{other:02X}"),
        })
        .collect();
    let endpoint = format!(
        "/searchview/v3/search?query={encoded}&limit=20&catalogue=premium&entityType=track,album,artist,playlist"
    );
    let bytes = match session
        .spclient()
        .request_as_json(&reqwest::Method::GET, &endpoint, None, None)
        .await
    {
        Ok(b) => b,
        Err(_) => {
            // Fallback: librespot's built-in context-resolve for `spotify:search:<query>`.
            let plus_query: String = query
                .split_whitespace()
                .map(|w| {
                    w.bytes()
                        .map(|b| match b {
                            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                                (b as char).to_string()
                            }
                            other => format!("%{other:02X}"),
                        })
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("+");
            let ctx = session
                .spclient()
                .get_context(&format!("spotify:search:{plus_query}"))
                .await
                .map_err(|e| ApiError::Network(format!("spclient search context: {e}")))?;
            let track_uris: Vec<SpotifyUri> = ctx
                .pages
                .into_iter()
                .flat_map(|p| p.tracks)
                .filter_map(|t| {
                    let id = spotify_uri_to_id(t.uri())?;
                    let sid = SpotifyId::from_base62(&id).ok()?;
                    Some(SpotifyUri::Track { id: sid })
                })
                .take(20)
                .collect();
            let songs = fetch_tracks_concurrent(session, track_uris).await;

            // Derive unique artists and albums from the matched tracks so Artists / Albums
            // search tabs work cleanly without hitting the rate-limited Web API.
            let q_lower = query.trim().to_ascii_lowercase();
            let mut artist_ids: Vec<(String, String, bool)> = Vec::new();
            let mut seen_artists = HashSet::new();
            let mut albums: Vec<AlbumSummary> = Vec::new();
            let mut seen_albums = HashSet::new();
            for t in &songs {
                for ar in &t.artists {
                    if let Some(ref aid) = ar.id
                        && seen_artists.insert(aid.0.clone())
                    {
                        let name_match = ar.name.to_ascii_lowercase().contains(&q_lower);
                        artist_ids.push((aid.0.clone(), ar.name.clone(), name_match));
                    }
                }
                if let Some(ref al) = t.album
                    && seen_albums.insert(al.id.0.clone())
                {
                    albums.push(AlbumSummary {
                        id: al.id.clone(),
                        title: al.title.clone(),
                        artists: t.artists.clone(),
                        year: None,
                        thumbnail: t.thumbnail.clone(),
                        single: false,
                        list: None,
                    });
                }
            }
            // Put artists whose name matches the query first.
            artist_ids.sort_by_key(|(_, _, matched)| !*matched);
            artist_ids.truncate(8);

            let mut artist_out = vec![None; artist_ids.len()];
            let mut aset = JoinSet::new();
            for (idx, (aid, fallback_name, _)) in artist_ids.into_iter().enumerate() {
                let sess = session.clone();
                aset.spawn(async move {
                    let thumb = SpotifyId::from_base62(&aid).ok().map(|sid| async move {
                        let ar = LsArtist::get(&sess, &SpotifyUri::Artist { id: sid })
                            .await
                            .ok()?;
                        let name = if ar.name.is_empty() {
                            fallback_name
                        } else {
                            ar.name
                        };
                        let img = best_meta_image(&ar.portraits)
                            .or_else(|| best_meta_image(&ar.portrait_group));
                        Some(ArtistSummary {
                            id: ArtistId(aid),
                            name,
                            thumbnail: img,
                        })
                    });
                    let summary = match thumb {
                        Some(fut) => fut.await,
                        None => None,
                    };
                    (idx, summary)
                });
            }
            while let Some(res) = aset.join_next().await {
                if let Ok((idx, Some(summary))) = res {
                    artist_out[idx] = Some(summary);
                }
            }
            let artists: Vec<ArtistSummary> = artist_out.into_iter().flatten().collect();

            let top = if artists
                .first()
                .is_some_and(|a| a.name.to_ascii_lowercase().contains(&q_lower))
            {
                artists.first().cloned().map(HomeItem::Artist)
            } else {
                songs.first().cloned().map(HomeItem::Track)
            };

            return Ok(SearchResults {
                spelling: None,
                top,
                songs,
                videos: Vec::new(),
                albums,
                artists,
                playlists: Vec::new(),
                podcasts: Vec::new(),
                episodes: Vec::new(),
            });
        }
    };
    let resp: SearchViewResp = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::Parse(format!("spclient search json: {e}")))?;

    let songs: Vec<Track> = resp
        .results
        .tracks
        .hits
        .into_iter()
        .filter_map(|h| {
            let id = spotify_uri_to_id(&h.uri)?;
            let album = h.album.and_then(|a| {
                Some(AlbumRef {
                    id: AlbumId(spotify_uri_to_id(&a.uri)?),
                    title: a.name,
                })
            });
            let artists = h
                .artists
                .into_iter()
                .map(|a| ArtistRef {
                    id: spotify_uri_to_id(&a.uri).map(ArtistId),
                    name: a.name,
                })
                .collect();
            Some(Track {
                episode: None,
                id: TrackId(id),
                title: h.name,
                artists,
                album,
                duration: h.duration.filter(|&d| d > 0).map(Duration::from_millis),
                video_type: VideoType::Song,
                thumbnail: normalize_image_uri(h.image),
                like: LikeStatus::Indifferent,
                like_known: false,
                counterpart: None,
                library: None,
                explicit: h.explicit,
            })
        })
        .collect();

    let albums: Vec<AlbumSummary> = resp
        .results
        .albums
        .hits
        .into_iter()
        .filter_map(|h| {
            let id = spotify_uri_to_id(&h.uri)?;
            let artists = h
                .artists
                .into_iter()
                .map(|a| ArtistRef {
                    id: spotify_uri_to_id(&a.uri).map(ArtistId),
                    name: a.name,
                })
                .collect();
            Some(AlbumSummary {
                id: AlbumId(id),
                title: h.name,
                artists,
                year: None,
                thumbnail: normalize_image_uri(h.image),
                single: false,
                list: None,
            })
        })
        .collect();

    let artists: Vec<ArtistSummary> = resp
        .results
        .artists
        .hits
        .into_iter()
        .filter_map(|h| {
            let id = spotify_uri_to_id(&h.uri)?;
            Some(ArtistSummary {
                id: ArtistId(id),
                name: h.name,
                thumbnail: normalize_image_uri(h.image),
            })
        })
        .collect();

    let playlists: Vec<PlaylistSummary> = resp
        .results
        .playlists
        .hits
        .into_iter()
        .filter_map(|h| {
            let id = spotify_uri_to_id(&h.uri)?;
            Some(PlaylistSummary {
                id: PlaylistId(id),
                title: h.name,
                author: None,
                count: None,
                views: None,
                avatar: None,
                thumbnail: normalize_image_uri(h.image),
                owned: false,
                web_only: false,
            })
        })
        .collect();

    let top = songs
        .first()
        .cloned()
        .map(HomeItem::Track)
        .or_else(|| artists.first().cloned().map(HomeItem::Artist))
        .or_else(|| albums.first().cloned().map(HomeItem::Album))
        .or_else(|| playlists.first().cloned().map(HomeItem::Playlist));

    Ok(SearchResults {
        spelling: None,
        podcasts: Vec::new(),
        episodes: Vec::new(),
        top,
        videos: Vec::new(),
        songs,
        albums,
        artists,
        playlists,
    })
}

async fn fetch_editorial_playlists(session: &Session, ids: &[&str]) -> Vec<HomeItem> {
    let mut out = vec![None; ids.len()];
    let mut set = JoinSet::new();
    for (idx, &id) in ids.iter().enumerate() {
        let Ok(sid) = SpotifyId::from_base62(id) else {
            continue;
        };
        let sess = session.clone();
        set.spawn(async move { (idx, playlist_summary_from_id(&sess, sid, "").await) });
    }
    while let Some(res) = set.join_next().await {
        if let Ok((idx, Some(summary))) = res {
            out[idx] = Some(HomeItem::Playlist(summary));
        }
    }
    out.into_iter().flatten().collect()
}

pub async fn new_releases(session: &Session) -> Result<Vec<featherplay_ytm::HomeShelf>, ApiError> {
    const NEW_RELEASE_PLAYLISTS: &[&str] = &[
        "37i9dQZF1DX4JAvHpjipBk", // New Music Friday
        "37i9dQZF1DXcBWIGoYBM5M", // Today's Top Hits
        "37i9dQZF1DWUa8ZRTfalHk", // Pop Rising
        "37i9dQZF1DXdbXrPNafg9d", // All New Indie
        "37i9dQZF1DX0XUsuxWHRQd", // RapCaviar
        "37i9dQZF1DXa41CMuUARjl", // New Music Friday Dance
    ];
    let items = fetch_editorial_playlists(session, NEW_RELEASE_PLAYLISTS).await;
    Ok(shelf("New releases", items).into_iter().collect())
}

pub async fn charts(session: &Session) -> Result<featherplay_ytm::Charts, ApiError> {
    const CHART_PLAYLISTS: &[&str] = &[
        "37i9dQZEVXbMDoHDwVN2tF", // Top 50 - Global
        "37i9dQZEVXbLiRSasKsNU9", // Viral 50 - Global
        "37i9dQZF1DXcBWIGoYBM5M", // Today's Top Hits
        "37i9dQZF1DX4JAvHpjipBk", // New Music Friday
    ];
    let mut shelves = Vec::new();
    let items = fetch_editorial_playlists(session, CHART_PLAYLISTS).await;
    if let Some(s) = shelf("Global charts", items) {
        shelves.push(s);
    }
    Ok(featherplay_ytm::Charts {
        country: Some("ZZ".into()),
        countries: Vec::new(),
        shelves,
        artists: Vec::new(),
    })
}

pub fn moods() -> Vec<featherplay_ytm::MoodSection> {
    let make = |items: &[(&str, &str)]| {
        items
            .iter()
            .map(|&(name, ids)| featherplay_ytm::Mood {
                title: name.into(),
                params: format!("{name}|{ids}"),
            })
            .collect()
    };
    vec![
        featherplay_ytm::MoodSection {
            title: "Moods & moments".into(),
            moods: make(&[
                ("Chill", "37i9dQZF1DX4WYpdgoIcn6,37i9dQZF1DX889U0CL85jj"),
                ("Focus", "37i9dQZF1DWZeKCadgRdKQ,37i9dQZF1DX4sWSpwq3LiO"),
                ("Workout", "37i9dQZF1DX76Wlfdnj7AP,37i9dQZF1DX70RN3TfWWJh"),
                ("Sleep", "37i9dQZF1DWZd79rJ6a7lp,37i9dQZF1DX4sWSpwq3LiO"),
                ("Party", "37i9dQZF1DXa2PvUpywmrr,37i9dQZF1DXcBWIGoYBM5M"),
                ("Lo-Fi", "37i9dQZF1DWWQRwui0ExPn,37i9dQZF1DX8Uebhn9wzrS"),
            ]),
        },
        featherplay_ytm::MoodSection {
            title: "Genres".into(),
            moods: make(&[
                ("Pop", "37i9dQZF1DXcBWIGoYBM5M,37i9dQZF1DWUa8ZRTfalHk"),
                ("Hip-Hop", "37i9dQZF1DX0XUsuxWHRQd,37i9dQZF1DX2RxBh64BHjQ"),
                ("Rock", "37i9dQZF1DWXRqgorJj26U,37i9dQZF1DXcF6B6QPhFDv"),
                ("Indie", "37i9dQZF1DX2Nc3B70tvx0,37i9dQZF1DXdbXrPNafg9d"),
                (
                    "Electronic",
                    "37i9dQZF1DX4dyzvuaRJ0n,37i9dQZF1DXa41CMuUARjl",
                ),
                ("Jazz", "37i9dQZF1DXbITWG1ZJKYt,37i9dQZF1DX0SM0LYsmbMT"),
                ("Classical", "37i9dQZF1DWWEJlAGA9gs0,37i9dQZF1DX4sWSpwq3LiO"),
                ("Metal", "37i9dQZF1DWTcqUzwhNmKv,37i9dQZF1DX9qNs32fujYe"),
            ]),
        },
    ]
}

pub async fn mood_playlists(
    session: &Session,
    params: &str,
) -> Result<featherplay_ytm::MoodPage, ApiError> {
    let (title, ids_str) = params.split_once('|').unwrap_or((params, ""));
    let ids: Vec<&str> = ids_str.split(',').filter(|s| !s.is_empty()).collect();
    let items = fetch_editorial_playlists(session, &ids).await;
    Ok(featherplay_ytm::MoodPage {
        title: title.to_owned(),
        shelves: shelf(title, items).into_iter().collect(),
    })
}

#[derive(Debug, Deserialize)]
struct RadioResp {
    #[serde(default, rename = "mediaItems")]
    media_items: Vec<RadioItem>,
}

#[derive(Debug, Deserialize)]
struct RadioItem {
    #[serde(default)]
    uri: String,
}

pub async fn radio(
    session: &Session,
    seed: &TrackId,
) -> Result<featherplay_core::radio::RadioPage, ApiError> {
    let sid = SpotifyId::from_base62(&seed.0).map_err(|_| ApiError::NotFound)?;
    let uri = SpotifyUri::Track { id: sid };
    let bytes = session
        .spclient()
        .get_radio_for_track(&uri)
        .await
        .map_err(|e| ApiError::Network(format!("spclient radio: {e}")))?;
    let resp: RadioResp = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::Parse(format!("spclient radio json: {e}")))?;
    let mut tracks = Vec::new();
    for item in resp.media_items {
        if let Some(pid) = spotify_uri_to_id(&item.uri)
            && let Ok(pl) = playlist(session, &PlaylistId(pid)).await
        {
            tracks = pl.tracks.into_iter().filter(|t| t.id != *seed).collect();
            if !tracks.is_empty() {
                break;
            }
        }
    }
    Ok(featherplay_core::radio::RadioPage {
        tracks,
        continuation: None,
        tuning: None,
    })
}

fn encode_page_request(
    username: &str,
    set: &str,
    pagination_token: Option<&str>,
    limit: i32,
) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut os = CodedOutputStream::vec(&mut buf);
        let _ = os.write_string(1, username);
        let _ = os.write_string(2, set);
        if let Some(tok) = pagination_token
            && !tok.is_empty()
        {
            let _ = os.write_string(3, tok);
        }
        if limit > 0 {
            let _ = os.write_int32(4, limit);
        }
        let _ = os.flush();
    }
    buf
}

fn encode_write_request(
    username: &str,
    set: &str,
    uri: &str,
    added_at: i32,
    is_removed: bool,
) -> Vec<u8> {
    let mut item = Vec::new();
    {
        let mut os = CodedOutputStream::vec(&mut item);
        let _ = os.write_string(1, uri);
        if added_at > 0 {
            let _ = os.write_int32(2, added_at);
        }
        if is_removed {
            let _ = os.write_bool(3, true);
        }
        let _ = os.flush();
    }
    let mut buf = Vec::new();
    {
        let mut os = CodedOutputStream::vec(&mut buf);
        let _ = os.write_string(1, username);
        let _ = os.write_string(2, set);
        let _ = os.write_bytes(3, &item);
        let _ = os.flush();
    }
    buf
}

fn decode_page_response(bytes: &[u8]) -> Result<(Vec<String>, Option<String>), ApiError> {
    let mut is = CodedInputStream::from_bytes(bytes);
    let mut uris = Vec::new();
    let mut next_token = None;
    while let Some(tag) = is
        .read_raw_tag_or_eof()
        .map_err(|e| ApiError::Parse(format!("collection proto tag: {e}")))?
    {
        let field = tag >> 3;
        let wire = protobuf::rt::WireType::new(tag & 0x7)
            .ok_or_else(|| ApiError::Parse("collection wire type".into()))?;
        if field == 1 && wire == protobuf::rt::WireType::LengthDelimited {
            let item_bytes = is
                .read_bytes()
                .map_err(|e| ApiError::Parse(format!("collection item bytes: {e}")))?;
            let mut item_is = CodedInputStream::from_bytes(&item_bytes);
            let mut uri = String::new();
            let mut removed = false;
            while let Some(itag) = item_is
                .read_raw_tag_or_eof()
                .map_err(|e| ApiError::Parse(format!("collection item tag: {e}")))?
            {
                let iwire = protobuf::rt::WireType::new(itag & 0x7)
                    .ok_or_else(|| ApiError::Parse("collection item wire type".into()))?;
                match (itag >> 3, iwire) {
                    (1, protobuf::rt::WireType::LengthDelimited) => {
                        uri = item_is
                            .read_string()
                            .map_err(|e| ApiError::Parse(format!("collection uri: {e}")))?;
                    }
                    (3, protobuf::rt::WireType::Varint) => {
                        removed = item_is
                            .read_bool()
                            .map_err(|e| ApiError::Parse(format!("collection removed: {e}")))?;
                    }
                    _ => {
                        let _ = item_is.skip_field(iwire);
                    }
                }
            }
            if !removed && !uri.is_empty() {
                uris.push(uri);
            }
        } else if field == 2 && wire == protobuf::rt::WireType::LengthDelimited {
            let tok = is
                .read_string()
                .map_err(|e| ApiError::Parse(format!("collection next_page_token: {e}")))?;
            if !tok.is_empty() {
                next_token = Some(tok);
            }
        } else {
            let _ = is.skip_field(wire);
        }
    }
    Ok((uris, next_token))
}

#[derive(Debug, Deserialize)]
struct CollectionJsonItem {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    is_removed: bool,
}

#[derive(Debug, Deserialize)]
struct CollectionJsonPage {
    #[serde(default)]
    items: Vec<CollectionJsonItem>,
    #[serde(default)]
    next_page_token: Option<String>,
}

async fn spclient_post_raw(
    session: &Session,
    endpoint: &str,
    content_type: &str,
    accept: &str,
    body: Vec<u8>,
) -> Result<Vec<u8>, ApiError> {
    let base = session
        .spclient()
        .base_url()
        .await
        .map_err(|e| ApiError::Network(format!("spclient base_url: {e}")))?;
    let token = session
        .login5()
        .auth_token()
        .await
        .map_err(|e| ApiError::Network(format!("spclient login5 token: {e}")))?;
    let url = format!("{base}{endpoint}");
    let mut req = featherplay_proxy::shared_api_client()
        .post(&url)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("{} {}", token.token_type, token.access_token),
        )
        .header(reqwest::header::CONTENT_TYPE, content_type)
        .header(reqwest::header::ACCEPT, accept)
        .body(body);
    if let Ok(ct) = session.spclient().client_token().await {
        req = req.header("client-token", ct);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ApiError::Network(format!("spclient {endpoint}: {e}")))?;
    let status = resp.status();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| ApiError::Network(format!("spclient {endpoint} body: {e}")))?;
    if !status.is_success() {
        let snippet = String::from_utf8_lossy(&bytes);
        let snippet: String = snippet.chars().take(240).collect();
        log::warn!("spclient POST {endpoint} ({content_type}) -> {status}: {snippet}");
        return Err(ApiError::Network(format!(
            "spclient POST {endpoint}: HTTP {status}"
        )));
    }
    Ok(bytes.to_vec())
}

async fn collection_uris(
    session: &Session,
    set: &str,
    page_size: i32,
    max_pages: usize,
) -> Result<Vec<String>, ApiError> {
    let username = session.username();
    if username.is_empty() {
        return Err(ApiError::AuthExpired);
    }
    let mut all = Vec::new();
    let mut token: Option<String> = None;
    for _ in 0..max_pages {
        // Try JSON first (Spotify's spclient collection/v2/paging accepts JSON bodies).
        let mut payload = serde_json::json!({
            "username": username,
            "set": set,
            "limit": page_size,
        });
        if let Some(tok) = token.as_deref()
            && !tok.is_empty()
        {
            payload["pagination_token"] = serde_json::Value::String(tok.to_owned());
        }
        let json_body = serde_json::to_vec(&payload)
            .map_err(|e| ApiError::Parse(format!("collection json encode: {e}")))?;
        let (page, next) = match spclient_post_raw(
            session,
            "/collection/v2/paging",
            "application/json",
            "application/json",
            json_body,
        )
        .await
        {
            Ok(bytes) => {
                let parsed: CollectionJsonPage = serde_json::from_slice(&bytes)
                    .map_err(|e| ApiError::Parse(format!("collection json decode: {e}")))?;
                let uris = parsed
                    .items
                    .into_iter()
                    .filter(|i| !i.is_removed && !i.uri.is_empty())
                    .map(|i| i.uri)
                    .collect();
                (uris, parsed.next_page_token.filter(|t| !t.is_empty()))
            }
            Err(_) => {
                let proto_body = encode_page_request(&username, set, token.as_deref(), page_size);
                let bytes = spclient_post_raw(
                    session,
                    "/collection/v2/paging",
                    "application/protobuf",
                    "application/protobuf",
                    proto_body,
                )
                .await?;
                decode_page_response(&bytes)?
            }
        };
        all.extend(page);
        match next {
            Some(tok) if !tok.is_empty() => token = Some(tok),
            _ => break,
        }
    }
    Ok(all)
}

pub async fn collection_write(
    session: &Session,
    set: &str,
    uri: &str,
    remove: bool,
) -> Result<(), ApiError> {
    let username = session.username();
    if username.is_empty() {
        return Err(ApiError::AuthExpired);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i32)
        .unwrap_or(0);
    let json_body = serde_json::to_vec(&serde_json::json!({
        "username": username,
        "set": set,
        "items": [{
            "uri": uri,
            "added_at": now,
            "is_removed": remove,
        }],
    }))
    .map_err(|e| ApiError::Parse(format!("collection write json: {e}")))?;
    if spclient_post_raw(
        session,
        "/collection/v2/write",
        "application/json",
        "application/json",
        json_body,
    )
    .await
    .is_ok()
    {
        return Ok(());
    }
    let body = encode_write_request(&username, set, uri, now, remove);
    let _ = spclient_post_raw(
        session,
        "/collection/v2/write",
        "application/protobuf",
        "application/protobuf",
        body,
    )
    .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
struct RecentlyPlayedContext {
    #[serde(default)]
    uri: String,
}

#[derive(Debug, Deserialize)]
struct SpRecentlyPlayedResp {
    #[serde(default, rename = "playContexts")]
    play_contexts: Vec<RecentlyPlayedContext>,
    #[serde(default)]
    items: Vec<RecentlyPlayedContext>,
}

fn decode_recently_played_proto(bytes: &[u8]) -> Result<Vec<String>, ApiError> {
    let mut is = CodedInputStream::from_bytes(bytes);
    let mut uris = Vec::new();
    while let Some(tag) = is
        .read_raw_tag_or_eof()
        .map_err(|e| ApiError::Parse(format!("recently-played proto tag: {e}")))?
    {
        let field = tag >> 3;
        let wire = protobuf::rt::WireType::new(tag & 0x7)
            .ok_or_else(|| ApiError::Parse("recently-played wire type".into()))?;
        if field == 1 && wire == protobuf::rt::WireType::LengthDelimited {
            let ctx_bytes = is
                .read_bytes()
                .map_err(|e| ApiError::Parse(format!("recently-played ctx bytes: {e}")))?;
            let mut ctx_is = CodedInputStream::from_bytes(&ctx_bytes);
            while let Some(ctag) = ctx_is
                .read_raw_tag_or_eof()
                .map_err(|e| ApiError::Parse(format!("recently-played ctx tag: {e}")))?
            {
                let cwire = protobuf::rt::WireType::new(ctag & 0x7)
                    .ok_or_else(|| ApiError::Parse("recently-played ctx wire type".into()))?;
                if (ctag >> 3) == 1 && cwire == protobuf::rt::WireType::LengthDelimited {
                    let uri = ctx_is
                        .read_string()
                        .map_err(|e| ApiError::Parse(format!("recently-played uri: {e}")))?;
                    if !uri.is_empty() {
                        uris.push(uri);
                    }
                } else {
                    let _ = ctx_is.skip_field(cwire);
                }
            }
        } else {
            let _ = is.skip_field(wire);
        }
    }
    Ok(uris)
}

pub async fn history(session: &Session) -> Result<Vec<featherplay_ytm::HistoryDay>, ApiError> {
    let username = session.username();
    if username.is_empty() {
        return Err(ApiError::AuthExpired);
    }
    let endpoint = format!("/recently-played/v3/user/{username}/recently-played?limit=50");
    let bytes = match session
        .spclient()
        .request(&reqwest::Method::GET, &endpoint, None, None)
        .await
    {
        Ok(b) => b,
        Err(e) => {
            log::warn!("spclient recently-played failed: {e}");
            return Ok(Vec::new());
        }
    };
    let context_uris: Vec<String> =
        if let Ok(r) = serde_json::from_slice::<SpRecentlyPlayedResp>(&bytes) {
            r.play_contexts
                .into_iter()
                .chain(r.items)
                .map(|c| c.uri)
                .collect()
        } else {
            match decode_recently_played_proto(&bytes) {
                Ok(uris) => uris,
                Err(e) => {
                    log::warn!("spclient recently-played decode: {e}");
                    return Ok(Vec::new());
                }
            }
        };
    let mut track_uris = Vec::new();
    let mut seen = HashSet::new();
    for u in context_uris {
        if track_uris.len() >= 40 {
            break;
        }
        if u.starts_with("spotify:track:") {
            if let Some(id) = spotify_uri_to_id(&u)
                && seen.insert(id.clone())
                && let Ok(sid) = SpotifyId::from_base62(&id)
            {
                track_uris.push(SpotifyUri::Track { id: sid });
            }
        } else if u.starts_with("spotify:album:") {
            if let Some(id) = spotify_uri_to_id(&u)
                && let Ok(sid) = SpotifyId::from_base62(&id)
                && let Ok(al) = LsAlbum::get(session, &SpotifyUri::Album { id: sid }).await
            {
                for tr in al.tracks().take(3) {
                    if let Some(tid) = uri_base62(tr)
                        && seen.insert(tid)
                    {
                        track_uris.push(tr.clone());
                    }
                }
            }
        } else if u.starts_with("spotify:artist:") {
            if let Some(id) = spotify_uri_to_id(&u)
                && let Ok(sid) = SpotifyId::from_base62(&id)
                && let Ok(ar) = LsArtist::get(session, &SpotifyUri::Artist { id: sid }).await
            {
                for tr in ar.top_tracks.iter().flat_map(|c| c.tracks.iter()).take(2) {
                    if let Some(tid) = uri_base62(tr)
                        && seen.insert(tid)
                    {
                        track_uris.push(tr.clone());
                    }
                }
            }
        } else if u.contains(":playlist:")
            && let Some(id) = spotify_uri_to_id(&u)
            && let Ok(sid) = SpotifyId::from_base62(&id)
            && let Ok(pbytes) = session.spclient().get_playlist(&sid).await
            && let Ok(proto) = ProtoSelectedListContent::parse_from_bytes(&pbytes)
        {
            for item in proto.contents.items.iter().take(3) {
                let iu = item.uri();
                if iu.starts_with("spotify:track:")
                    && let Some(tid) = spotify_uri_to_id(iu)
                    && seen.insert(tid.clone())
                    && let Ok(tsid) = SpotifyId::from_base62(&tid)
                {
                    track_uris.push(SpotifyUri::Track { id: tsid });
                }
            }
        }
    }
    let tracks = fetch_tracks_concurrent(session, track_uris).await;
    if tracks.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![featherplay_ytm::HistoryDay {
        title: "Recently played".into(),
        tracks,
    }])
}

pub async fn liked_songs(session: &Session) -> Result<LibraryRead<Vec<Track>>, ApiError> {
    let uris: Vec<SpotifyUri> = match collection_uris(session, "collection", 200, 3).await {
        Ok(list) => list
            .into_iter()
            .filter(|u| u.starts_with("spotify:track:"))
            .take(100)
            .filter_map(|u| {
                let id = spotify_uri_to_id(&u)?;
                let sid = SpotifyId::from_base62(&id).ok()?;
                Some(SpotifyUri::Track { id: sid })
            })
            .collect(),
        Err(_) => {
            // Fallback: librespot's built-in context-resolve for the user's liked songs.
            let ctx_uri = format!("spotify:user:{}:collection", session.username());
            let ctx = session
                .spclient()
                .get_context(&ctx_uri)
                .await
                .map_err(|e| ApiError::Network(format!("spclient liked context: {e}")))?;
            ctx.pages
                .into_iter()
                .flat_map(|p| p.tracks)
                .filter_map(|t| {
                    let id = spotify_uri_to_id(t.uri())?;
                    let sid = SpotifyId::from_base62(&id).ok()?;
                    Some(SpotifyUri::Track { id: sid })
                })
                .take(100)
                .collect()
        }
    };
    let mut tracks = fetch_tracks_concurrent(session, uris).await;
    for t in &mut tracks {
        t.like = LikeStatus::Like;
        t.like_known = true;
    }
    Ok(LibraryRead::complete(tracks))
}

pub async fn library_albums(session: &Session) -> Result<LibraryRead<Vec<AlbumSummary>>, ApiError> {
    // Spotify stores saved albums in the unified "collection" set as `spotify:album:<id>` URIs.
    let uris: Vec<SpotifyUri> = collection_uris(session, "collection", 300, 10)
        .await?
        .into_iter()
        .filter(|u| u.starts_with("spotify:album:"))
        .take(100)
        .filter_map(|u| {
            let id = spotify_uri_to_id(&u)?;
            let sid = SpotifyId::from_base62(&id).ok()?;
            Some(SpotifyUri::Album { id: sid })
        })
        .collect();
    let mut out = vec![None; uris.len()];
    let mut set = JoinSet::new();
    let mut iter = uris.into_iter().enumerate();
    loop {
        while set.len() < MAX_CONCURRENT
            && let Some((idx, uri)) = iter.next()
        {
            let sess = session.clone();
            set.spawn(async move {
                let sum = LsAlbum::get(&sess, &uri)
                    .await
                    .ok()
                    .and_then(|a| ls_album_summary(&a));
                (idx, sum)
            });
        }
        let Some(res) = set.join_next().await else {
            break;
        };
        if let Ok((idx, Some(sum))) = res {
            out[idx] = Some(sum);
        }
    }
    Ok(LibraryRead::complete(out.into_iter().flatten().collect()))
}

pub async fn library_podcasts(
    session: &Session,
) -> Result<LibraryRead<Vec<PlaylistSummary>>, ApiError> {
    let mut raw = collection_uris(session, "collection", 300, 10)
        .await
        .unwrap_or_default();
    if !raw.iter().any(|u| u.starts_with("spotify:show:"))
        && let Ok(shows) = collection_uris(session, "show", 200, 3).await
    {
        raw.extend(shows);
    }
    let uris: Vec<SpotifyUri> = raw
        .into_iter()
        .filter(|u| u.starts_with("spotify:show:"))
        .take(100)
        .filter_map(|u| {
            let id = spotify_uri_to_id(&u)?;
            let sid = SpotifyId::from_base62(&id).ok()?;
            Some(SpotifyUri::Show { id: sid })
        })
        .collect();
    let mut out = vec![None; uris.len()];
    let mut set = JoinSet::new();
    let mut iter = uris.into_iter().enumerate();
    loop {
        while set.len() < MAX_CONCURRENT
            && let Some((idx, uri)) = iter.next()
        {
            let sess = session.clone();
            set.spawn(async move {
                let show = LsShow::get(&sess, &uri).await.ok()?;
                let id = uri_base62(&show.id)?;
                Some((
                    idx,
                    PlaylistSummary {
                        id: PlaylistId(id),
                        title: show.name,
                        author: (!show.publisher.is_empty()).then_some(show.publisher),
                        count: Some(show.episodes.len() as u32),
                        views: None,
                        avatar: None,
                        thumbnail: best_meta_image(&show.covers),
                        owned: false,
                        web_only: false,
                    },
                ))
            });
        }
        let Some(res) = set.join_next().await else {
            break;
        };
        if let Ok(Some((idx, sum))) = res {
            out[idx] = Some(sum);
        }
    }
    Ok(LibraryRead::complete(out.into_iter().flatten().collect()))
}

pub async fn library_artists(
    session: &Session,
) -> Result<LibraryRead<Vec<ArtistSummary>>, ApiError> {
    if let Ok(uris) = collection_uris(session, "collection", 200, 3).await {
        let parsed: Vec<SpotifyUri> = uris
            .into_iter()
            .filter(|u| u.starts_with("spotify:artist:"))
            .take(100)
            .filter_map(|u| {
                let id = spotify_uri_to_id(&u)?;
                let sid = SpotifyId::from_base62(&id).ok()?;
                Some(SpotifyUri::Artist { id: sid })
            })
            .collect();
        if !parsed.is_empty() {
            let mut out = vec![None; parsed.len()];
            let mut set = JoinSet::new();
            let mut iter = parsed.into_iter().enumerate();
            loop {
                while set.len() < MAX_CONCURRENT
                    && let Some((idx, uri)) = iter.next()
                {
                    let sess = session.clone();
                    set.spawn(async move {
                        let ar = LsArtist::get(&sess, &uri).await.ok()?;
                        let id = uri_base62(&ar.id)?;
                        Some((
                            idx,
                            ArtistSummary {
                                id: ArtistId(id),
                                name: ar.name,
                                thumbnail: best_meta_image(&ar.portraits)
                                    .or_else(|| best_meta_image(&ar.portrait_group)),
                            },
                        ))
                    });
                }
                let Some(res) = set.join_next().await else {
                    break;
                };
                if let Ok(Some((idx, sum))) = res {
                    out[idx] = Some(sum);
                }
            }
            let rows: Vec<ArtistSummary> = out.into_iter().flatten().collect();
            if !rows.is_empty() {
                return Ok(LibraryRead::complete(rows));
            }
        }
    }
    let profile = fetch_profile(session).await?;
    let rows: Vec<ArtistSummary> = profile
        .recently_played_artists
        .into_iter()
        .filter_map(|a| {
            let id = spotify_uri_to_id(&a.uri)?;
            Some(ArtistSummary {
                id: ArtistId(id),
                name: a.name,
                thumbnail: normalize_image_uri(a.image_url),
            })
        })
        .collect();
    Ok(LibraryRead::complete(rows))
}
