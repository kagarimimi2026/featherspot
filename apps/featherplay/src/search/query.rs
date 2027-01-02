//! Classify before requesting either completions or results. A pasted invitation,
//! credential or unfamiliar URL must never become a suggestion query.

use featherplay_controller::link::elsewhere::{self, Service};
use featherplay_controller::link::{self, Link};
use featherplay_integrations::together::RoomCode;

#[derive(Debug, PartialEq)]
pub(crate) enum Query {
    Music,
    Destination(Link),
    /// A link of another service, and whether it says that it is a playlist.
    Elsewhere(Service, bool),
    Invite,
    Unsupported,
}

pub(crate) fn classify(text: &str) -> Query {
    if RoomCode::parse(text).is_some()
        || text
            .as_bytes()
            .windows(6)
            .any(|s| s.eq_ignore_ascii_case(b"/join/"))
    {
        return Query::Invite;
    }
    if text.contains('/')
        && let Some(link) = link::parse(text)
    {
        return Query::Destination(link);
    }
    if let Some((service, playlist)) = elsewhere::find(text) {
        return Query::Elsewhere(service, playlist);
    }
    // Sharing apps sometimes add a title or a message around the code.
    let mut previous = "";
    for word in text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        if (word.len() == 8 && RoomCode::parse(word).is_some())
            || (previous.len() == 4
                && word.len() == 4
                && word.as_bytes()[0].is_ascii_digit()
                && RoomCode::parse(&format!("{previous}{word}")).is_some())
        {
            return Query::Invite;
        }
        previous = word;
    }
    if text.split_whitespace().any(private_or_link) {
        return Query::Unsupported;
    }
    Query::Music
}

fn private_or_link(word: &str) -> bool {
    let word = word.trim_matches(['(', ')', '[', ']', '<', '>', '"', ',', ';', '.']);
    if word.contains("//")
        || (word != "=" && word.contains('='))
        || word.eq_ignore_ascii_case("bearer")
        || ["authorization:", "cookie:", "token:"]
            .iter()
            .any(|key| word.eq_ignore_ascii_case(key))
    {
        return true;
    }
    // Opaque token-like values, even if copied without their URL or header.
    if word.len() >= 32
        && word.bytes().any(|b| b.is_ascii_digit())
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_' | b'.'))
    {
        return true;
    }
    if let Some((scheme, rest)) = word.split_once(':')
        && !rest.is_empty()
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
    {
        // Credentials and addresses can also look like two ordinary words.
        const PRIVATE: &str = "authorization bearer cookie token password passwd pwd apikey \
                               secret mailto skype tel geo bitcoin http https ftp file data urn";
        return !scheme.bytes().all(|c| c.is_ascii_alphabetic())
            || PRIVATE
                .split_ascii_whitespace()
                .any(|key| scheme.eq_ignore_ascii_case(key))
            || !rest
                .trim_end_matches(['!', '?'])
                .split(['-', '\'', '’'])
                .all(|part| !part.is_empty() && part.chars().all(char::is_alphabetic));
    }
    let host = word.split(['/', '?', '#', ':']).next().unwrap_or_default();
    host.rsplit_once('.').is_some_and(|(name, suffix)| {
        // A bare dotted stage name can end in an initial and a short word (will.i.am).
        let dotted_initial = suffix.len() == 2
            && name.rsplit_once('.').is_some_and(|(first, initial)| {
                !first.eq_ignore_ascii_case("www")
                    && first.chars().all(char::is_alphabetic)
                    && initial.len() == 1
                    && initial.as_bytes()[0].is_ascii_alphabetic()
            });
        !name.is_empty()
            && (word.len() != host.len()
                || !dotted_initial && suffix.len() >= 2 && suffix.chars().all(char::is_alphabetic)
                || host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    && host.matches('.').count() == 3)
    })
}

pub(crate) fn single_line(text: &str) -> String {
    text.split(|ch: char| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_private_pastes_out_of_both_search_and_suggestions() {
        for text in [
            "join ABCD-2345!",
            "https://example.org/JOIN/invalid",
            "abcd 2345",
        ] {
            assert_eq!(classify(text), Query::Invite);
        }
        for text in "X-Api-Key:private Access-Token:private K-pop:Rock’n’Roll token=discard \
                     vault:track:4kQ2vN8sLr vault:track:abc urn:isbn:123 tel:123 geo:42,12 \
                     bitcoin:abc123 mailto:alice skype:alice cookie:session PASSWORD:private \
                     passwd:private pwd:private secret:private Token:Private Re:Stage?play \
                     Re:Stage@home Re:Stage%20 Re:Stage/live Re:Stage=live Re:--- Re:?"
            .split_ascii_whitespace()
            .chain([
                "https://youtu.be/invalid?si=discard",
                "https://youtube.com.example.org/watch?v=UjiL0RxrDAI",
                "Listen at example.org/song",
                "Authorization: Bearer discard",
                "Proxy-Authorization:Basic dXNlcjpwYXNz",
                "Cookie: Live",
                "Token: Live",
            ])
        {
            assert_eq!(classify(text), Query::Unsupported, "{text}");
        }
        let text = "My mix https://open.spotify.com/playlist/4kQ2vN8sLr?si=discard";
        assert_eq!(classify(text), Query::Elsewhere(Service::Spotify, true));
        for text in [
            "Vault:Private",
            "Re:Zero",
            "Secret: Garden",
            "Data: Live",
            "re:zero",
            "NieR:Automata",
            "Re:ゼロ",
            "Re:Stage!",
            "Re:Start?",
            "Re:Don't",
            "Pop:Rock’n’Roll",
            "Password: Love",
            "Bearer: Ballad",
            "PWD: Live",
            "AC/DC",
            "R.E.M.",
            "will.i.am",
            "P!nk feat. 歌",
            "3:15",
            "Ed Sheeran =",
        ] {
            assert_eq!(classify(text), Query::Music, "{text}");
        }
        assert_eq!(
            single_line("  daft  \r\n  punk\t\tlive  "),
            "daft punk live"
        );
    }

    proptest::proptest! {
        #[test]
        fn only_two_words_can_turn_a_scheme_into_a_title(
            scheme in "[A-Za-z][A-Za-z0-9+.-]{0,20}",
            spaced in "Password|Bearer|PWD|[A-Za-z]{1,16}",
            word in "[A-Za-zゼロ]{1,16}",
            inside in "[:/@%=?#0-9.+_!&;,]",
            tail in "[A-Za-z]{1,16}",
        ) {
            // Every nonempty scheme payload was refused, even inside a longer query.
            let input = format!("mix {scheme}:{word}{inside}{tail}");
            proptest::prop_assert_ne!(classify(&input), Query::Music);
            if !matches!(spaced.to_ascii_lowercase().as_str(), "authorization" | "cookie" | "token") {
                proptest::prop_assert_eq!(classify(&format!("{spaced}: Live")), Query::Music);
            }
            if !scheme.bytes().all(|b| b.is_ascii_alphabetic()) {
                proptest::prop_assert_ne!(classify(&format!("{scheme}:{word}")), Query::Music);
            }
            let title = format!("Re:{word}-{tail}!");
            proptest::prop_assert_eq!(classify(&title), Query::Music);
        }

        #[test]
        fn a_shared_song_only_contributes_its_id(id in "[a-zA-Z0-9_-]{11}", tag in "[a-z0-9_-]{0,80}") {
            let input = format!("\r\n https://youtu.be/{id}?si={tag}&t=20 \t");
            let expected = Link::Track(featherplay_core::model::TrackId(id));
            proptest::prop_assert_eq!(classify(&single_line(&input)), Query::Destination(expected));
        }
    }
}
