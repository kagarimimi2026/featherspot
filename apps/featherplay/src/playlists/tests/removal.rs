use super::*;

#[test]
fn two_quick_removals_keep_the_latest_song_and_undo_target() {
    let _scope = rune::tooling::HeadlessScopeGuard::enter();
    let s = crate::probe::start("playlist", true).unwrap();
    let mut rt = browse::tests::still(s, (1280., 900.));
    let list = browse::playlist(&rt.state).unwrap();
    let playlist = list.summary.clone();
    let second = list.tracks[1].display_title().to_string();
    let _actions = rt.state.transport.capture_actions();
    let mut remove_first = || {
        rt.click("playlist-pick-0");
        rt.click("picked-remove");
        rt.state.playlists.leaving.as_ref().unwrap().id
    };
    let [first, last] = [remove_first(), remove_first()];
    assert_ne!(first, last);
    let s = &mut rt.state;
    for id in [first, last] {
        let pending = PendingRemovalState {
            id,
            playlist: playlist.id.clone(),
            count: 1,
            hold: std::time::Duration::from_secs(5),
        };
        s.event(UiEvent::Playlist(PlaylistEvent::PendingRemoval(Some(
            pending,
        ))));
    }
    let line = s.said().unwrap();
    assert!(
        line.contains(&second) && line.contains(&playlist.title),
        "{line}"
    );
    let mut actions = s.transport.capture_actions();
    undo_removal(s, first);
    undo_removal(s, last);
    assert!(matches!(actions.try_recv().unwrap(),
        Action::PlaylistFrom(PlaylistAction::UndoRemoval(Some(id)), _) if id == last));
}
