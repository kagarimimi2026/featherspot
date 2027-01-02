use super::*;

#[test]
fn retrying_after_creation_shows_search_progress_and_can_continue() {
    let _scope = HeadlessScopeGuard::enter();
    for state in ["half", "unseen", "lost"] {
        let folder = tempfile::tempdir().unwrap();
        let (mut rt, book) = library(Book::default(), folder.path());
        rt.update(|s, tx| {
            preview(s, state, tx).unwrap();
            let wish = s.imports.wish_mut().unwrap();
            wish.songs[5].state = Answer::Failed;
            let sent = wish.sent();
            page::show(s, 5, tx);
            page::again(s, 5, tx);
            assert_eq!(stands(s), Some(Stand::Runs), "{state}");
            let number = s.imports.run.as_ref().unwrap().number;
            came(s, number, Step::Offline);
            assert_eq!(stands(s), Some(Stand::Away));
            stop(s);
            assert_eq!(stands(s), Some(Stand::Stopped));
            assert_eq!(s.imports.wish().unwrap().sent(), sent);
        });
        rt.frame(0.1);
        assert!(rt.presented("import-go-on").is_some());
        assert!(rt.presented("import-create").is_none());
        assert_eq!(book.lock().unwrap().writes, 0);
    }
}

#[test]
fn songs_found_is_announced_only_away_from_the_finished_playlist() {
    let _scope = HeadlessScopeGuard::enter();
    for (page, list) in [(Page::Import, 0), (Page::NowPlaying, 0), (Page::Import, 1)] {
        let folder = tempfile::tempdir().unwrap();
        let (mut rt, _) = library(Book::default(), folder.path());
        rt.update(|s, tx| {
            preview(s, "many", tx).unwrap();
            s.imports.wish_mut().unwrap().search_again(|at, _| at == 5);
            run(s, 7);
            let number = s.imports.run.as_ref().unwrap().number;
            if list != 0 {
                s.imports.at.insert(7, list);
            }
            if page != Page::Import {
                s.navigate(page);
            }
            s.dismiss_notice();
            came(s, number, Step::Found(5, Found::Missing));
            ended(s, number, Ok(()));
            stop(s);
        });
        let away = page != Page::Import || list != 0;
        assert_eq!(
            rt.state
                .said()
                .is_some_and(|line| line.contains("songs found")),
            away,
            "{page:?}, playlist {list}"
        );
        if away {
            rt.frame(0.1);
            press(&mut rt, "notice-act");
            assert_eq!(rt.state.page, Page::Import);
            assert_eq!(rt.state.imports.shown().unwrap().1, 0);
        }
    }
}
