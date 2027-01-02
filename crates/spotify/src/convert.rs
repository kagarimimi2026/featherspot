//! Converts Spotify Web API JSON responses into `featherplay_core::model` and `featherplay_ytm`
//! catalog DTOs.

use std::sync::Arc;
use std::time::Duration;

use featherplay_core::model::{
    AlbumId, AlbumRef, ArtistId, ArtistRef, EpisodeRef, LikeStatus, PlaylistId, ShowRef, Track,
    TrackId, VideoType, known_length,
};
use featherplay_ytm::{
    AccountInfo, Album, AlbumSummary, Artist, ArtistSummary, EntryId, HomeItem, HomeShelf, Mood,
    MoodSection, Playlist, PlaylistPrivacy, PlaylistSummary, SearchResults,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct SpImage {
    pub url: String,
    #[serde(default)]
    pub width: Option<u32>,
}

/// Picks the best image URL (preferring medium-large ~300-640px, falling back to first).
pub fn best_image(images: &[SpImage]) -> Option<String> {
    if images.is_empty() {
        return None;
    }
    images
        .iter()
        .max_by_key(|img| img.width.unwrap_or(0))
        .or_else(|| images.first())
        .map(|img| img.url.clone())
}

#[derive(Debug, Deserialize)]
pub struct SpUser {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub images: Vec<SpImage>,
}

impl SpUser {
    pub fn into_account_info(self) -> AccountInfo {
        let name = self
            .display_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.id.clone());
        AccountInfo {
            name,
            handle: Some(format!("@{}", self.id)),
            photo: best_image(&self.images),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SpArtistSimple {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
}

impl SpArtistSimple {
    pub fn into_ref(self) -> ArtistRef {
        ArtistRef {
            id: self.id.filter(|s| !s.is_empty()).map(ArtistId),
            name: self.name,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SpArtist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub images: Vec<SpImage>,
    #[serde(default)]
    pub followers: Option<SpFollowers>,
}

#[derive(Debug, Deserialize)]
pub struct SpFollowers {
    #[serde(default)]
    pub total: u64,
}

impl SpArtist {
    pub fn into_summary(self) -> ArtistSummary {
        ArtistSummary {
            id: ArtistId(self.id),
            name: self.name,
            thumbnail: best_image(&self.images),
        }
    }

    pub fn followers_label(&self) -> Option<String> {
        let total = self.followers.as_ref()?.total;
        if total == 0 {
            return None;
        }
        Some(if total >= 1_000_000 {
            format!("{:.1}M followers", total as f64 / 1_000_000.0)
        } else if total >= 1_000 {
            format!("{:.1}K followers", total as f64 / 1_000.0)
        } else {
            format!("{total} followers")
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct SpAlbumSimple {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub album_type: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub artists: Vec<SpArtistSimple>,
    #[serde(default)]
    pub images: Vec<SpImage>,
}

impl SpAlbumSimple {
    pub fn year(&self) -> Option<String> {
        self.release_date
            .as_deref()
            .and_then(|d| d.split('-').next())
            .filter(|y| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit()))
            .map(ToOwned::to_owned)
    }

    pub fn into_summary(self) -> AlbumSummary {
        let year = self.year();
        let single = self
            .album_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("single"));
        AlbumSummary {
            id: AlbumId(self.id),
            title: self.name,
            artists: self.artists.into_iter().map(|a| a.into_ref()).collect(),
            year,
            thumbnail: best_image(&self.images),
            single,
            list: None,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SpTrack {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub artists: Vec<SpArtistSimple>,
    #[serde(default)]
    pub album: Option<SpAlbumSimple>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub explicit: bool,
    #[serde(default)]
    pub is_local: bool,
}

impl SpTrack {
    pub fn into_track(
        self,
        fallback_album: Option<&AlbumRef>,
        fallback_thumb: Option<&str>,
    ) -> Option<Track> {
        if self.is_local {
            return None;
        }
        let id = self.id.filter(|s| !s.is_empty())?;
        let duration = self
            .duration_ms
            .filter(|&ms| ms > 0)
            .and_then(|ms| known_length(Duration::from_millis(ms)));
        let (album, thumbnail) = match self.album {
            Some(a) => {
                let thumb = best_image(&a.images).or_else(|| fallback_thumb.map(ToOwned::to_owned));
                let aref = AlbumRef {
                    id: AlbumId(a.id),
                    title: a.name,
                };
                (Some(aref), thumb)
            }
            None => (
                fallback_album.cloned(),
                fallback_thumb.map(ToOwned::to_owned),
            ),
        };
        Some(Track {
            episode: None,
            id: TrackId(id),
            title: self.name,
            artists: self.artists.into_iter().map(|a| a.into_ref()).collect(),
            album,
            duration,
            video_type: VideoType::Song,
            thumbnail,
            like: LikeStatus::Indifferent,
            like_known: false,
            counterpart: None,
            library: None,
            explicit: self.explicit,
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct SpOwner {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SpPlaylistTracksRef {
    #[serde(default)]
    pub total: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct SpPlaylistSimple {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub owner: Option<SpOwner>,
    #[serde(default)]
    pub images: Option<Vec<SpImage>>,
    #[serde(default)]
    pub tracks: Option<SpPlaylistTracksRef>,
    #[serde(default)]
    pub public: Option<bool>,
    #[serde(default)]
    pub collaborative: bool,
}

impl SpPlaylistSimple {
    pub fn into_summary(self, current_user_id: Option<&str>) -> PlaylistSummary {
        let owned = match (
            current_user_id,
            self.owner.as_ref().and_then(|o| o.id.as_deref()),
        ) {
            (Some(me), Some(owner)) => me == owner,
            _ => false,
        };
        let author = self.owner.and_then(|o| o.display_name.or(o.id));
        let thumbnail = self.images.as_deref().and_then(best_image);
        PlaylistSummary {
            id: PlaylistId(self.id),
            title: self.name,
            author,
            count: self.tracks.and_then(|t| t.total),
            views: None,
            avatar: None,
            thumbnail,
            owned,
            web_only: false,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SpShowSimple {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub images: Vec<SpImage>,
    #[serde(default)]
    pub total_episodes: Option<u32>,
}

impl SpShowSimple {
    pub fn into_playlist_summary(self) -> PlaylistSummary {
        PlaylistSummary {
            id: PlaylistId(self.id),
            title: self.name,
            author: self.publisher,
            count: self.total_episodes,
            views: None,
            avatar: None,
            thumbnail: best_image(&self.images),
            owned: false,
            web_only: false,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SpEpisode {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub explicit: bool,
    #[serde(default)]
    pub images: Vec<SpImage>,
    #[serde(default)]
    pub show: Option<SpShowSimple>,
}

impl SpEpisode {
    pub fn into_track(self) -> Track {
        let thumb = best_image(&self.images);
        let (artists, show_ref) = match self.show {
            Some(show) => {
                let show_thumb = best_image(&show.images);
                let artist_name = show.publisher.clone().unwrap_or_else(|| show.name.clone());
                let sref = Arc::new(ShowRef {
                    id: PlaylistId(show.id),
                    title: show.name,
                    thumbnail: show_thumb,
                });
                (
                    vec![ArtistRef {
                        id: None,
                        name: artist_name,
                    }],
                    Some(sref),
                )
            }
            None => (Vec::new(), None),
        };
        let duration = self
            .duration_ms
            .filter(|&ms| ms > 0)
            .and_then(|ms| known_length(Duration::from_millis(ms)));
        Track {
            episode: Some(Arc::new(EpisodeRef {
                show: show_ref,
                date: self.release_date,
            })),
            id: TrackId(self.id),
            title: self.name,
            artists,
            album: None,
            duration,
            video_type: VideoType::Episode,
            thumbnail: thumb,
            like: LikeStatus::Indifferent,
            like_known: false,
            counterpart: None,
            library: None,
            explicit: self.explicit,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SpPage<T> {
    #[serde(default = "Vec::new")]
    pub items: Vec<Option<T>>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub total: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct SpAlbumFull {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub album_type: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub artists: Vec<SpArtistSimple>,
    #[serde(default)]
    pub images: Vec<SpImage>,
    pub tracks: SpPage<SpTrack>,
}

impl SpAlbumFull {
    pub fn into_album(self, saved: Option<bool>) -> Album {
        let thumb = best_image(&self.images);
        let year = self
            .release_date
            .as_deref()
            .and_then(|d| d.split('-').next())
            .filter(|y| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit()))
            .map(ToOwned::to_owned);
        let single = self
            .album_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("single"));
        let album_ref = AlbumRef {
            id: AlbumId(self.id.clone()),
            title: self.name.clone(),
        };
        let tracks = self
            .tracks
            .items
            .into_iter()
            .flatten()
            .filter_map(|t| t.into_track(Some(&album_ref), thumb.as_deref()))
            .collect();
        let summary = AlbumSummary {
            id: AlbumId(self.id),
            title: self.name,
            artists: self.artists.into_iter().map(|a| a.into_ref()).collect(),
            year,
            thumbnail: thumb,
            single,
            list: None,
        };
        Album {
            summary,
            artist_thumbnail: None,
            tracks,
            plays: Vec::new(),
            saved,
            playlist: None,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SpPlaylistTrackItem {
    #[serde(default)]
    pub track: Option<SpTrack>,
}

#[derive(Debug, Deserialize)]
pub struct SpPlaylistFull {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub owner: Option<SpOwner>,
    #[serde(default)]
    pub images: Option<Vec<SpImage>>,
    #[serde(default)]
    pub public: Option<bool>,
    #[serde(default)]
    pub collaborative: bool,
    pub tracks: SpPage<SpPlaylistTrackItem>,
}

impl SpPlaylistFull {
    pub fn into_playlist(self, current_user_id: Option<&str>) -> Playlist {
        let owned = match (
            current_user_id,
            self.owner.as_ref().and_then(|o| o.id.as_deref()),
        ) {
            (Some(me), Some(owner)) => me == owner,
            _ => false,
        };
        let editable = owned || self.collaborative;
        let privacy = self.public.map(|p| {
            if p {
                PlaylistPrivacy::Public
            } else {
                PlaylistPrivacy::Private
            }
        });
        let author = self.owner.and_then(|o| o.display_name.or(o.id));
        let thumbnail = self.images.as_deref().and_then(best_image);
        let mut tracks = Vec::new();
        let mut entries = Vec::new();
        let mut gone = 0usize;
        let mut gone_at = Vec::new();
        for (i, item) in self.tracks.items.into_iter().enumerate() {
            match item
                .and_then(|it| it.track)
                .and_then(|t| t.into_track(None, None))
            {
                Some(t) => {
                    entries.push(Some(EntryId(t.id.0.clone())));
                    tracks.push(t);
                }
                None => {
                    gone += 1;
                    gone_at.push(i);
                }
            }
        }
        let summary = PlaylistSummary {
            id: PlaylistId(self.id),
            title: self.name,
            author,
            count: self.tracks.total.or(Some(tracks.len() as u32)),
            views: None,
            avatar: None,
            thumbnail,
            owned,
            web_only: false,
        };
        Playlist {
            show_order: None,
            from_show_card: false,
            summary,
            tracks,
            pages: 1,
            missing_shelf: false,
            entries,
            added: Vec::new(),
            gone,
            gone_at,
            editable,
            privacy,
            saved: (!owned).then_some(false),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SpSearchResponse {
    #[serde(default)]
    pub tracks: Option<SpPage<SpTrack>>,
    #[serde(default)]
    pub albums: Option<SpPage<SpAlbumSimple>>,
    #[serde(default)]
    pub artists: Option<SpPage<SpArtist>>,
    #[serde(default)]
    pub playlists: Option<SpPage<SpPlaylistSimple>>,
    #[serde(default)]
    pub shows: Option<SpPage<SpShowSimple>>,
    #[serde(default)]
    pub episodes: Option<SpPage<SpEpisode>>,
}

impl SpSearchResponse {
    pub fn into_results(self, current_user_id: Option<&str>) -> SearchResults {
        let songs: Vec<Track> = self
            .tracks
            .map(|p| {
                p.items
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t.into_track(None, None))
                    .collect()
            })
            .unwrap_or_default();
        let albums: Vec<AlbumSummary> = self
            .albums
            .map(|p| {
                p.items
                    .into_iter()
                    .flatten()
                    .map(|a| a.into_summary())
                    .collect()
            })
            .unwrap_or_default();
        let artists: Vec<ArtistSummary> = self
            .artists
            .map(|p| {
                p.items
                    .into_iter()
                    .flatten()
                    .map(|a| a.into_summary())
                    .collect()
            })
            .unwrap_or_default();
        let playlists: Vec<PlaylistSummary> = self
            .playlists
            .map(|p| {
                p.items
                    .into_iter()
                    .flatten()
                    .map(|pl| pl.into_summary(current_user_id))
                    .collect()
            })
            .unwrap_or_default();
        let podcasts: Vec<PlaylistSummary> = self
            .shows
            .map(|p| {
                p.items
                    .into_iter()
                    .flatten()
                    .map(|s| s.into_playlist_summary())
                    .collect()
            })
            .unwrap_or_default();
        let episodes: Vec<Track> = self
            .episodes
            .map(|p| {
                p.items
                    .into_iter()
                    .flatten()
                    .map(|e| e.into_track())
                    .collect()
            })
            .unwrap_or_default();

        let top = songs
            .first()
            .cloned()
            .map(HomeItem::Track)
            .or_else(|| artists.first().cloned().map(HomeItem::Artist))
            .or_else(|| albums.first().cloned().map(HomeItem::Album))
            .or_else(|| playlists.first().cloned().map(HomeItem::Playlist));

        SearchResults {
            spelling: None,
            podcasts,
            episodes,
            top,
            videos: Vec::new(),
            songs,
            albums,
            artists,
            playlists,
        }
    }
}

pub fn build_artist(
    artist: SpArtist,
    top_songs: Vec<Track>,
    albums_all: Vec<AlbumSummary>,
    related: Vec<ArtistSummary>,
    subscribed: bool,
) -> Artist {
    let subscribers = artist.followers_label();
    let summary = artist.into_summary();
    let mut albums = Vec::new();
    let mut singles = Vec::new();
    for a in albums_all {
        if a.single {
            singles.push(a);
        } else {
            albums.push(a);
        }
    }
    Artist {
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
        subscribed,
        subscribers,
        podcast: false,
        no_subscribe: false,
    }
}

#[derive(Debug, Deserialize)]
pub struct SpCategory {
    pub id: String,
    pub name: String,
}

pub fn categories_to_moods(categories: Vec<SpCategory>) -> Vec<MoodSection> {
    if categories.is_empty() {
        return Vec::new();
    }
    vec![MoodSection {
        title: "Browse categories".into(),
        moods: categories
            .into_iter()
            .map(|c| Mood {
                title: c.name,
                params: c.id,
            })
            .collect(),
    }]
}

pub fn shelf(title: impl Into<String>, items: Vec<HomeItem>) -> Option<HomeShelf> {
    (!items.is_empty()).then(|| HomeShelf {
        title: title.into(),
        strapline: None,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_spotify_track_and_search_results() {
        let json = r#"{
            "tracks": {
                "items": [{
                    "id": "4cOdK2wGLETKBW3PvgPWqT",
                    "name": "Never Gonna Give You Up",
                    "duration_ms": 213573,
                    "explicit": false,
                    "artists": [{"id": "0gxyHStUsqpMadRV0Di1Qt", "name": "Rick Astley"}],
                    "album": {
                        "id": "6N9PS4QXF1D0OWPk0Sxtb4",
                        "name": "Whenever You Need Somebody",
                        "album_type": "album",
                        "release_date": "1987-11-12",
                        "images": [{"url": "https://i.scdn.co/image/abc", "width": 640}]
                    }
                }]
            }
        }"#;
        let resp: SpSearchResponse = serde_json::from_str(json).expect("parse search");
        let results = resp.into_results(None);
        assert_eq!(results.songs.len(), 1);
        let song = &results.songs[0];
        assert_eq!(song.id.0, "4cOdK2wGLETKBW3PvgPWqT");
        assert_eq!(song.title, "Never Gonna Give You Up");
        assert_eq!(song.artists[0].name, "Rick Astley");
        assert_eq!(song.duration, Some(Duration::from_millis(213573)));
        assert_eq!(
            song.thumbnail.as_deref(),
            Some("https://i.scdn.co/image/abc")
        );
        assert!(matches!(results.top, Some(HomeItem::Track(_))));
    }
}
