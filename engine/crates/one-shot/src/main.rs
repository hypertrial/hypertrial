//! The `hypertrial-one-shot` program. The run itself is in the library; this file only wires the production ports: the
//! macOS Keychain for the key and the OpenAI endpoint for the call. It is the only place either is named.

use hypertrial_model::{OpenAiKey, OpenAiProvider, Provider, SystemStore};
use hypertrial_one_shot::{Ports, run};
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let store = SystemStore::new();
    let provider = |key: OpenAiKey| -> Box<dyn Provider> { Box::new(OpenAiProvider::new(key)) };
    let recorded_at = rfc3339_now();
    let outcome = run(
        &args,
        &Ports {
            store: &store,
            provider: &provider,
            recorded_at: &recorded_at,
        },
    );
    if !outcome.stdout.is_empty() {
        println!("{}", outcome.stdout);
    }
    if !outcome.stderr.is_empty() {
        eprintln!("{}", outcome.stderr);
    }
    std::process::exit(outcome.exit);
}

/// The current time as RFC 3339 UTC text, for the transfer log. The library reads no clock.
fn rfc3339_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let of_day = seconds % 86_400;
    // H. Hinnant's civil_from_days: the proleptic Gregorian date of a day count since 1970-01-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}
