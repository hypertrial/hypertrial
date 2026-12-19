//! The two ports the CLI supplies from the operating system: the wall clock and the randomness of check nonces.

use hypertrial_orchestration::ports::{Clock, NonceSource, Timestamp};
use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Read};
use std::time::{SystemTime, UNIX_EPOCH};

/// The wall clock, in UTC.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        Timestamp::new(&format_utc(seconds)).expect("a formatted UTC instant is a valid timestamp")
    }
}

/// Formats seconds since the Unix epoch as `YYYY-MM-DDTHH:MM:SSZ`. The date is the proleptic Gregorian calendar.
pub fn format_utc(seconds: u64) -> String {
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let second_of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        second_of_day / 3600,
        (second_of_day % 3600) / 60,
        second_of_day % 60
    )
}

/// The civil date of a day count from 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

/// Nonces from the operating system's randomness, 32 bytes each, as 64 lowercase hex digits.
pub struct OsNonce {
    source: RefCell<File>,
}

impl OsNonce {
    /// Opens the operating system's random source. Fails when it cannot be opened, so no run starts without nonces.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            source: RefCell::new(File::open("/dev/urandom")?),
        })
    }
}

impl NonceSource for OsNonce {
    /// Panics when the random source cannot be read in the middle of a run. A check cannot be given a nonce then, and
    /// a run must not go on without one.
    fn next_nonce(&self) -> String {
        let mut bytes = [0u8; 32];
        self.source
            .borrow_mut()
            .read_exact(&mut bytes)
            .expect("the operating system's random source can be read");
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::format_utc;

    #[test]
    fn utc_instants_are_formatted_as_timestamps() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(951_868_799), "2000-02-29T23:59:59Z");
        assert_eq!(format_utc(1_797_681_600), "2026-12-19T12:00:00Z");
    }
}
