use super::*;

#[tokio::test]
async fn a_late_player_install_cannot_save_a_dropped_page_again() {
    let page = EMBED.replace(&config().visitor_data.unwrap(), "new");
    let (base, log) = test_server::serve(move |_, _, _| (200, page.clone()));
    let (r, dir) = seeded("late-install", &base);
    let old = r.inner.ready(VIDEO, None).await.unwrap();
    let player = {
        let mut state = r.inner.state.lock().await;
        state.as_mut().unwrap().player.take().unwrap()
    };
    r.inner.drop_page(Some(&old));
    r.inner.adopt(&player).await;
    assert!(
        r.inner.saved().is_none(),
        "late install saved a dropped visitor"
    );
    let new = r.inner.ready(VIDEO, None).await.unwrap();
    assert_eq!(new.config.visitor_data.as_deref(), Some("new"));
    r.inner.drop_page(Some(&old));
    assert_eq!(r.inner.ready(VIDEO, None).await.unwrap().page, new.page);
    let next = NativeResolver::with_dirs(dir.to_path_buf(), &base).unwrap();
    assert_eq!(
        next.inner.ready(VIDEO, None).await.unwrap().config,
        new.config
    );
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_late_refresh_cannot_replace_the_new_routes_page() {
    let (release, held) = std::sync::mpsc::channel();
    let held = Mutex::new(held);
    let started = Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    let (base, log) = test_server::serve(move |_, path, _| {
        let visitor = if path.starts_with("/embed/old?") {
            signal.notify_one();
            held.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            "old"
        } else {
            "new"
        };
        (200, EMBED.replace(&config().visitor_data.unwrap(), visitor))
    });
    let (r, dir) = seeded("route-refresh", &base);
    let old = r.inner.ready(VIDEO, None).await.unwrap();
    r.inner.state.lock().await.as_mut().unwrap().fetched = old.fetched - REFRESH_AFTER;
    r.refresh_if_stale("old");
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    r.route_changed();
    let new = r.inner.ready(VIDEO, None).await.unwrap();
    assert_eq!(new.config.visitor_data.as_deref(), Some("new"));
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while r.inner.refreshing.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(r.inner.ready(VIDEO, None).await.unwrap().page, new.page);
    let next = NativeResolver::with_dirs(dir.to_path_buf(), &base).unwrap();
    assert_eq!(
        next.inner.ready(VIDEO, None).await.unwrap().config,
        new.config
    );
    assert_eq!(log.lock().unwrap().len(), 2);
}
