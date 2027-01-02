//! Firefox: `cookies.sqlite`, table `moz_cookies`
//! (`netwerk/cookie/CookiePersistentStorage.cpp`, schema 17): `name`, `value`, `host`
//! (`.youtube.com` for a domain cookie, as Chromium's `host_key`), `path`, `expiry`,
//! `isSecure`, `originAttributes` (with `partitionKey=` for a partitioned cookie). `expiry`
//! is in milliseconds from schema 16 (Firefox 142, which multiplied the old seconds by
//! 1000), so the schema (`PRAGMA user_version`) says which. Only cookies with an expiry are
//! written; the database is in WAL mode, so it's opened for writing, which lets SQLite take
//! in the `-wal` file a killed Firefox leaves.

use std::path::Path;

use featherplay_core::session::Cookie;
use rusqlite::{Connection, OpenFlags};

/// Why a profile's cookies couldn't be read.
#[derive(Debug, PartialEq, Eq)]
pub enum Unreadable {
    /// Chromium needs the desktop keyring to decrypt its cookies.
    Keyring,
    Store(String),
}

pub(crate) fn store(what: &str) -> impl FnOnce(rusqlite::Error) -> Unreadable + '_ {
    // rusqlite's message names the column or the SQL, never a value.
    move |e| Unreadable::Store(format!("{what}: {e}"))
}

/// Opens an existing database for writing (`-wal` files get taken in), creating nothing.
pub(crate) fn open(db: &Path) -> Result<Connection, Unreadable> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(db, flags).map_err(store("opening the cookie store"))
}

pub(crate) fn firefox(profile: &Path) -> Result<Vec<Cookie>, Unreadable> {
    let db = profile.join("cookies.sqlite");
    if !db.is_file() {
        return Ok(Vec::new());
    }
    let db = open(&db)?;
    let schema: i64 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(store("the store's version"))?;
    let per_second = if schema >= 16 { 1000.0 } else { 1.0 };
    let mut rows = db
        .prepare(
            "SELECT name, value, host, path, expiry, isSecure, originAttributes FROM moz_cookies",
        )
        .map_err(store("the moz_cookies table"))?;
    // A row conversion can fail independently of stepping through the database.
    let rows = rows
        .query_map([], |r| Ok(firefox_row(r, per_second)))
        .map_err(store("the moz_cookies table"))?;
    let mut out = Vec::new();
    for row in rows {
        match row.map_err(store("a cookie"))? {
            Ok(cookie) => out.push(cookie),
            Err(_) => log::warn!("sign-in cookies: skipped an unreadable Firefox row"),
        }
    }
    Ok(out)
}

fn firefox_row(r: &rusqlite::Row<'_>, per_second: f64) -> rusqlite::Result<Cookie> {
    let text = |i| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
    Ok(Cookie {
        name: text(0)?,
        value: text(1)?,
        domain: text(2)?,
        path: text(3)?,
        expires: Some(r.get::<_, i64>(4)? as f64 / per_second),
        secure: r.get(5)?,
        partitioned: text(6)?.contains("partitionKey="),
    })
}
