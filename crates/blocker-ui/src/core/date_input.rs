use chrono::{DateTime, Datelike, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

/// Formats a `NaiveDate` as `dd/mm/yyyy`.
pub fn format_dmy(date: NaiveDate) -> String {
    date.format("%d/%m/%Y").to_string()
}

/// Converts a UTC timestamp into local `(dd/mm/yyyy, HH:MM)` strings.
pub fn format_utc_to_local_dmy_hm(utc: DateTime<Utc>) -> (String, String) {
    let local = utc.with_timezone(&Local);
    (
        local.format("%d/%m/%Y").to_string(),
        local.format("%H:%M").to_string(),
    )
}

/// Returns default future local `(dd/mm/yyyy, HH:MM)` strings (`tomorrow` at `23:59`).
pub fn default_until_local_dmy_hm(now: DateTime<Utc>) -> (String, String) {
    let local_today = now.with_timezone(&Local).date_naive();
    let target_day = local_today + chrono::Days::new(1);
    (format_dmy(target_day), "23:59".to_string())
}

/// Formats a `dd/mm/yyyy` string incrementally as the user types while staying backspace-safe.
///
/// - Deletions (`next` shorter than `prev`) never re-insert trailing slashes or auto-pad.
/// - Typing `"3/"` auto-pads to `"03/"`, and `"03/4/"` auto-pads to `"03/04/"`.
/// - Continuous digits (e.g. `"03042027"`) auto-insert `'/'` at day and month boundaries.
#[allow(dead_code)] // Consumed in Task 5 UI
pub fn format_dmy_live(prev: &str, next: &str) -> String {
    let prev_chars = prev.chars().count();
    let next_chars = next.chars().count();

    if next_chars < prev_chars {
        let mut out = String::with_capacity(next.len().min(10));
        for ch in next.chars() {
            if ch.is_ascii_digit() {
                out.push(ch);
            } else if ch == '/' && !out.is_empty() && !out.ends_with('/') {
                out.push('/');
            }
            if out.len() >= 10 {
                break;
            }
        }
        return out;
    }

    if next == prev {
        return next.to_string();
    }

    let mut cleaned = String::with_capacity(next.len());
    for ch in next.chars() {
        if ch.is_ascii_digit() {
            cleaned.push(ch);
        } else if ch == '/' && !cleaned.is_empty() && !cleaned.ends_with('/') {
            cleaned.push('/');
        }
    }

    if cleaned.is_empty() {
        return String::new();
    }

    if cleaned.contains('/') {
        let parts: Vec<&str> = cleaned.split('/').collect();
        let d_raw = parts[0];
        let m_raw = parts.get(1).copied().unwrap_or("");
        let y_rest: String = parts
            .iter()
            .skip(2)
            .copied()
            .collect::<Vec<_>>()
            .concat();

        if d_raw.len() <= 2 {
            let day = if d_raw.len() == 1 && parts.len() >= 2 {
                format!("0{d_raw}")
            } else {
                d_raw.to_string()
            };

            if parts.len() == 2 && m_raw.is_empty() {
                return format!("{day}/");
            }

            if m_raw.len() > 2 && y_rest.is_empty() {
                let month = &m_raw[..2];
                let year: String = m_raw[2..].chars().take(4).collect();
                return format!("{day}/{month}/{year}");
            }

            let month = if m_raw.len() == 1 && parts.len() >= 3 {
                format!("0{m_raw}")
            } else {
                m_raw.chars().take(2).collect()
            };

            let year: String = y_rest.chars().take(4).collect();
            if parts.len() >= 3 {
                return format!("{day}/{month}/{year}");
            }
            if month.len() == 2 {
                return format!("{day}/{month}/");
            }
            return format!("{day}/{month}");
        }
    }

    let digits: String = cleaned.chars().filter(char::is_ascii_digit).take(8).collect();
    match digits.len() {
        0 => String::new(),
        1 => digits,
        2 => format!("{digits}/"),
        3 => format!("{}/{}", &digits[..2], &digits[2..3]),
        4 => format!("{}/{}/", &digits[..2], &digits[2..4]),
        _ => format!("{}/{}/{}", &digits[..2], &digits[2..4], &digits[4..]),
    }
}

/// Parses `"dd/mm/yyyy"`, `"d/m/yyyy"`, `"d/m/yy"` (`yy` -> `2000 + yy`), or `"ddmmyyyy"`.
pub fn parse_dmy(raw: &str) -> Option<NaiveDate> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (day, month, year) = if trimmed.contains('/') {
        let mut parts = trimmed.split('/');
        let d_s = parts.next()?.trim();
        let m_s = parts.next()?.trim();
        let y_s = parts.next()?.trim();
        if parts.next().is_some() {
            return None;
        }
        if !(1..=2).contains(&d_s.len())
            || !(1..=2).contains(&m_s.len())
            || !(y_s.len() == 2 || y_s.len() == 4)
            || !d_s.bytes().all(|b| b.is_ascii_digit())
            || !m_s.bytes().all(|b| b.is_ascii_digit())
            || !y_s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let d: u32 = d_s.parse().ok()?;
        let m: u32 = m_s.parse().ok()?;
        let mut y: i32 = y_s.parse().ok()?;
        if y_s.len() == 2 {
            y += 2000;
        }
        (d, m, y)
    } else if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let d: u32 = trimmed[0..2].parse().ok()?;
        let m: u32 = trimmed[2..4].parse().ok()?;
        let y: i32 = trimmed[4..8].parse().ok()?;
        (d, m, y)
    } else {
        return None;
    };

    if !(1900..=2199).contains(&year) {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day)
}

/// Normalizes valid date input (`d/m/yyyy`, `d/m/yy`, `ddmmyyyy`, or `d/m` inferred from `today`)
/// into `"dd/mm/yyyy"` on blur/submit, or returns `None` if invalid.
#[allow(dead_code)] // Consumed in Task 5 UI
pub fn normalize_dmy_on_blur(raw: &str, today: NaiveDate) -> Option<String> {
    if let Some(date) = parse_dmy(raw) {
        return Some(format_dmy(date));
    }

    let trimmed = raw.trim();
    if let Some((d_s, m_s)) = trimmed.split_once('/') {
        let d_s = d_s.trim();
        let m_s = m_s.trim();
        if (1..=2).contains(&d_s.len())
            && (1..=2).contains(&m_s.len())
            && d_s.bytes().all(|b| b.is_ascii_digit())
            && m_s.bytes().all(|b| b.is_ascii_digit())
        {
            let d: u32 = d_s.parse().ok()?;
            let m: u32 = m_s.parse().ok()?;
            let cur_y = today.year();
            let date = match NaiveDate::from_ymd_opt(cur_y, m, d) {
                Some(dt) if dt >= today => dt,
                _ => NaiveDate::from_ymd_opt(cur_y + 1, m, d)?,
            };
            return Some(format_dmy(date));
        }
    }

    None
}

/// Parses a `dd/mm/yyyy` date string and 24-hour `HH:MM` time string in the local timezone into UTC.
/// Handles non-existent and ambiguous DST local times cleanly with user-facing errors.
pub fn parse_dmy_hm_to_utc(date_str: &str, time_str: &str) -> Result<DateTime<Utc>, String> {
    let date = parse_dmy(date_str)
        .ok_or_else(|| "Invalid date; use dd/mm/yyyy (e.g. 24/12/2026).".to_string())?;

    let t_trim = time_str.trim();
    let (h_s, m_s) = t_trim
        .split_once(':')
        .ok_or_else(|| "Invalid time; use 24h HH:MM (e.g. 23:59).".to_string())?;
    if !(1..=2).contains(&h_s.len())
        || m_s.len() != 2
        || !h_s.bytes().all(|b| b.is_ascii_digit())
        || !m_s.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("Invalid time; use 24h HH:MM (00:00-23:59).".to_string());
    }

    let hour: u32 = h_s
        .parse()
        .map_err(|_| "Invalid hour in time input.".to_string())?;
    let minute: u32 = m_s
        .parse()
        .map_err(|_| "Invalid minute in time input.".to_string())?;
    let time = NaiveTime::from_hms_opt(hour, minute, 0)
        .ok_or_else(|| "Time out of range; use 00:00-23:59.".to_string())?;

    let naive_dt = NaiveDateTime::new(date, time);
    match Local.from_local_datetime(&naive_dt) {
        LocalResult::Single(dt) => Ok(dt.with_timezone(&Utc)),
        LocalResult::None => Err(
            "That local time does not exist due to a daylight saving transition; pick another time."
                .to_string(),
        ),
        LocalResult::Ambiguous(_, _) => Err(
            "That local time occurs twice due to a daylight saving transition; pick another time."
                .to_string(),
        ),
    }
}

/// Generates a 42-cell (6 rows × 7 columns, Monday-first) calendar grid for `(year, month)`.
#[allow(dead_code)] // Consumed in Task 5 UI
pub fn month_calendar_cells(year: i32, month: u32) -> Vec<Option<NaiveDate>> {
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return vec![None; 42];
    };
    let offset = first.weekday().num_days_from_monday() as usize;
    let next_month_first = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let days_in_month = next_month_first
        .map(|n| (n - first).num_days() as u32)
        .unwrap_or(30);

    let mut cells = Vec::with_capacity(42);
    cells.resize(offset, None);
    for day in 1..=days_in_month {
        cells.push(NaiveDate::from_ymd_opt(year, month, day));
    }
    cells.resize(42, None);
    cells
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, NaiveDate, Timelike};

    #[test]
    fn live_formatter_auto_pads_and_is_backspace_safe() {
        assert_eq!(format_dmy_live("", "3"), "3");
        assert_eq!(format_dmy_live("3", "3/"), "03/");
        assert_eq!(format_dmy_live("03/4", "03/4/"), "03/04/");
        assert_eq!(format_dmy_live("03/04", "03042027"), "03/04/2027");
        // Backspace across '/' must NOT re-insert '/'
        assert_eq!(format_dmy_live("03/", "03"), "03");
        assert_eq!(format_dmy_live("03/04/", "03/04"), "03/04");
        // Forward continuous typing inserts slashes at DD and MM boundaries
        assert_eq!(format_dmy_live("", "03012027"), "03/01/2027");
        assert_eq!(format_dmy_live("0", "03"), "03/");
        assert_eq!(format_dmy_live("03", "034"), "03/4");
        assert_eq!(format_dmy_live("03/04", "03/042"), "03/04/2");
        assert_eq!(format_dmy_live("03/04/", "03/04//"), "03/04/");
        assert_eq!(format_dmy_live("03/04/2027", "03/04/20279"), "03/04/2027");
    }

    #[test]
    fn blur_normalization_and_utc_conversion() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        assert_eq!(
            normalize_dmy_on_blur("3/4/27", today),
            Some("03/04/2027".to_string())
        );
        assert_eq!(
            normalize_dmy_on_blur("03042027", today),
            Some("03/04/2027".to_string())
        );
        assert_eq!(
            normalize_dmy_on_blur("20/12", today),
            Some("20/12/2026".to_string())
        );
        assert_eq!(
            normalize_dmy_on_blur("3/4", today),
            Some("03/04/2027".to_string())
        );
        assert_eq!(normalize_dmy_on_blur("31/02/2027", today), None);
        assert_eq!(normalize_dmy_on_blur("", today), None);

        assert_eq!(
            parse_dmy("03/04/2027"),
            NaiveDate::from_ymd_opt(2027, 4, 3)
        );
        assert_eq!(parse_dmy("31/02/2027"), None);
        assert_eq!(parse_dmy("03/04/20271"), None);

        assert!(parse_dmy_hm_to_utc("03/04/2027", "25:00").is_err());
        assert!(parse_dmy_hm_to_utc("03/04/2027", "24:00").is_err());
        assert!(parse_dmy_hm_to_utc("31/02/2027", "09:00").is_err());

        let parsed = parse_dmy_hm_to_utc("03/04/2027", "09:30").unwrap();
        let local = parsed.with_timezone(&chrono::Local);
        assert_eq!(local.year(), 2027);
        assert_eq!(local.month(), 4);
        assert_eq!(local.day(), 3);
        assert_eq!(local.hour(), 9);
        assert_eq!(local.minute(), 30);
    }

    #[test]
    fn month_calendar_cells_produces_42_monday_first_cells() {
        // Dec 2026: Dec 1 is Tuesday -> index 1 (Monday = index 0 is None)
        let cells = month_calendar_cells(2026, 12);
        assert_eq!(cells.len(), 42);
        assert_eq!(cells[0], None);
        assert_eq!(cells[1], NaiveDate::from_ymd_opt(2026, 12, 1));
        assert_eq!(cells[31], NaiveDate::from_ymd_opt(2026, 12, 31));
        assert!(cells[32..].iter().all(Option::is_none));
    }
}
