//! Points in time as text, without a clock and without a time zone of its own.

use crate::model::Millis;

const DAY_MS: i64 = 86_400_000;

/// Days since 1970-01-01 for a date of the Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let (era, year_of_era) = (year.div_euclid(400), year.rem_euclid(400));
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The date for days since 1970-01-01: year, month, day.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let (era, day_of_era) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

fn days_in(year: i64, month: i64) -> i64 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Reads exactly `count` digits.
fn digits(text: &str, count: usize) -> Option<i64> {
    if text.len() == count && text.bytes().all(|b| b.is_ascii_digit()) { text.parse().ok() } else { None }
}

/// Reads a time like `2026-12-22T15:30:00+01:00` or `2026-12-22 14:30Z`.
///
/// The offset or `Z` is required. A time without one could mean any zone, and the core knows none of its own.
pub fn parse_instant(text: &str) -> Option<Millis> {
    let text = text.trim();
    let date = text.get(..10)?;
    let (year, month, day) = (digits(date.get(..4)?, 4)?, digits(date.get(5..7)?, 2)?, digits(date.get(8..)?, 2)?);
    if &date[4..5] != "-" || &date[7..8] != "-" || !matches!(text.get(10..11)?, "T" | "t" | " ") {
        return None;
    }
    let rest = text.get(11..)?;
    let zone_at = rest.find(['Z', 'z', '+', '-'])?;
    let (clock, zone) = rest.split_at(zone_at);
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut parts = clock.split(':');
    let (hour, minute) = (digits(parts.next()?, 2)?, digits(parts.next()?, 2)?);
    let second = parts.next().map_or(Some(0), |part| digits(part, 2))?;
    if parts.next().is_some() {
        return None;
    }
    let offset_minutes = match zone {
        "Z" | "z" => 0,
        _ => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let zone = zone[1..].replace(':', "");
            let (hours, minutes) = (digits(zone.get(..2)?, 2)?, digits(zone.get(2..)?, 2)?);
            if hours > 14 || minutes > 59 {
                return None;
            }
            sign * (hours * 60 + minutes)
        }
    };
    let valid = (1970..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=days_in(year, month)).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60;
    if !valid {
        return None;
    }
    let local = days_from_civil(year, month, day) * DAY_MS + (hour * 3600 + minute * 60 + second) * 1000;
    u64::try_from(local - offset_minutes * 60_000).ok()
}

/// Writes a time in UTC, like `2026-12-22T14:30:00Z`.
pub fn format_instant(at: Millis) -> String {
    let at = i64::try_from(at).unwrap_or(i64::MAX);
    let (days, rest) = (at.div_euclid(DAY_MS), at.rem_euclid(DAY_MS) / 1000);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_read_with_its_offset_and_written_in_utc() {
        let noon = parse_instant("2026-12-22T15:30:00+01:00").unwrap_or_default();
        assert_eq!(format_instant(noon), "2026-12-22T14:30:00Z");
        assert_eq!(parse_instant("2026-12-22 14:30Z"), Some(noon));
        assert_eq!(parse_instant("2026-12-22T09:30:00.250-05:00"), Some(noon));
        assert_eq!(parse_instant("2026-12-22T20:00:00+0530"), Some(noon));
        assert_eq!(parse_instant("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(format_instant(951_782_400_000), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn a_time_without_a_zone_or_with_an_impossible_date_is_refused() {
        for bad in [
            "2026-12-22T15:30:00",
            "2026-12-22",
            "15:30Z",
            "2026-02-30T10:00:00Z",
            "2026-13-01T10:00:00Z",
            "2026-12-22T24:00:00Z",
            "2026-12-22T10:61:00Z",
            "2026-12-22T10:00:00+15:00",
            "1969-12-31T23:59:59Z",
            "in 15 minutes",
            "",
        ] {
            assert_eq!(parse_instant(bad), None, "{bad}");
        }
    }

    #[test]
    fn every_day_survives_the_way_there_and_back() {
        for days in (-10..80_000).step_by(37) {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
    }
}
