//! YouTube Music has the automatic feeds and the authoritative show order.
//! YouTube can also list shows and ordinary playlists missing from Music.
use std::collections::HashSet;

use featherplay_core::model::PlaylistId;
use serde_json::{Value, json};

use super::{ApiError, LibraryRead, PlaylistSummary, convert};

type Shows = LibraryRead<Vec<PlaylistSummary>>;

/// One grid serves both lists. A local page limit or an entry we don't know is
/// not a service error, but neither can confirm that a missing item was removed.
#[derive(Default)]
pub struct WebLists {
    pub shows: Vec<PlaylistSummary>,
    pub playlists: Vec<PlaylistSummary>,
    pub complete: bool,
    /// Every page we ask for was read, so asking again would add nothing.
    pub exhausted: bool,
}

impl WebLists {
    /// A failed first Music page can still be supplemented by the signed
    /// YouTube grid. Account and consent failures must reach the caller.
    pub fn music_rows(read: Result<Shows, ApiError>) -> Result<Shows, ApiError> {
        match read {
            Err(error @ (ApiError::Network(_) | ApiError::Parse(_) | ApiError::NotFound)) => {
                Ok(LibraryRead {
                    error: Some(error),
                    ..LibraryRead::partial(Vec::new())
                })
            }
            other => other,
        }
    }

    fn append(&mut self, rows: Vec<PlaylistSummary>) {
        for row in rows {
            if row.web_only {
                self.playlists.push(row);
            } else {
                self.shows.push(row);
            }
        }
    }

    pub fn merge(&self, mut music: Shows, podcasts: bool) -> Shows {
        music.complete &= self.complete;
        let mut ids = HashSet::new();
        let other = if podcasts {
            &self.shows
        } else {
            // A show wins even when its ordinary playlist was on an earlier page.
            ids.extend(
                self.shows
                    .iter()
                    .map(|p| convert::saved_playlist_id(&p.id.0).to_owned()),
            );
            &self.playlists
        };
        music.rows.extend(other.iter().cloned());
        music
            .rows
            .retain(|p| ids.insert(convert::saved_playlist_id(&p.id.0).to_owned()));
        music
    }
}

// One deadline for the whole grid, including continuations. Keep every
// successful page even if the next one times out or changes shape.
pub(super) async fn web<F: Future<Output = Result<String, ApiError>>>(
    budget: std::time::Duration,
    mut ask: impl FnMut(Value) -> F,
) -> WebLists {
    let deadline = tokio::time::Instant::now() + budget;
    let mut result = WebLists::default();
    let mut tokens = HashSet::new();
    let (mut whole, mut known, mut strangers) = (true, 0, 0);
    let mut body = json!({"browseId":"FEplaylist_aggregation"});
    for _ in 0..12 {
        let page = tokio::time::timeout_at(deadline, ask(body)).await;
        let Ok(Ok(raw)) = page else {
            log::warn!("ytm: could not read a page of saved YouTube lists");
            return result;
        };
        let Ok(grid) = convert::web_lists(&raw) else {
            log::warn!("ytm: unrecognised web playlist page");
            return result;
        };
        whole &= grid.complete;
        known += grid.known;
        strangers += grid.strangers;
        result.append(grid.rows);
        let Some(token) = grid.next else {
            // Strangers alone may be a new answer we don't understand.
            result.complete = whole && (known > 0 || strangers == 0);
            result.exhausted = true;
            return result;
        };
        if !tokens.insert(token.clone()) {
            log::warn!("ytm: repeated saved playlist continuation");
            return result;
        }
        body = json!({"continuation":token});
    }
    result.exhausted = true;
    result
}

/// Only a missing or unreadable show calls for the backing playlist.
/// Never retry a session error, consent request or network failure here.
pub(super) async fn open<F: Future<Output = Result<String, ApiError>>>(
    id: &PlaylistId,
    card: Option<&PlaylistSummary>,
    lookup: Option<impl Future<Output = WebLists>>,
    mut read: impl FnMut(PlaylistId) -> F,
) -> Result<(crate::Playlist, Option<crate::PlaylistRest>), ApiError> {
    // A pasted playlist link may already have supplied the show's episode rows.
    let show;
    let (id, rows) = if id.0.starts_with("MPSPPL") {
        (id, None)
    } else {
        let raw = read(id.clone()).await?;
        let page = convert::playlist_first(&raw, id);
        if page.is_ok() {
            return page;
        }
        let Some(target) = convert::podcast_show(&raw, &id.0) else {
            return page;
        };
        show = PlaylistId(target);
        (&show, Some(raw))
    };
    let answer = read(id.clone())
        .await
        .and_then(|raw| convert::playlist_first(&raw, id));
    let Some(lookup) = lookup else { return answer };
    match answer {
        Err(ApiError::NotFound | ApiError::Parse(_)) => {}
        Ok((ref page, _)) if page.missing_shelf => {}
        _ => return answer,
    }
    let saved;
    let card = if let Some(card) = card.filter(|card| card.id == *id) {
        card
    } else {
        saved = lookup.await;
        let Some(card) = saved.shows.iter().find(|card| card.id == *id) else {
            return answer.map_err(|_| ApiError::NotFound);
        };
        card
    };
    let backing = match rows {
        Some(raw) => Ok(raw),
        None => read(PlaylistId(convert::saved_playlist_id(&id.0).into())).await,
    };
    match backing.and_then(|raw| convert::saved_show(&raw, card)) {
        Err(ApiError::NotFound) if answer.is_ok() => answer,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::ready;

    async fn supplement<F: Future<Output = Result<String, ApiError>>>(
        music: Shows,
        ask: impl FnMut(Value) -> F,
    ) -> Shows {
        web(std::time::Duration::from_secs(1), ask)
            .await
            .merge(music, true)
    }

    fn music(ids: &[&str]) -> LibraryRead<Vec<PlaylistSummary>> {
        LibraryRead::complete(
            ids.iter()
                .map(|id| PlaylistSummary {
                    id: PlaylistId((*id).into()),
                    title: "Music".into(),
                    author: None,
                    count: None,
                    views: None,
                    avatar: None,
                    thumbnail: None,
                    web_only: false,
                    owned: false,
                })
                .collect(),
        )
    }

    fn card(id: &str) -> Value {
        json!({"lockupViewModel":{"contentType":"LOCKUP_CONTENT_TYPE_PODCAST",
            "contentId":id, "metadata":{"lockupMetadataViewModel":{"title":{"content":"Web"}}}}})
    }

    #[tokio::test]
    async fn saved_podcast_stalled_web_list_has_one_deadline_and_keeps_music() {
        let read = music(&["MPSPPLSoundings123"]);
        let work = async {
            let web = web(std::time::Duration::from_millis(10), |_| {
                std::future::pending()
            })
            .await;
            assert!(!web.complete);
            web.merge(read, true)
        };
        let music = tokio::time::timeout(std::time::Duration::from_secs(2), work)
            .await
            .expect("Music waited for the web list");
        assert_eq!(music.rows[0].id.0, "MPSPPLSoundings123");
    }

    #[tokio::test]
    async fn an_empty_show_keeps_its_header_when_the_backing_list_is_missing() {
        let card = music(&["MPSPPLSoundings123"]).rows.pop().unwrap();
        let raw = json!({"contents":{"twoColumnBrowseResultsRenderer":{
            "tabs":[{"tabRenderer":{"content":{"sectionListRenderer":{"contents":[
                {"musicResponsiveHeaderRenderer":{"title":{"simpleText":"Soundings"}}}
            ]}}}}]
        }}})
        .to_string();
        for header in [None, Some(&card)] {
            let (page, rest) = open(&card.id, header, Some(ready(WebLists::default())), |id| {
                ready(Ok(if id == card.id {
                    raw.clone()
                } else {
                    "{}".into()
                }))
            })
            .await
            .unwrap();
            assert_eq!(page.summary.title, "Soundings");
            assert!(page.tracks.is_empty() && page.missing_shelf && rest.is_none());
        }
    }

    #[tokio::test]
    async fn a_missing_saved_podcast_opens_the_backing_playlist_once() {
        let card = music(&["MPSPPLSoundings123"]).rows.pop().unwrap();
        for header in [Some(&card), None] {
            let mut asked = vec![];
            let lookup = async {
                assert!(header.is_none(), "looked up a show we already have");
                WebLists {
                    shows: music(&["MPSPPLSoundings123"]).rows,
                    ..WebLists::default()
                }
            };
            let (page, _) = open(&card.id, header, Some(lookup), |id| {
                asked.push(id.0);
                ready(if asked.len() == 1 {
                    Err(ApiError::NotFound)
                } else {
                    Ok(include_str!("../../tests/fixtures/podcast_show_vl.json").into())
                })
            })
            .await
            .unwrap();
            assert_eq!(asked, ["MPSPPLSoundings123", "PLSoundings123"]);
            assert_eq!(page.summary, card);
            assert!(!page.tracks.is_empty());
            assert!(
                page.tracks
                    .iter()
                    .all(|t| t.video_type == featherplay_core::model::VideoType::Episode)
            );
        }
    }

    #[tokio::test]
    async fn a_pasted_playlist_reuses_the_episode_rows_for_a_saved_show() {
        let list = PlaylistId("PLSoundings123".into());
        let saved = WebLists {
            shows: music(&["MPSPPLSoundings123"]).rows,
            ..WebLists::default()
        };
        let mut asked = vec![];
        let (page, _) = open(&list, None, Some(ready(saved)), |id| {
            asked.push(id.0.clone());
            ready(if id == list {
                Ok(include_str!("../../tests/fixtures/podcast_show_vl.json").into())
            } else {
                Err(ApiError::NotFound)
            })
        })
        .await
        .unwrap();
        assert_eq!(asked, ["PLSoundings123", "MPSPPLSoundings123"]);
        assert_eq!(page.summary.id.0, "MPSPPLSoundings123");
        assert!(page.from_show_card && !page.tracks.is_empty());
    }

    #[tokio::test]
    async fn saved_podcasts_follow_pages_and_keep_the_first_card_in_service_order() {
        let first = json!({"contents":{"richGridRenderer":{"contents":[
            card("PLSoundings123"),card("PLHarbourDays1"),
            {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"next"}}}}
        ]}}});
        let more = json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{
            "continuationItems":[card("PLHarbourDays1"),card("PLAnotherShow1")]
        }}]});
        for ids in [&["SE", "MPSPPLSoundings123", "MPSPPLSoundings123"][..], &[]] {
            let mut replies = [
                (json!({"browseId":"FEplaylist_aggregation"}), &first),
                (json!({"continuation":"next"}), &more),
            ]
            .into_iter();
            let merged = supplement(music(ids), |body| {
                let (expected, page) = replies.next().unwrap();
                assert_eq!(body, expected);
                ready(Ok(page.to_string()))
            })
            .await;
            assert!(merged.complete && replies.next().is_none());
            let mut rows = merged.rows.as_slice();
            if !ids.is_empty() {
                assert_eq!(rows[0].id.0, "SE");
                rows = &rows[1..];
            }
            assert_eq!(rows[0].title, if ids.is_empty() { "Web" } else { "Music" });
            assert_eq!(
                rows.iter().map(|p| p.id.0.as_str()).collect::<Vec<_>>(),
                [
                    "MPSPPLSoundings123",
                    "MPSPPLHarbourDays1",
                    "MPSPPLAnotherShow1"
                ]
            );
        }
    }

    #[tokio::test]
    async fn ordinary_web_playlists_follow_music_once_and_a_cap_cannot_confirm_removal() {
        let mut count = 0;
        let grid = web(std::time::Duration::from_secs(2), |_| {
            count += 1;
            let mut list = card("PLAfternoon123");
            list["lockupViewModel"]["contentType"] = json!("LOCKUP_CONTENT_TYPE_PLAYLIST");
            let mut another = list.clone();
            another["lockupViewModel"]["contentId"] = json!("PLAnotherList1");
            ready(Ok(json!({"contents":{"richGridRenderer":{"contents":[
                list,another,card("PLSoundings123"),
                {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":count.to_string()}}}}
            ]}}}).to_string()))
        }).await;
        assert_eq!(count, 12);
        assert!(grid.exhausted && !grid.complete);
        let rows = grid.merge(
            music(&["PLOtherFirst12", "PLSoundings123", "VLPLAfternoon123"]),
            false,
        );
        assert!(!rows.complete);
        assert_eq!(
            rows.rows
                .iter()
                .map(|p| p.id.0.as_str())
                .collect::<Vec<_>>(),
            ["PLOtherFirst12", "VLPLAfternoon123", "PLAnotherList1"]
        );
        assert_eq!(rows.rows[1].title, "Music");
        assert!(rows.rows[2].web_only && !rows.rows[2].owned);
        assert_eq!(grid.merge(music(&[]), true).rows.len(), 1);
    }

    #[tokio::test]
    async fn an_unknown_entry_cannot_confirm_a_removal_but_leaves_nothing_to_ask_again() {
        let next = json!({"continuationItemRenderer":{"continuationEndpoint":{
            "continuationCommand":{"token":"next"}}}});
        // The stranger beside a show, alone on the last page, and all there is.
        for (id, complete) in [("PLLessons12345", false), ("ECLessons12345", true)] {
            let stranger = json!({"lockupViewModel":{
                "contentType":"LOCKUP_CONTENT_TYPE_COURSE","contentId":id}});
            let show = card("PLSoundings123");
            for (first, last, whole) in [
                (json!([show, stranger]), None, complete),
                (json!([show, next]), Some(json!([stranger])), complete),
                (json!([stranger]), None, false),
                (json!([stranger, next]), Some(json!([stranger])), false),
                (json!([]), None, true),
            ] {
                let first = json!({"contents":{"richGridRenderer":{"contents":first}}});
                let last = json!({"onResponseReceivedActions":[
                    {"appendContinuationItemsAction":{"continuationItems":last}}]});
                let mut pages = [first, last].into_iter();
                let grid = web(std::time::Duration::from_secs(1), |_| {
                    ready(Ok(pages.next().unwrap().to_string()))
                })
                .await;
                assert!(grid.exhausted, "{id}");
                assert_eq!(grid.complete, whole, "{id}");
            }
        }
    }

    #[tokio::test]
    async fn failed_or_changed_web_podcasts_never_discard_music_or_expire_its_login() {
        for answer in [
            Err(ApiError::AuthExpired),
            Ok("{}".into()),
            Ok("bad json".into()),
        ] {
            let original = music(&["MPSPPLSoundings123"]);
            let result =
                supplement(music(&["MPSPPLSoundings123"]), |_| ready(answer.clone())).await;
            assert_eq!(result.rows, original.rows);
            assert!(!result.complete && result.error.is_none());
        }
    }
}
