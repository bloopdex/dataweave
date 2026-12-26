//! Proleptic Gregorian calendar arithmetic with astronomical year numbering (year 0 = 1 BC), plus the
//! canonical and PostgreSQL text forms of dates and times. No date library: the full PostgreSQL range
//! (4713 BC … 5874897 AD for dates) fits in i64 days and i128 microseconds.

pub const MICROS_PER_DAY: i128 = 86_400_000_000;
pub const MICROS_PER_SECOND: i64 = 1_000_000;

/// Days since 1970-01-01 for a civil date (H. Hinnant's `days_from_civil`).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Civil date for days since 1970-01-01 (H. Hinnant's `civil_from_days`).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(y) => 29,
        _ => 28,
    }
}

/// Parses `YYYY-MM-DD` with an optional leading `-` (astronomical year) and an optional ` BC` suffix
/// (PostgreSQL form). Returns days since the epoch.
pub fn parse_date(s: &str) -> Option<i64> {
    let (body, bc) = match s.strip_suffix(" BC") {
        Some(b) => (b, true),
        None => (s, false),
    };
    let (neg, body) = match body.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, body),
    };
    let mut parts = body.splitn(3, '-');
    let ys = parts.next()?;
    let ms = parts.next()?;
    let ds = parts.next()?;
    if ys.len() < 4 || ms.len() != 2 || ds.len() != 2 || !all_digits(ys) || !all_digits(ms) || !all_digits(ds) {
        return None;
    }
    let mut y: i64 = ys.parse().ok()?;
    if neg {
        y = -y;
    }
    if bc {
        if neg || y < 1 {
            return None;
        }
        y = 1 - y;
    }
    let m: u32 = ms.parse().ok()?;
    let d: u32 = ds.parse().ok()?;
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

/// Canonical `YYYY-MM-DD` with astronomical years.
pub fn format_date(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{}-{m:02}-{d:02}", format_year(y))
}

fn format_year(y: i64) -> String {
    if y < 0 {
        format!("-{:04}", -y)
    } else {
        format!("{y:04}")
    }
}

/// PostgreSQL input form: `YYYY-MM-DD` or `YYYY-MM-DD BC`.
pub fn format_date_pg(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    if y <= 0 {
        format!("{:04}-{m:02}-{d:02} BC", 1 - y)
    } else {
        format!("{y:04}-{m:02}-{d:02}")
    }
}

/// Parses `HH:MM:SS[.ffffff]` (24:00:00 allowed, as in PostgreSQL). Returns microseconds of the day.
pub fn parse_time(s: &str) -> Option<i64> {
    let (hms, frac) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let mut it = hms.split(':');
    let h: i64 = two_digits(it.next()?)?;
    let mi: i64 = two_digits(it.next()?)?;
    let se: i64 = two_digits(it.next()?)?;
    if it.next().is_some() || mi > 59 || se > 59 {
        return None;
    }
    let micros = match frac {
        None => 0,
        Some(f) if !f.is_empty() && f.len() <= 6 && all_digits(f) => {
            let v: i64 = f.parse().ok()?;
            v * 10i64.pow(6 - f.len() as u32)
        }
        Some(_) => return None,
    };
    let total = ((h * 60 + mi) * 60 + se) * MICROS_PER_SECOND + micros;
    if h > 24 || total > 86_400 * MICROS_PER_SECOND {
        return None;
    }
    Some(total)
}

/// Canonical `HH:MM:SS[.ffffff]`, fractional zeros trimmed.
pub fn format_time(micros: i64) -> String {
    let secs = micros / MICROS_PER_SECOND;
    let frac = micros % MICROS_PER_SECOND;
    let (h, mi, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    let mut out = format!("{h:02}:{mi:02}:{s:02}");
    push_fraction(&mut out, frac);
    out
}

fn push_fraction(out: &mut String, frac: i64) {
    if frac != 0 {
        let f = format!("{frac:06}");
        out.push('.');
        out.push_str(f.trim_end_matches('0'));
    }
}

/// A timestamp's date part and time part, as microseconds since the epoch.
pub fn compose(days: i64, micros_of_day: i64) -> i128 {
    days as i128 * MICROS_PER_DAY + micros_of_day as i128
}

pub fn decompose(micros: i128) -> (i64, i64) {
    let days = micros.div_euclid(MICROS_PER_DAY);
    let rem = micros.rem_euclid(MICROS_PER_DAY);
    (days as i64, rem as i64)
}

/// Parses a timestamp without zone: `YYYY-MM-DD[ T]HH:MM:SS[.f][ BC]`.
pub fn parse_timestamp(s: &str) -> Option<i128> {
    let (body, bc) = match s.strip_suffix(" BC") {
        Some(b) => (b, true),
        None => (s, false),
    };
    let (d, t) = split_date_time(body)?;
    let days = if bc {
        parse_date(&format!("{d} BC"))?
    } else {
        parse_date(d)?
    };
    Some(compose(days, parse_time(t)?))
}

/// Parses a timestamp with zone: `… HH:MM:SS[.f](Z|±HH[:MM[:SS]])[ BC]`, normalized to UTC.
pub fn parse_timestamptz(s: &str) -> Option<i128> {
    let (body, bc) = match s.strip_suffix(" BC") {
        Some(b) => (b, true),
        None => (s, false),
    };
    let (d, rest) = split_date_time(body)?;
    let (t, offset_secs) = if let Some(t) = rest.strip_suffix('Z') {
        (t, 0i64)
    } else {
        let pos = rest.rfind(['+', '-'])?;
        let (t, off) = rest.split_at(pos);
        (t, parse_offset(off)?)
    };
    let days = if bc {
        parse_date(&format!("{d} BC"))?
    } else {
        parse_date(d)?
    };
    Some(compose(days, parse_time(t)?) - offset_secs as i128 * MICROS_PER_SECOND as i128)
}

fn parse_offset(s: &str) -> Option<i64> {
    let sign = if s.starts_with('-') { -1 } else { 1 };
    let mut it = s[1..].split(':');
    let h = two_digits(it.next()?)?;
    let m = it.next().map(two_digits).unwrap_or(Some(0))?;
    let sec = it.next().map(two_digits).unwrap_or(Some(0))?;
    if it.next().is_some() || h > 15 || m > 59 || sec > 59 {
        return None;
    }
    Some(sign * (h * 3600 + m * 60 + sec))
}

fn split_date_time(s: &str) -> Option<(&str, &str)> {
    // The date may start with '-', so search for the separator after the first character.
    let first = s.chars().next()?.len_utf8();
    let idx = s[first..].find([' ', 'T'])? + first;
    Some((&s[..idx], &s[idx + 1..]))
}

/// Canonical `YYYY-MM-DDTHH:MM:SS[.f]`.
pub fn format_timestamp(micros: i128) -> String {
    let (days, tod) = decompose(micros);
    format!("{}T{}", format_date(days), format_time(tod))
}

/// Canonical `…Z`.
pub fn format_timestamptz(micros: i128) -> String {
    format!("{}Z", format_timestamp(micros))
}

/// PostgreSQL input forms (`YYYY-MM-DD HH:MM:SS[.f][+00][ BC]`).
pub fn format_timestamp_pg(micros: i128, with_zone: bool) -> String {
    let (days, tod) = decompose(micros);
    let (y, m, d) = civil_from_days(days);
    let zone = if with_zone { "+00" } else { "" };
    if y <= 0 {
        format!("{:04}-{m:02}-{d:02} {}{zone} BC", 1 - y, format_time(tod))
    } else {
        format!("{y:04}-{m:02}-{d:02} {}{zone}", format_time(tod))
    }
}

fn two_digits(s: &str) -> Option<i64> {
    if s.len() == 2 && all_digits(s) {
        s.parse().ok()
    } else {
        None
    }
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn hostile_text_is_rejected_without_panicking() {
        // Regression: a leading multi-byte character used to panic in the date/time split.
        for s in [
            "",
            "ß",
            "ßT",
            "🦀 10:00:00",
            "T",
            " ",
            "-",
            "2024-01-01T",
            "2024-01-01 25:00:00",
            "2024-01-01T10:00:00+",
        ] {
            assert_eq!(parse_timestamp(s), None, "{s:?}");
            assert_eq!(parse_timestamptz(s), None, "{s:?}");
            assert_eq!(parse_date(s), None, "{s:?}");
        }
    }

    #[test]
    fn epoch_and_known_dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(parse_date("2000-03-01"), Some(11_017));
        assert_eq!(format_date(-719_528), "0000-01-01");
        // 44 BC is astronomical year -43.
        let ides = parse_date("0044-03-15 BC").unwrap();
        assert_eq!(format_date(ides), "-0043-03-15");
        assert_eq!(format_date_pg(ides), "0044-03-15 BC");
        assert_eq!(parse_date("-0043-03-15"), Some(ides));
    }

    #[test]
    fn invalid_dates_are_rejected() {
        for s in [
            "2023-02-29",
            "2024-13-01",
            "2024-00-10",
            "24-01-01",
            "2024-1-01",
            "0000-01-01 BC",
            "abcd-01-01",
        ] {
            assert_eq!(parse_date(s), None, "{s}");
        }
        assert!(parse_date("2024-02-29").is_some());
    }

    #[test]
    fn times_including_end_of_day() {
        assert_eq!(parse_time("24:00:00"), Some(86_400_000_000));
        assert_eq!(parse_time("24:00:01"), None);
        assert_eq!(format_time(parse_time("12:00:00.500").unwrap()), "12:00:00.5");
        assert_eq!(parse_time("12:00:00.1234567"), None);
    }

    #[test]
    fn postgres_timestamptz_output_round_trips() {
        let v = parse_timestamptz("2024-02-29 18:59:59.123456+00").unwrap();
        assert_eq!(format_timestamptz(v), "2024-02-29T18:59:59.123456Z");
        assert_eq!(parse_timestamptz("2024-03-01 00:29:59.123456+05:30"), Some(v));
        assert_eq!(parse_timestamptz("2024-02-29T18:59:59.123456Z"), Some(v));
        let bc = parse_timestamptz("0044-03-15 12:00:00+00 BC").unwrap();
        assert_eq!(format_timestamp_pg(bc, true), "0044-03-15 12:00:00+00 BC");
        assert_eq!(parse_timestamp("0044-03-15 12:00:00 BC"), Some(bc));
    }

    #[test]
    fn extreme_postgres_range_fits() {
        // PostgreSQL's maximum date and its timestamps.
        let max = parse_date("5874897-12-31").unwrap();
        assert_eq!(format_date(max), "5874897-12-31");
        let ts = parse_timestamp("294276-12-31 23:59:59.999999").unwrap();
        assert_eq!(format_timestamp(ts), "294276-12-31T23:59:59.999999");
        assert!(parse_date("4714-11-24 BC").is_some());
    }

    proptest! {
        #[test]
        fn civil_round_trip(days in -2_500_000_000i64..2_500_000_000i64) {
            let (y, m, d) = civil_from_days(days);
            prop_assert!(d >= 1 && d <= days_in_month(y, m));
            prop_assert_eq!(days_from_civil(y, m, d), days);
            prop_assert_eq!(parse_date(&format_date(days)), Some(days));
            prop_assert_eq!(parse_date(&format_date_pg(days)), Some(days));
        }

        #[test]
        fn timestamp_round_trip(days in -2_000_000i64..100_000_000i64, tod in 0i64..86_400_000_000i64) {
            let t = compose(days, tod);
            prop_assert_eq!(parse_timestamp(&format_timestamp(t)), Some(t));
            prop_assert_eq!(parse_timestamptz(&format_timestamptz(t)), Some(t));
            prop_assert_eq!(parse_timestamptz(&format_timestamp_pg(t, true)), Some(t));
            prop_assert_eq!(parse_timestamp(&format_timestamp_pg(t, false)), Some(t));
        }
    }
}
