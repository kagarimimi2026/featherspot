use super::*;

#[test]
fn the_chosen_group_does_not_describe_the_one_remaining_check() {
    let _scope = HeadlessScopeGuard::enter();
    let folder = tempfile::tempdir().unwrap();
    let (mut rt, _) = library(Book::default(), folder.path());
    rt.update(|s, tx| {
        preview(s, "first", tx).unwrap();
        s.imports.wish_mut().unwrap().songs.truncate(3);
        changed(s);
    });
    rt.frame(0.1);
    press(&mut rt, "import-first-careful");
    assert_eq!(rt.state.imports.wish().unwrap().counts().check, 1);
    assert!(rt.presented("import-first-undo").is_some());
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("1 live recording"))
    );
}

fn manual_search(folder: &Path) -> Runtime<State> {
    let (mut rt, _) = library(Book::default(), folder);
    rt.set_system_reduced_motion(false);
    rt.update(|s, tx| {
        preview(s, "done", tx).unwrap();
        page::show(s, 0, tx);
        page::by_hand(s, 0, true, tx);
        let mut other = songs(s)[1].clone();
        other.title = "An unchosen answer".into();
        s.imports.page.card_mut(0).unwrap().hand.found = Some(vec![other.into()]);
    });
    rt.frame(0.01);
    rt.settle_all();
    rt
}

#[test]
fn closing_a_search_keeps_the_unchosen_answer_out_of_the_row() {
    let _scope = HeadlessScopeGuard::enter();
    let folder = tempfile::tempdir().unwrap();
    let mut rt = manual_search(folder.path());
    rt.update(|s, tx| page::shut(s, 0, tx));
    rt.frame(0.02);
    assert!(rt.state.imports.page.card(0).unwrap().motion.moving());
    let outside = rt.elements().into_iter().any(|e| {
        e.text.as_deref() == Some("An unchosen answer") && !e.path.contains("import-pick-0-0/")
    });
    assert!(!outside, "the manual answer moved into the matched row");
}

#[test]
fn the_next_card_shows_closest_while_a_manual_search_closes() {
    let _scope = HeadlessScopeGuard::enter();
    let folder = tempfile::tempdir().unwrap();
    let mut rt = manual_search(folder.path());
    rt.update(|s, tx| page::show(s, 2, tx));
    rt.frame(0.02);
    assert_eq!(rt.state.imports.page.cards.len(), 2);
    assert!(
        rt.elements().iter().any(|e| {
            e.path.contains("import-pick-2-0/") && e.text.as_deref() == Some("Closest")
        })
    );
}

#[test]
fn overlapping_searches_have_separate_fields_and_actions() {
    let _scope = HeadlessScopeGuard::enter();
    let folder = tempfile::tempdir().unwrap();
    let mut rt = manual_search(folder.path());
    rt.update(|s, tx| {
        page::show(s, 1, tx);
        page::by_hand(s, 1, true, tx);
    });
    rt.frame(0.02);
    assert_eq!(rt.state.imports.page.cards.len(), 2);
    let mut keys = HashSet::new();
    for e in rt.elements() {
        if let Some(key) = e.key.as_deref().filter(|key| key.starts_with("import-")) {
            assert!(keys.insert(key.to_owned()), "duplicate key {key}");
        }
    }
    assert_eq!(rt.presented_focus_key(), Some("import-hand-1"));
}
