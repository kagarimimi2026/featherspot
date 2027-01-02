use super::*;

#[tokio::test]
async fn a_refused_file_keeps_its_manifest_without_a_range_check() {
    let chain = Chain::default();
    chain.refused(&other(), NATIVE_URL);
    let master = "https://manifest.googlevideo.com/api/manifest/hls_playlist/";
    let mut backup = stream(VISIONOS_URL);
    backup.hls = Some(master.into());
    let s = Script::default().check(Check::Refused);
    s.native.lock().unwrap().push_back(Some(Ok(backup.clone())));
    assert_eq!(url(within(chain.resolve(&s, &id())).await), master);
    assert_eq!(s.calls(), ["native", "check"]);
    assert!(backup.use_hls());
    s.native.lock().unwrap().push_back(Some(Ok(backup.clone())));
    assert_eq!(url(within(chain.resolve(&s, &id())).await), master);
    assert_eq!(s.calls(), ["native"], "no Range on a manifest");

    let s = Script::default().fresh(Ok(backup));
    let Some(One::Plays(hls)) = chain.fresh_step(&s, &id(), true).await else {
        panic!("lost the fresh manifest");
    };
    assert_eq!((hls.url.as_str(), hls.itag), (master, 234));
    assert_eq!(s.calls(), ["fresh"]);
}

#[tokio::test]
async fn a_fresh_file_refused_in_doubt_keeps_its_hls_backup() {
    let master = "https://manifest.googlevideo.com/api/manifest/hls_playlist/";
    let mut file = stream(VISIONOS_URL);
    file.hls = Some(master.into());
    let s = Script::default().fresh(Ok(file)).check(Check::Refused);
    let Some(One::Plays(hls)) = Chain::default().fresh_step(&s, &id(), true).await else {
        panic!("lost the fresh file's backup");
    };
    assert_eq!((hls.url.as_str(), hls.itag), (master, 234));
    assert_eq!(s.calls(), ["fresh", "check"]);
}
