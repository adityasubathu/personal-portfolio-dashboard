use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use chrono::{Local, NaiveDate, NaiveDateTime, Timelike, Utc};
use chrono_tz::Asia::Kolkata;
use regex::Regex;

/// Current India Standard Time wall clock as a naive datetime, like `app/time_util.py:now_ist`.
pub fn now_ist() -> NaiveDateTime {
    Utc::now().with_timezone(&Kolkata).naive_local()
}

/// The container-local date, like Python's `date.today()` (UTC in the container; see scope §12).
pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// Python's `date.isoformat()`: `YYYY-MM-DD`.
pub fn iso_date(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

/// Python's naive `datetime.isoformat()`: no fraction when microseconds are zero, six digits otherwise.
pub fn iso_datetime(datetime: NaiveDateTime) -> String {
    let base = datetime.format("%Y-%m-%dT%H:%M:%S").to_string();
    match datetime.nanosecond() / 1_000 {
        0 => base,
        micros => format!("{base}.{micros:06}"),
    }
}

static ISOFORMAT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(\d{4})-(\d{2})-(\d{2})(?:.(\d{2})(?::(\d{2})(?::(\d{2})(?:[.,](\d+))?)?)?(?:Z|[+-]\d{2}(?::?\d{2}(?::?\d{2})?)?)?)?$",
    )
    .expect("isoformat pattern is valid")
});

/// The wall-clock part of Python's `datetime.fromisoformat(text)`, or `None` where it raises.
/// Covers the extended forms (`2026-12-18`, `2026-12-18 15:29`, `2026-12-18T15:29:59.5`, any
/// single separator character, `,` or `.` before up to any number of fraction digits, of which
/// six are kept) with an optional `Z` / `±HH[:MM[:SS]]` offset, which is dropped. Python also
/// accepts basic (`20261218`) and week (`2026-W51-5`) dates; Kite never sends them.
pub fn py_fromisoformat(text: &str) -> Option<NaiveDateTime> {
    let caps = ISOFORMAT_RE.captures(text)?;
    let int = |i: usize| {
        caps.get(i)
            .map_or(Some(0), |m| m.as_str().parse::<u32>().ok())
    };
    let date = NaiveDate::from_ymd_opt(caps[1].parse().ok()?, int(2)?, int(3)?)?;
    let micros = caps.get(7).map_or(0, |m| {
        let digits: String = m
            .as_str()
            .chars()
            .chain(std::iter::repeat('0'))
            .take(6)
            .collect();
        digits.parse().unwrap_or(0)
    });
    date.and_hms_micro_opt(int(4)?, int(5)?, int(6)?, micros)
}

/// Month names in the C locale; `%b` matches the first three letters.
const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

static STRPTIME_CACHE: LazyLock<Mutex<HashMap<&'static str, Regex>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The regex `_strptime` builds for `format` (directives `%Y %y %m %d %b %B` only): whitespace
/// runs match `\s+`, other characters match literally, case is ignored.
fn strptime_regex(format: &str) -> Regex {
    let mut pattern = String::from("(?i)^");
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            pattern.push_str(match chars.next() {
                Some('Y') => r"(?P<Y>\d\d\d\d)",
                Some('y') => r"(?P<y>\d\d)",
                Some('m') => r"(?P<m>1[0-2]|0[1-9]|[1-9])",
                Some('d') => r"(?P<d>3[0-1]|[1-2]\d|0[1-9]|[1-9]| [1-9])",
                Some('b') => concat!("(?P<b>", "jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec", ")"),
                Some('B') => concat!(
                    "(?P<B>",
                    "september|february|november|december|january|october|august|march|april|june|july|may",
                    ")"
                ),
                other => panic!("unsupported strptime directive %{other:?}"),
            });
        } else if c.is_whitespace() {
            while chars.next_if(|n| n.is_whitespace()).is_some() {}
            pattern.push_str(r"\s+");
        } else {
            pattern.push_str(&regex::escape(&c.to_string()));
        }
    }
    Regex::new(&pattern).expect("strptime pattern is valid")
}

/// Python's `datetime.strptime(text, format).date()`, or `None` where it raises `ValueError`:
/// the pattern must match from the start and consume the whole text, and the date must exist.
/// `%y` maps 00–68 to 2000–2068 and 69–99 to 1969–1999.
pub fn py_strptime_date(text: &str, format: &'static str) -> Option<NaiveDate> {
    let regex = {
        let mut cache = STRPTIME_CACHE.lock().expect("strptime cache poisoned");
        cache
            .entry(format)
            .or_insert_with(|| strptime_regex(format))
            .clone()
    };
    let caps = regex.captures(text)?;
    if caps.get(0)?.end() != text.len() {
        return None;
    }
    let int = |name: &str| {
        caps.name(name)
            .and_then(|m| m.as_str().trim().parse::<u32>().ok())
    };
    let year = match (int("Y"), int("y")) {
        (Some(y), _) => i32::try_from(y).ok()?,
        (None, Some(y)) if y <= 68 => 2000 + y as i32,
        (None, Some(y)) => 1900 + y as i32,
        (None, None) => 1900,
    };
    let month_name = caps.name("b").or_else(|| caps.name("B"));
    let month = match month_name {
        Some(m) => {
            let lower = m.as_str().to_lowercase();
            MONTHS
                .iter()
                .position(|full| full.starts_with(&lower[..3]))? as u32
                + 1
        }
        None => int("m").unwrap_or(1),
    };
    NaiveDate::from_ymd_opt(year, month, int("d").unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(raw: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f").unwrap()
    }

    // Expected strings were produced by CPython's `datetime.isoformat()` / `date.isoformat()`.

    #[test]
    fn iso_datetime_matches_python_isoformat() {
        for (raw, expected) in [
            ("2026-11-10 09:15:00.000000", "2026-11-10T09:15:00"),
            ("2026-11-10 09:15:00.123456", "2026-11-10T09:15:00.123456"),
            ("2026-01-02 03:04:05.000007", "2026-01-02T03:04:05.000007"),
            ("2026-01-02 03:04:05.120000", "2026-01-02T03:04:05.120000"),
        ] {
            assert_eq!(iso_datetime(dt(raw)), expected);
        }
    }

    #[test]
    fn iso_date_is_year_month_day() {
        let date = NaiveDate::from_ymd_opt(2024, 1, 5).unwrap();
        assert_eq!(iso_date(date), "2024-01-05");
    }

    #[test]
    fn now_ist_is_five_and_a_half_hours_ahead_of_utc() {
        let offset = now_ist() - Utc::now().naive_utc();
        assert!((offset.num_seconds() - 19_800).abs() <= 5, "{offset}");
    }

    #[test]
    fn py_fromisoformat_matches_python() {
        // Expected values from CPython 3.14 `datetime.fromisoformat(s)` (wall clock only).
        for (text, expected) in [
            ("2026-12-18 15:29:59", Some("2026-12-18 15:29:59.000000")),
            ("2026-12-18T15:29:59", Some("2026-12-18 15:29:59.000000")),
            ("2026-12-18 15:29", Some("2026-12-18 15:29:00.000000")),
            ("2026-12-18 15", Some("2026-12-18 15:00:00.000000")),
            ("2026-12-18", Some("2026-12-18 00:00:00.000000")),
            ("2026-12-18 15:29:59.5", Some("2026-12-18 15:29:59.500000")),
            (
                "2026-12-18 15:29:59.1234567",
                Some("2026-12-18 15:29:59.123456"),
            ),
            (
                "2026-12-18 15:29:59,123",
                Some("2026-12-18 15:29:59.123000"),
            ),
            (
                "2026-12-18 15:29:59+05:30",
                Some("2026-12-18 15:29:59.000000"),
            ),
            (
                "2017-12-15T09:15:00+0530",
                Some("2017-12-15 09:15:00.000000"),
            ),
            ("2026-12-18T15:29:59Z", Some("2026-12-18 15:29:59.000000")),
            ("2026-12-18x15:29:59", Some("2026-12-18 15:29:59.000000")),
            ("2026-12-18 1:2:3", None),
            ("2026-13-18", None),
            ("2026-12-18 25:00", None),
            ("", None),
        ] {
            assert_eq!(py_fromisoformat(text), expected.map(dt), "{text:?}");
        }
    }

    #[test]
    fn py_strptime_date_matches_python() {
        // Expected values from CPython 3.14 `datetime.strptime(s, fmt).date()`; `None` = ValueError.
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day);
        let cases: [(&str, &'static str, Option<NaiveDate>); 22] = [
            ("22/03/23", "%d/%m/%y", d(2023, 3, 22)),
            ("1/4/2023", "%d/%m/%y", None),
            ("1/4/2023", "%d/%m/%Y", d(2023, 4, 1)),
            ("01/02/69", "%d/%m/%y", d(1969, 2, 1)),
            ("01/02/68", "%d/%m/%y", d(2068, 2, 1)),
            ("2024-01-15", "%Y-%m-%d", d(2024, 1, 15)),
            ("2024-1-5", "%Y-%m-%d", d(2024, 1, 5)),
            ("2024-01-15 ", "%Y-%m-%d", None),
            ("2022-13-09", "%Y-%m-%d", None),
            ("2023-02-29", "%Y-%m-%d", None),
            ("15-06-24", "%d-%m-%y", d(2024, 6, 15)),
            ("15-06-24", "%d-%m-%Y", None),
            ("21-Mar-2024", "%d-%b-%Y", d(2024, 3, 21)),
            ("21-MAR-2024", "%d-%b-%Y", d(2024, 3, 21)),
            ("21 mar   2024", "%d %b %Y", d(2024, 3, 21)),
            ("21-March-2024", "%d-%B-%Y", d(2024, 3, 21)),
            ("21-March-2024", "%d-%b-%Y", None),
            ("21-Sept-2024", "%d-%B-%Y", None),
            ("2024/03/21", "%Y/%m/%d", d(2024, 3, 21)),
            (" 5/03/2024", "%d/%m/%Y", d(2024, 3, 5)),
            ("5/3/24x", "%d/%m/%y", None),
            ("31/04/2024", "%d/%m/%Y", None),
        ];
        for (text, format, expected) in cases {
            assert_eq!(
                py_strptime_date(text, format),
                expected,
                "{text:?} {format}"
            );
        }
    }
}
