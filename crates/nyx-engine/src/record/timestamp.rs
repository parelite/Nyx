use chrono::{DateTime, NaiveDateTime, SecondsFormat, Timelike as _, Utc};

/// A fixed-width UTC format, so SQLite text comparisons order the same way time does.
pub fn format_timestamp(timestamp: &DateTime<Utc>) -> String {
    timestamp.to_rfc3339_opts(SecondsFormat::Micros, true)
}

/// Naive datetimes are read as UTC. Precision stops at microseconds, Postgres's limit, so a
/// nanosecond timestamp compares the same everywhere.
pub fn parse_timestamp(text: &str) -> Option<DateTime<Utc>> {
    let timestamp = match DateTime::parse_from_rfc3339(text) {
        Ok(timestamp) => timestamp.with_timezone(&Utc),
        Err(_) => NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f").ok()?.and_utc(),
    };

    // Not `duration_trunc`: it counts in i64 nanoseconds and fails beyond 1677 to 2262.
    timestamp.with_nanosecond(timestamp.nanosecond() / 1_000 * 1_000)
}
