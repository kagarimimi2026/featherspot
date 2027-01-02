use std::collections::{HashSet, VecDeque};
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex};

use featherplay_controller::catalog::{Catalog, Source};
use featherplay_controller::controller::{PlayingFrom, QueueAction};
use featherplay_controller::place::Place;
use featherplay_controller::task;
use featherplay_core::model::{PlaylistId, Track, TrackId};
use featherplay_core::sync::LockExt;
use featherplay_ytm::{ApiError, HomeItem, PlaylistPart};
use tokio::task::JoinHandle;

use crate::{State, account, menus};

pub(super) const LOAD_FAILED: &str = /* tr */ "Couldn't load the songs.";

pub(super) fn page(item: &HomeItem) -> Option<Place> {
    Some(match item {
        HomeItem::Track(t) => Place::Album(t.album.as_ref()?.id.clone()),
        HomeItem::Album(a) => Place::Album(a.id.clone()),
        HomeItem::Artist(a) => Place::Artist(a.id.clone()),
        HomeItem::Playlist(p) => Place::Playlist(p.id.clone()),
    })
}

fn valid(s: &State, source: &Arc<Source>) -> bool {
    !s.following()
        && !account::pending(s)
        && Arc::ptr_eq(source, &s.source())
        && menus::current(s, source)
}

/// A playlist's songs, each page as it comes.
async fn list(
    source: &Source,
    catalog: &Catalog,
    id: &PlaylistId,
    card: Option<&featherplay_ytm::PlaylistSummary>,
    mut emit: impl FnMut(&str, Vec<Track>, Option<HomeItem>) -> ControlFlow<()> + Send,
) -> Result<(), ApiError> {
    let (mut p, rest) = source.playlist_card_first(id, card).await?;
    catalog.drop_removed(id, &mut p.tracks, &mut p.entries, &mut p.added);
    let title = p.summary.title.clone();
    let mut card = Some(HomeItem::Playlist(p.summary));
    let mut send = |tracks: Vec<Track>| {
        let first = if tracks.is_empty() { None } else { card.take() };
        emit(&title, tracks, first)
    };
    if send(p.tracks).is_continue()
        && let Some(rest) = rest
    {
        source
            .playlist_rest(rest, |part| {
                let PlaylistPart::More {
                    mut tracks,
                    mut entries,
                    mut added,
                    ..
                } = part
                else {
                    return ControlFlow::Break(());
                };
                catalog.drop_removed(id, &mut tracks, &mut entries, &mut added);
                send(tracks)
            })
            .await?;
    }
    Ok(())
}

/// The songs of an artist that aren't among the `known` ones of their page, each once.
async fn others(
    source: &Source,
    catalog: &Catalog,
    all: &PlaylistId,
    mut known: HashSet<TrackId>,
    mut emit: impl FnMut(Vec<Track>) -> ControlFlow<()> + Send,
) -> Result<(), ApiError> {
    list(source, catalog, all, None, |_, mut tracks, _| {
        tracks.retain(|t| known.insert(t.id.clone()));
        emit(tracks)
    })
    .await
}

async fn load(
    source: &Source,
    catalog: &Catalog,
    page: &Place,
    card: Option<&featherplay_ytm::PlaylistSummary>,
    mut emit: impl FnMut(&str, Vec<Track>, Option<HomeItem>) -> ControlFlow<()> + Send,
) -> Result<(), ApiError> {
    match page {
        Place::Album(id) => {
            let a = source.album(id).await?;
            let title = a.summary.title.clone();
            let _ = emit(&title, a.tracks, Some(HomeItem::Album(a.summary)));
        }
        Place::Playlist(id) => list(source, catalog, id, card, emit).await?,
        Place::Artist(id) => {
            let a = source.artist(id).await?;
            let all = a.songs_all.filter(|_| !a.podcast);
            let known = a.top_songs.iter().map(|t| t.id.clone()).collect();
            let mut card = a.summary;
            card.id = id.clone();
            let name = card.name.clone();
            if emit(&name, a.top_songs, Some(HomeItem::Artist(card))).is_continue()
                && let Some(all) = all
            {
                others(source, catalog, &all, known, |tracks| {
                    emit(&name, tracks, None)
                })
                .await?;
            }
        }
        Place::History | Place::SavedSongs => {}
    }
    Ok(())
}

pub(super) struct Play {
    request: u64,
    queue: Option<u64>,
    mix: bool,
    task: JoinHandle<()>,
}

impl Play {
    // PlayFrom replaces the queue, retiring its own request. After that,
    // skipping a track is fine, but replacing even the same playlist isn't.
    pub(super) fn wanted(&self, catalog: &Catalog) -> bool {
        match self.queue {
            None => catalog.still_wanted(self.request),
            Some(queue) => catalog.play_id() == queue,
        }
    }
}

impl Drop for Play {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Whether songs are on their way that will play.
pub(crate) fn fetches(s: &State) -> bool {
    let catalog = &s.transport.catalog;
    let mut plays = s.quick.plays.iter();
    plays.any(|play| play.queue.is_none() && play.wanted(catalog))
}

pub(crate) fn play(s: &mut State, item: &HomeItem) {
    let source = s.source();
    if let HomeItem::Track(track) = item {
        s.pick_song(track.clone(), source);
        return;
    }
    let Some(page) = page(item) else { return };
    start(s, page, false, header(item));
}

fn header(item: &HomeItem) -> Option<featherplay_ytm::PlaylistSummary> {
    match item {
        HomeItem::Playlist(p) if p.id.0.starts_with("MPSPPL") => Some(p.clone()),
        _ => None,
    }
}

pub(crate) fn play_place(s: &mut State, page: Place, mix: bool) {
    if let Place::Playlist(id) = &page
        && let Some(card) = s.browse.saved_shows.card(&id.0).cloned()
    {
        start(
            s,
            Place::Playlist(card.id.clone()),
            mix,
            Some((*card).clone()),
        );
    } else {
        start(s, page, mix, None);
    }
}

fn start(s: &mut State, page: Place, mix: bool, card: Option<featherplay_ytm::PlaylistSummary>) {
    if s.following() {
        crate::rooms::blocked_pick(s);
        return;
    }
    let source = s.source();
    if !valid(s, &source) {
        return;
    }
    let request = s.transport.catalog.request_play();
    let asked = page.clone();
    let catalog = s.transport.catalog.clone();
    let post = s.post();
    let task = task::boxed_on(&s.transport.runtime, async move {
        // A failed continuation ends delivery, leaving earlier pages intact.
        let _ = load(
            &source,
            &catalog,
            &page,
            card.as_ref(),
            |name, tracks, card| {
                if !tracks.is_empty() {
                    let from = PlayingFrom::on_page(name, page.clone());
                    let origin = source.clone();
                    post.send(move |s| receive(s, request, origin, Some((from, tracks, card))));
                }
                ControlFlow::Continue(())
            },
        )
        .await;
        post.send(move |s| receive(s, request, source, None));
    });
    s.quick.plays.push(Play {
        request,
        queue: None,
        mix,
        task,
    });
    crate::playing::fetches(s, asked);
}

/// An artist's page began to play the few songs it has. All the others come after them.
pub(crate) fn go_on(s: &mut State, all: PlaylistId, known: HashSet<TrackId>, from: PlayingFrom) {
    let source = s.source();
    let queue = s.transport.catalog.play_id();
    let catalog = s.transport.catalog.clone();
    let post = s.post();
    let task = task::boxed_on(&s.transport.runtime, async move {
        let _ = others(&source, &catalog, &all, known, |tracks| {
            if !tracks.is_empty() {
                let part = Some((from.clone(), tracks, None));
                let origin = source.clone();
                post.send(move |s| receive(s, queue, origin, part));
            }
            ControlFlow::Continue(())
        })
        .await;
        post.send(move |s| receive(s, queue, source, None));
    });
    s.quick.plays.push(Play {
        request: queue,
        queue: Some(queue),
        mix: false,
        task,
    });
}

pub(crate) fn shuffle<T>(tracks: &mut [T]) {
    use std::hash::{BuildHasher, RandomState};
    let random = RandomState::new();
    for i in (1..tracks.len()).rev() {
        tracks.swap(i, (random.hash_one(i) % (i as u64 + 1)) as usize);
    }
}

fn receive(
    s: &mut State,
    request: u64,
    source: Arc<Source>,
    part: Option<(PlayingFrom, Vec<Track>, Option<HomeItem>)>,
) {
    let Some(i) = s.quick.plays.iter().position(|p| p.request == request) else {
        return;
    };
    let mut play = s.quick.plays.swap_remove(i);
    if !valid(s, &source) || !play.wanted(&s.transport.catalog) {
        return;
    }
    let Some((from, mut tracks, card)) = part else {
        if play.queue.is_none() {
            crate::playing::nothing_came(s);
            s.notice(s.tr("Couldn't play this."));
        }
        return;
    };
    let edit = if play.queue.is_some() {
        QueueAction::Extend {
            order: None,
            tracks,
            mix: play.mix,
            from,
        }
    } else {
        if let Some(item) = card {
            crate::home::opened(s, &item);
        }
        // Shuffle this play request only. Later pages join the same mix
        // through Extend, leaving the global shuffle preference intact.
        if play.mix {
            shuffle(&mut tracks);
        }
        QueueAction::PlayFrom {
            tracks,
            start: 0,
            radio: false,
            from,
        }
    };
    if s.edit_queue(edit, source) {
        play.queue
            .get_or_insert_with(|| s.transport.catalog.play_id());
        s.quick.plays.push(play);
    }
}

/// The batch belongs to one opening and one queue. In-flight albums retain
/// their old batch after dismissal, but cannot append to a replacement queue.
#[derive(Default)]
pub(super) struct Batch {
    queue: u64,
    order: Arc<Mutex<Order>>,
}

#[derive(Default)]
struct Order {
    after: Option<TrackId>,
    first: usize,
    waiting: VecDeque<Pick>,
}

struct Pick {
    rows: std::sync::Weak<super::Rows>,
    index: usize,
    tracks: Option<Vec<Track>>,
}

impl Order {
    fn reserve(&mut self, rows: &Arc<super::Rows>, index: usize) -> usize {
        let slot = self.first + self.waiting.len();
        self.waiting.push_back(Pick {
            rows: Arc::downgrade(rows),
            index,
            tracks: None,
        });
        slot
    }

    fn finish(
        &mut self,
        slot: usize,
        list: Vec<Track>,
        mut tag: impl FnMut(Arc<super::Rows>, usize, &'static str),
    ) -> Option<QueueAction> {
        self.waiting[slot - self.first].tracks = Some(list);
        let mut tracks = Vec::new();
        while let Some(pick) = self.waiting.pop_front_if(|pick| pick.tracks.is_some()) {
            let next = pick.tracks.unwrap();
            if let Some(rows) = pick.rows.upgrade() {
                let text = if next.is_empty() {
                    LOAD_FAILED
                } else if self.after.is_some() || !tracks.is_empty() {
                    /* tr */
                    "Plays after it"
                } else {
                    /* tr */
                    "Plays next"
                };
                tag(rows, pick.index, text);
            }
            if tracks.is_empty() {
                tracks = next;
            } else {
                tracks.extend(next);
            }
            self.first += 1;
        }
        let last = tracks.last()?.id.clone();
        Some(QueueAction::PlayAfter {
            tracks,
            after: self.after.replace(last),
        })
    }
}

pub(super) fn next(s: &mut State, rows: &Arc<super::Rows>, index: usize) {
    let item = &rows.music.results[index].item;
    let queue = s.transport.catalog.play_id();
    let Some(session) = &mut s.quick.session else {
        return;
    };
    let batch = &mut session.picks;
    if queue != batch.queue {
        *batch = Batch {
            queue,
            ..Default::default()
        };
    }
    let order = batch.order.clone();
    let slot = order.lock_or_recover().reserve(rows, index);
    let source = s.source();
    let finish = move |s: &mut State, tracks| {
        if !valid(s, &source) || s.transport.catalog.play_id() != queue {
            return;
        }
        let edit = order
            .lock_or_recover()
            .finish(slot, tracks, |rows, index, text| {
                #[cfg(feature = "probe")]
                if Arc::ptr_eq(&s.quick.input.rows, &rows) {
                    s.quick.input.tag(index, text);
                }
                #[cfg(not(feature = "probe"))]
                super::live::tag(s, rows, index, text);
            });
        if let Some(edit) = edit {
            s.edit_queue(edit, source);
        }
    };
    if let HomeItem::Track(t) = item {
        finish(s, vec![t.clone()]);
    } else if let Some(page) = page(item) {
        let card = header(item);
        let source = s.source();
        let catalog = s.transport.catalog.clone();
        let post = s.post();
        task::boxed_on(&s.transport.runtime, async move {
            // One slot per press. Keep pages already read if a later one
            // fails, and release the following picks even on total failure.
            let mut tracks = Vec::new();
            let _ = load(&source, &catalog, &page, card.as_ref(), |_, part, _| {
                if catalog.play_id() != queue || !catalog.accepts_write(&source) {
                    return ControlFlow::Break(());
                }
                tracks.extend(part);
                // Of an artist only the page's own songs, as Play next does.
                if matches!(page, Place::Artist(_)) {
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            })
            .await;
            post.send(move |s| finish(s, tracks));
        });
    }
}

#[cfg(feature = "probe")]
#[test]
fn sidebar_play_keeps_a_rename_before_the_first_page() {
    let _scope = rune::tooling::HeadlessScopeGuard::enter();
    let mut s = crate::probe::start("playlist", true).unwrap();
    let p = crate::browse::playlist(&s).unwrap().clone();
    let id = p.summary.id.clone();
    let from = PlayingFrom::on_page(p.summary.title.clone(), Place::Playlist(id.clone()));
    let request = s.transport.catalog.request_play();
    s.quick.plays.push(Play {
        request,
        queue: None,
        mix: false,
        task: task::boxed_on(&s.transport.runtime, std::future::pending::<()>()),
    });
    s.browse.renamed(&id, &from.label, "New title");
    assert!(
        s.send(featherplay_controller::controller::Action::PlaylistChanged(
            id.clone(),
            Some("New title".into()),
            s.source()
        ))
    );
    let n = s.queue.asked;
    let origin = s.source();
    let part = (from, p.tracks, Some(HomeItem::Playlist(p.summary)));
    receive(&mut s, request, origin, Some(part));
    assert!(s.queue.asked > n);
    crate::probe::wait(
        &mut s,
        |s| Ok(s.player.as_ref().unwrap().queue.answered > n),
    )
    .unwrap();
    assert_eq!(s.browse.saves.local_title(&id.0), Some("New title"));
    assert_eq!(
        s.player.as_ref().unwrap().queue.playing_from.label,
        "New title"
    );
}

#[cfg(feature = "probe")]
#[test]
fn sidebar_play_keeps_loading_after_a_playlist_rename() {
    use featherplay_controller::controller::Action;
    let _scope = rune::tooling::HeadlessScopeGuard::enter();
    for mix in [false, true] {
        let mut s = crate::probe::start("playlist", true).unwrap();
        let p = crate::browse::playlist(&s).unwrap().clone();
        let id = p.summary.id;
        let from = PlayingFrom::on_page(p.summary.title, Place::Playlist(id.clone()));
        let request = s.transport.catalog.request_play();
        s.quick.plays.push(Play {
            request,
            queue: None,
            mix,
            task: task::boxed_on(&s.transport.runtime, std::future::pending::<()>()),
        });
        let deliver = |s: &mut State, from: &PlayingFrom, tracks: &[Track]| {
            let n = s.queue.asked;
            let part = (from.clone(), tracks.to_vec(), None);
            receive(s, request, s.source(), Some(part));
            assert!(s.queue.asked > n);
            crate::probe::wait(s, |s| Ok(s.player.as_ref().unwrap().queue.answered > n)).unwrap();
        };
        deliver(&mut s, &from, &p.tracks[..2]);
        assert_eq!(s.player.as_ref().unwrap().upcoming.len(), 1);
        s.browse.renamed(&id, &from.label, "New title");
        assert!(s.send(Action::PlaylistChanged(
            id,
            Some("New title".into()),
            s.source()
        )));
        crate::probe::wait(&mut s, |s| {
            Ok(s.player.as_ref().unwrap().queue.playing_from.label == "New title")
        })
        .unwrap();
        let other = PlayingFrom::on_page("New title", Place::Playlist(PlaylistId("other".into())));
        deliver(&mut s, &other, &p.tracks[2..]);
        assert_eq!(s.player.as_ref().unwrap().upcoming.len(), 1);
        deliver(&mut s, &from, &p.tracks[2..]);
        let player = s.player.as_ref().unwrap();
        assert_eq!(player.upcoming.len(), p.tracks.len() - 1);
        assert_eq!(player.queue.playing_from.label, "New title");
    }
}

#[cfg(feature = "probe")]
#[test]
fn late_playlist_pages_respect_queue_ownership_and_allow_skips_within_a_mix() {
    use featherplay_controller::controller::{Action, TogetherPhase, UiEvent};
    use featherplay_core::model::PlaylistId;

    let _scope = rune::tooling::HeadlessScopeGuard::enter();
    let mut s = crate::probe::start("still-home", true).unwrap();
    let page = Place::Playlist(PlaylistId("RDPN".into()));
    let track = s.current().unwrap().clone();
    let mut actions = s.transport.capture_actions();
    let start = |s: &mut State| {
        play_place(s, page.clone(), false);
        (s.quick.plays.last().unwrap().request, s.source())
    };
    // Hold the posted callbacks and deliver each page at the precise boundary.
    let mut deliver = |s: &mut State, (id, origin): &(u64, Arc<Source>)| {
        let part = (
            PlayingFrom::on_page("Mix", page.clone()),
            vec![track.clone()],
            None,
        );
        receive(s, *id, origin.clone(), Some(part));
        std::iter::from_fn(|| actions.try_recv().ok())
            .filter_map(|a| match a {
                Action::QueueFrom(QueueAction::PlayFrom { .. }, ..) => Some("play"),
                Action::QueueFrom(QueueAction::Extend { .. }, ..) => Some("extend"),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    let pending = start(&mut s);
    s.event(UiEvent::Together(Some(crate::rooms::tests::room(
        false,
        TogetherPhase::Open,
    ))));
    s.event(UiEvent::Together(None));
    assert!(deliver(&mut s, &pending).is_empty(), "room change");
    let pending = start(&mut s);
    s.event(UiEvent::Identity(Default::default()));
    assert!(deliver(&mut s, &pending).is_empty(), "identity change");
    let pending = start(&mut s);
    assert!(s.edit_queue(QueueAction::Replay(track.clone()), s.source()));
    assert!(deliver(&mut s, &pending).is_empty(), "replay");
    let pending = start(&mut s);
    s.transport.catalog.request_play();
    assert!(deliver(&mut s, &pending).is_empty(), "media key");

    let first = start(&mut s);
    let mix = start(&mut s);
    assert!(deliver(&mut s, &first).is_empty(), "superseded pick");
    assert_eq!(deliver(&mut s, &mix), ["play"]);
    s.transport.catalog.request_play();
    assert_eq!(deliver(&mut s, &mix), ["extend"]);
    s.transport.catalog.replace_queue();
    assert!(deliver(&mut s, &mix).is_empty(), "replaced queue");
}

#[tokio::test]
async fn mix_delivers_the_first_page_before_reading_the_rest_and_can_stop_there() {
    use featherplay_controller::fixtures::{FixtureSet, Fixtures};
    use featherplay_core::model::PlaylistId;
    let fixtures = Arc::new(Fixtures::load_set(FixtureSet::Recorded).unwrap());
    let source = Source::Fixtures(fixtures.clone());
    let catalog = Catalog::new(tokio::runtime::Handle::current()).unwrap();
    let mix = Place::Playlist(PlaylistId(
        "RDTMAK5uy_FIXTURE_MIX_100000000000000000000".into(),
    ));

    load(&source, &catalog, &mix, None, |_, tracks, _| {
        assert_eq!(tracks.len(), 5);
        ControlFlow::Break(())
    })
    .await
    .unwrap();
    assert_eq!(fixtures.reads("playlist_mix"), 1);

    let mut pages = Vec::new();
    load(&source, &catalog, &mix, None, |title, tracks, _| {
        assert_eq!(title, "Archive Mix");
        pages.push((tracks.len(), fixtures.reads("playlist_mix")));
        ControlFlow::Continue(())
    })
    .await
    .unwrap();
    assert_eq!(pages, [(5, 2), (3, 3), (0, 3)]);
}

/// The songs of the page come at once, then the rest of the artist's, none of them twice.
#[tokio::test]
async fn an_artist_goes_on_with_all_their_songs_after_the_top_ones() {
    use featherplay_controller::fixtures::{FixtureSet, Fixtures};
    use featherplay_core::model::ArtistId;
    let fixtures = Arc::new(Fixtures::load_set(FixtureSet::Recorded).unwrap());
    let source = Source::Fixtures(fixtures.clone());
    let catalog = Catalog::new(tokio::runtime::Handle::current()).unwrap();
    let artist = fixtures.artist().unwrap();
    let all = artist.songs_all.unwrap();
    let whole = fixtures.playlist(&all).unwrap().tracks;
    let read = fixtures.reads("playlist");

    let mut parts = Vec::new();
    let place = Place::Artist(ArtistId("artist".into()));
    load(&source, &catalog, &place, None, |name, tracks, _| {
        assert_eq!(name, artist.summary.name);
        parts.push((tracks, fixtures.reads("playlist") - read));
        ControlFlow::Continue(())
    })
    .await
    .unwrap();
    let [(first, 0), (rest, 1)] = &parts[..] else {
        panic!("{} parts", parts.len());
    };
    assert_eq!(*first, artist.top_songs);
    let mut want = whole.clone();
    want.retain(|t| first.iter().all(|top| top.id != t.id));
    assert!(!rest.is_empty() && *rest == want);

    // What the page has is left out, and so is a song that the list has twice.
    let known = HashSet::from([whole[1].id.clone(), whole[4].id.clone()]);
    others(&source, &catalog, &all, known.clone(), |tracks| {
        assert!(tracks.len() + 2 == whole.len());
        assert!(tracks.iter().all(|t| !known.contains(&t.id)));
        ControlFlow::Continue(())
    })
    .await
    .unwrap();
}

#[test]
fn shift_enter_keeps_press_order_even_when_a_slow_pick_fails() {
    use featherplay_controller::fixtures::{FixtureSet, Fixtures};
    let mut tracks = Fixtures::load_set(FixtureSet::Recorded)
        .unwrap()
        .radio()
        .unwrap()
        .into_iter();
    let first = tracks.next().unwrap();
    let second = tracks.next().unwrap();
    let mut batch = Order::default();
    let rows = Arc::new(super::Rows::default());
    let mut tags = Vec::new();
    let mut tag = |_, i, text: &'static str| tags.push((i, text));
    let album = batch.reserve(&rows, 0);
    let song = batch.reserve(&rows, 1);
    assert!(batch.finish(song, vec![second.clone()], &mut tag).is_none());
    let Some(QueueAction::PlayAfter {
        tracks,
        after: None,
    }) = batch.finish(album, vec![first.clone()], &mut tag)
    else {
        panic!()
    };
    assert_eq!(tracks, [first.clone(), second.clone()]);
    let failed = batch.reserve(&rows, 2);
    let song = batch.reserve(&rows, 3);
    assert!(batch.finish(song, vec![first.clone()], &mut tag).is_none());
    assert!(matches!(batch.finish(failed, vec![], tag),
        Some(QueueAction::PlayAfter { tracks, after: Some(id) }) if tracks == [first] && id == second.id));
    assert_eq!(
        tags,
        [
            (0, "Plays next"),
            (1, "Plays after it"),
            (2, "Couldn't load the songs."),
            (3, "Plays after it")
        ]
    );
}
