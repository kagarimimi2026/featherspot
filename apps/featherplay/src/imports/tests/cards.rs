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
