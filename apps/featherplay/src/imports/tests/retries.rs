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
