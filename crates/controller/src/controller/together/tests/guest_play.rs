use super::*;

/// A guest's local connection stopped playback. Host updates must not keep
/// pressing Play on their behalf while the player asks them to wait.
#[tokio::test]
async fn a_guests_failed_stream_waits_for_play_before_following_again() {
    use crate::controller::tests::{offline, track};
    use featherplay_core::failure::Failure;

    let home = crate::test_home("guest-network");
    let mut c = offline(featherplay_store::Paths::from_home(&home)).await;
    c.ui.catalog.set(crate::catalog::Source::Unreachable);
    c.settings.listen_together_relay = "http://127.0.0.1:1".into();
    let target = Target::Join {
        code: RoomCode::parse("ABCD-2345").unwrap(),
        token: None,
    };
    c.together_connect(target, Duration::from_secs(3600), false);
    let room = c.together.room.as_mut().unwrap();
    room.view.phase = Phase::Open;
    room.owns_queue = true;
    room.follow(follow(0, true, Instant::now()).state, 0);
    let id = TrackId("aaaaaaaaaaa".into());
    c.player.handle(Input::Enqueue(vec![track(&id.0)]));
    c.input(Input::Resolved {
        id,
        result: Err(Failure::network("offline")),
    });
    assert!(matches!(c.player.status(), Status::Stopped(_)));
    c.together_tick();
    assert!(!c.player.wants_play(), "the room restarted a failed stream");
    assert!(!c.together.room.as_ref().unwrap().view.following);
    c.action(crate::controller::Action::Toggle);
    assert!(c.player.wants_play());
    assert!(c.together.room.as_ref().unwrap().view.following);

    // A missing copy, unlike a connection failure, ends with the host's next song.
    c.together_sit_out("aaaaaaaaaaa");
    for paused in [false, true] {
        if paused {
            c.together_paused_here();
        }
        c.action(crate::controller::Action::Toggle);
        assert!(c.together.room.as_ref().unwrap().view.following);
        assert!(!c.player.wants_play(), "retried the unavailable song");
    }
    let room = c.together.room.as_mut().unwrap();
    room.loaded = Some(Instant::now());
    let mut next = follow(0, true, Instant::now()).state;
    next.track = Some(song("bbbbbbbbbbb", Some(200_000)));
    room.follow(next, 0);
    for paused in [false, true] {
        if paused {
            c.together_paused_here();
        }
        c.together_tick();
        c.action(crate::controller::Action::Toggle);
        let room = c.together.room.as_ref().unwrap();
        assert!(room.view.following, "Play detached the guest");
        assert!(room.due.is_some(), "lost the replacement load");
        assert!(!c.player.wants_play(), "Play restarted the previous song");
    }
    c.together.room.as_mut().unwrap().loaded = None;
    c.together_due();
    assert_eq!(c.player.queue().current().unwrap().id.0, "bbbbbbbbbbb");
    assert!(c.player.wants_play());
}
