use chrono::{Local, NaiveDate, NaiveDateTime, Timelike, Utc};
use chrono_tz::Asia::Kolkata;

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
}
