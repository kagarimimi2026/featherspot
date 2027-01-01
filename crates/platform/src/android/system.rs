//! Local time, OS version, and locale helpers on Android.

use std::time::{SystemTime, UNIX_EPOCH};

pub use crate::common::system::*;

pub fn clock_format() -> ClockFormat {
    ClockFormat::H24
}

pub fn local_time() -> LocalTime {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let millis = since.subsec_millis() as u16;
    let secs = since.as_secs();
    if let Some(t) = local(secs) {
        return LocalTime { millis, ..t };
    }
    let (year, month, day) = civil(secs / 86_400);
    let of_day = secs % 86_400;
    LocalTime {
        year,
        month,
        day,
        hour: (of_day / 3600) as u16,
        minute: (of_day / 60 % 60) as u16,
        second: (of_day % 60) as u16,
        millis,
    }
}

pub fn languages() -> Vec<String> {
    languages_from_env(|name| std::env::var(name).ok())
}

fn local(secs: u64) -> Option<LocalTime> {
    let t = libc::time_t::try_from(secs).ok()?;
    // SAFETY: an all-zero `tm` is a valid value of the plain C struct.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: valid pointers to locals; `localtime_r` is thread-safe.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return None;
    }
    let field = |v: libc::c_int| u16::try_from(v).ok();
    Some(LocalTime {
        year: field(tm.tm_year + 1900)?,
        month: field(tm.tm_mon + 1)?,
        day: field(tm.tm_mday)?,
        hour: field(tm.tm_hour)?,
        minute: field(tm.tm_min)?,
        second: field(tm.tm_sec.min(59))?,
        millis: 0,
    })
}

fn civil(days: u64) -> (u16, u16, u16) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year as u16, month as u16, day as u16)
}

pub fn processor_name() -> Option<String> {
    None
}

pub fn os_version() -> String {
    "Android".to_string()
}

pub fn keep_awake(_on: bool) {}
