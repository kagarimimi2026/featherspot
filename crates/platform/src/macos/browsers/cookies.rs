//! The cookies a closed browser kept in its temporary profile, read from its cookie database
//! (SQLite, through rusqlite with SQLite built in), and whether a running one has written the
//! session yet. Only a sign-in's own profile is ever opened, never a profile of the user's.
//! Cookie values are never logged, printed or written here.
//!
//! - **Firefox**: `cookies.sqlite`, table `moz_cookies`, unencrypted, read as on Linux.
//! - **Chromium**: its values are encrypted under a key in the login keychain that only the
//!   browser may read without the user's password, so they're never decrypted here: the app
//!   has the browser hand them over itself (`super::launch`). Only the names and hosts of its
//!   `cookies` table are read, to tell when the session has arrived
//!   ([`has_youtube_session`]).

use std::path::Path;

use featherplay_core::session::Cookie;
use rusqlite::{Connection, OpenFlags};

use super::Kind;

pub use crate::unix::cookies::Unreadable;
use crate::unix::cookies::firefox;

/// The cookies the browser of `kind` kept in `profile`: Firefox's, from disk. None when it
/// kept no database (it was closed before a page set one).
pub fn read(profile: &Path, kind: Kind) -> Result<Vec<Cookie>, Unreadable> {
    match kind {
        Kind::Chromium => Err(Unreadable::Keyring),
        Kind::Firefox => firefox(profile),
    }
}

/// Whether the running browser has written a YouTube session cookie (`SAPISID` or
/// `__Secure-3PAPISID` for a `youtube.com` host) to `profile` yet. Only names and hosts are
/// read, never a value, so the keychain isn't asked. Chromium holds its database locked while
/// it runs, so a copy is read (with Firefox's `-wal`), in a folder that's deleted after.
pub fn has_youtube_session(profile: &Path, kind: Kind) -> bool {
    let (db, query) = match kind {
        Kind::Chromium => (
            ["Default/Cookies", "Default/Network/Cookies"]
                .into_iter()
                .map(|p| profile.join(p))
                .find(|p| p.is_file()),
            "SELECT 1 FROM cookies WHERE name IN ('SAPISID', '__Secure-3PAPISID') \
             AND (host_key = 'youtube.com' OR host_key LIKE '%.youtube.com') LIMIT 1",
        ),
        Kind::Firefox => (
            Some(profile.join("cookies.sqlite")).filter(|p| p.is_file()),
            "SELECT 1 FROM moz_cookies WHERE name IN ('SAPISID', '__Secure-3PAPISID') \
             AND (host = 'youtube.com' OR host LIKE '%.youtube.com') LIMIT 1",
        ),
    };
    let Some(db) = db else {
        return false;
    };
    let Ok(dir) = tempdir_beside(profile) else {
        return false;
    };
    let copy = dir.join("cookies.sqlite");
    let found = std::fs::copy(&db, &copy).is_ok() && {
        let mut wal = db.clone().into_os_string();
        wal.push("-wal");
        let _ = std::fs::copy(&wal, dir.join("cookies.sqlite-wal"));
        Connection::open_with_flags(&copy, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .and_then(|c| c.query_row(query, [], |_| Ok(())))
            .is_ok()
    };
    let _ = std::fs::remove_dir_all(&dir);
    found
}

/// A new, empty folder for the copy, beside the profile (in the app's cache).
fn tempdir_beside(profile: &Path) -> std::io::Result<std::path::PathBuf> {
    let parent = profile.parent().unwrap_or(profile);
    let name = profile
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = parent.join(format!("{name}.peek"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The session is seen by name and host while the browser runs, from a copy that's
    /// deleted after; another site's `SAPISID` (Google's own, before the redirect) isn't it.
    #[test]
    fn a_youtube_session_is_seen_by_name_and_host_alone() {
        let profile = std::env::temp_dir().join(format!("signin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profile);
        std::fs::create_dir_all(profile.join("Default")).unwrap();
        assert!(
            !has_youtube_session(&profile, Kind::Chromium),
            "no database yet"
        );
        let db = Connection::open(profile.join("Default/Cookies")).unwrap();
        db.execute_batch(
            "CREATE TABLE cookies (host_key TEXT, name TEXT, encrypted_value BLOB);
             INSERT INTO cookies VALUES ('.google.com', 'SAPISID', x'763130');",
        )
        .unwrap();
        assert!(
            !has_youtube_session(&profile, Kind::Chromium),
            "Google's, not YouTube's"
        );
        db.execute(
            "INSERT INTO cookies VALUES ('.youtube.com', '__Secure-3PAPISID', x'763130')",
            [],
        )
        .unwrap();
        assert!(has_youtube_session(&profile, Kind::Chromium));
        let peek = profile.with_file_name(format!(
            "{}.peek",
            profile.file_name().unwrap().to_string_lossy()
        ));
        assert!(!peek.exists(), "the copy is deleted");
        std::fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn one_bad_firefox_row_does_not_hide_the_rest() {
        let profile = std::env::temp_dir().join(format!("firefox-rows-{}", std::process::id()));
        std::fs::create_dir(&profile).unwrap();
        let db = Connection::open(profile.join("cookies.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE moz_cookies(name, value, host, path, expiry, isSecure, originAttributes);
             INSERT INTO moz_cookies VALUES ('bad', x'ff', 'example.org', '/', 1, 0, '');
             INSERT INTO moz_cookies VALUES ('ok', 'test', 'example.org', '/', 2, 1, '');",
        )
        .unwrap();
        drop(db);
        let rows = read(&profile, Kind::Firefox);
        std::fs::remove_dir_all(&profile).unwrap();
        let rows = rows.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "ok");
    }

    #[test]
    fn a_chromium_profile_is_never_decrypted_here() {
        assert_eq!(
            read(Path::new("/nonexistent"), Kind::Chromium),
            Err(Unreadable::Keyring)
        );
        assert_eq!(
            read(Path::new("/nonexistent"), Kind::Firefox),
            Ok(Vec::new())
        );
    }
}
