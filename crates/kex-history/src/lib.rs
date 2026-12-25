//! The history index: which commits changed a file, which mails those
//! commits link to, and how commits relate to each other.
//!
//! Every function here is pure. `kex-history-build` reads Git and writes the
//! index, `kex-data` fetches it, and the browser parses the same text.
//!
//! The published form is zlib-compressed shards, one after another, and the
//! zlib-compressed [`index::Root`], which says where each shard starts and
//! which shard answers a path, a commit ID or a Message-ID. They are stored
//! in the pack of the published data, or beside it as `history.pack` and
//! `history.z`.
//!
//! A reader fetches the root once, then one shard per question.

pub mod build;
pub mod index;
pub mod lore;
pub mod message;

/// The UTC calendar date of a Unix time, as (year, month, day).
pub fn date(time: i64) -> (i64, u32, u32) {
    let days = time.div_euclid(86400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// [`date`] as `YYYY-MM-DD`.
pub fn iso_date(time: i64) -> String {
    let (y, m, d) = date(time);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_follow_the_gregorian_calendar() {
        assert_eq!(iso_date(0), "1970-01-01");
        assert_eq!(iso_date(-1), "1969-12-31");
        assert_eq!(iso_date(951_782_400), "2000-02-29");
        assert_eq!(iso_date(1_694_190_174), "2023-09-08");
        assert_eq!(iso_date(1_709_251_199), "2024-02-29");
        assert_eq!(iso_date(1_709_251_200), "2024-03-01");
        assert_eq!(iso_date(4_102_444_799), "2099-12-31");
    }
}
