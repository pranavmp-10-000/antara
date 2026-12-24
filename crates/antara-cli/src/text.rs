//! Text helpers for terminal output.

/// Replaces control characters, so that file names and messages cannot send
/// escape sequences to the terminal. Line breaks and tabs stay.
pub fn clean(s: &str) -> String {
    let bad = |c: char| c.is_control() && c != '\n' && c != '\t';
    s.chars()
        .map(|c| if bad(c) { '\u{fffd}' } else { c })
        .collect()
}

/// Like [`clean`], for text that must stay on one line.
pub fn line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

/// Formats Unix seconds as `YYYY-MM-DD HH:MM UTC`.
pub fn time(seconds: i64) -> String {
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Civil date from a day count, with years that start on 1 March.
    // 719468 is the number of days from 0000-03-01 to 1970-01-01.
    let days = i128::from(days) + 719_468;
    let (era, day) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + i128::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        rest / 60 % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dates() {
        assert_eq!(time(0), "1970-01-01 00:00 UTC");
        assert_eq!(time(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(time(1_798_156_799), "2026-12-24 23:59 UTC");
        assert_eq!(time(-1), "1969-12-31 23:59 UTC");
        time(i64::MIN);
        time(i64::MAX);
    }

    #[test]
    fn removes_escape_sequences() {
        assert_eq!(clean("a\x1b[31m\nb"), "a\u{fffd}[31m\nb");
        assert_eq!(line("a\nb"), "a\u{fffd}b");
    }
}
