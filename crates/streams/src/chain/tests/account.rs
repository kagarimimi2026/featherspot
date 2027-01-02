use super::*;

/// An age-restricted song is asked once as the signed-in account, and that answer ends the
/// resolve: it plays, or the account may not play it either. No yt-dlp step runs, and the
/// song's next resolve asks as the account at once. A row that may not be clicked is left
/// for the click; signed out, the resolve ends at once.
#[tokio::test]
async fn an_age_restricted_song_asks_as_the_account_alone() {
    let chain = Chain::default();
    let s = Script::default()
        .native(Err(age_gated()))
        .signed(Ok(signed_stream()));
    let got = within(chain.resolve(&s, &id())).await.unwrap();
    assert_eq!(got.via, Via::NativeSigned);
    assert_eq!(s.calls(), ["native", "signed"]);
    assert_eq!(chain.take_fallback_reason(&id()), None);
    // Known now: the anonymous steps aren't asked again.
    let s = Script::default().signed(Ok(signed_stream()));
    assert!(within(chain.resolve(&s, &id())).await.is_ok());
    assert_eq!(s.calls(), ["signed"]);

    // Not age-verified: the account's answer is an age check too.
    let s = Script::default()
        .native(Err(age_gated()))
        .signed(Err(age_gated()));
    let e = within(Chain::default().resolve(&s, &id()))
        .await
        .unwrap_err();
    assert!(
        matches!(
            e,
            ResolveError::AgeRestricted {
                signed_in: true,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(s.calls(), ["native", "signed"]);

    for (message, signed_in) in [
        ("LOGIN_REQUIRED", Some(false)),
        ("LOGIN_REQUIRED: confirm you're not a bot", Some(true)),
        ("account request refused", None),
    ] {
        let s = Script::default().signed(Err(NativeError::Skip(message.into())));
        let expected = match signed_in {
            Some(signed_in) => ResolveError::BotCheck {
                signed_in,
                message: message.into(),
            },
            None => ResolveError::Unavailable(message.into()),
        };
        assert_eq!(
            within(chain.resolve(&s, &id())).await.unwrap_err(),
            expected
        );
    }

    // The native step off: yt-dlp's embedded client says so, and the default clients are
    // skipped.
    let s = Script {
        no_native: true,
        ..Script::default()
    }
    .embedded(Err(failed(
        "ERROR: [youtube] TxEHAQ7-bms: Sorry, this content is age-restricted",
    )))
    .signed(Ok(signed_stream()));
    assert!(within(Chain::default().resolve(&s, &id())).await.is_ok());
    assert_eq!(s.calls(), ["embedded", "signed"]);

    let s = Script::default()
        .native(Err(age_gated()))
        .signed(Ok(signed_stream()));
    let urgent = Notify::new();
    let e = within(Chain::default().resolve_ahead(&s, &id(), &urgent, Ahead::Maybe)).await;
    assert_eq!(e.unwrap_err(), ResolveError::Deferred);
    assert_eq!(s.calls(), ["native"]);

    let s = Script::default().native(Err(age_gated()));
    let e = within(Chain::default().resolve(&s, &id()))
        .await
        .unwrap_err();
    assert!(
        matches!(
            e,
            ResolveError::AgeRestricted {
                signed_in: false,
                ..
            }
        ),
        "{e:?}"
    );
}
