//! Dates and times as devices write them.

const DAY: i64 = 86_400;

/// Seconds since 1970 on a calendar without a time zone. Whether a value is
/// UTC or the device's local time depends on where it comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(pub i64);

impl Time {
    pub fn new(year: i64, month: i64, day: i64, seconds: i64) -> Self {
        // Days since 1970, on a calendar whose year starts on 1 March.
        let y = year - i64::from(month <= 2);
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Self((era * 146_097 + doe - 719_468) * DAY + seconds)
    }

    /// Year, month and day.
    pub fn date(self) -> (i64, i64, i64) {
        let z = self.0.div_euclid(DAY) + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        (year, month, doy - (153 * mp + 2) / 5 + 1)
    }

    /// Hour, minute and second.
    pub fn time(self) -> (i64, i64, i64) {
        let s = self.0.rem_euclid(DAY);
        (s / 3600, s / 60 % 60, s % 60)
    }

    /// Midnight at the start of this day.
    pub fn day_start(self) -> Self {
        Self(self.0 - self.0.rem_euclid(DAY))
    }

    /// Read `2026-12-21 08:05:09` or `2026-12-21T08:05:09Z`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text
            .trim()
            .trim_end_matches('Z')
            .split(['-', ' ', 'T', ':']);
        let mut n = || parts.next()?.parse::<i64>().ok();
        let (year, month, day) = (n()?, n()?, n()?);
        let (h, m, s) = (n()?, n()?, n()?);
        let date = (1970..2200).contains(&year) && (1..=12).contains(&month);
        let time = (0..24).contains(&h) && (0..60).contains(&m) && (0..=60).contains(&s);
        (date && time && (1..=31).contains(&day))
            .then(|| Self::new(year, month, day, h * 3600 + m * 60 + s))
    }

    /// As in `2026-12-21 08:05:09`.
    pub fn local_text(self) -> String {
        let ((y, mo, d), (h, m, s)) = (self.date(), self.time());
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}")
    }

    /// As in `2026-12-21T08:05:09Z`.
    pub fn utc_text(self) -> String {
        self.local_text().replace(' ', "T") + "Z"
    }

    /// As in `2026&12&21&8&5&9`, the form of playback commands.
    pub fn command_text(self) -> String {
        let ((y, mo, d), (h, m, s)) = (self.date(), self.time());
        format!("{y}&{mo}&{d}&{h}&{m}&{s}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_round_trips() {
        assert_eq!(Time::new(1970, 1, 1, 0).0, 0);
        assert_eq!(Time::new(2026, 12, 21, 0).0, 1_797_811_200);
        for day in (-1000..40_000).step_by(7) {
            let t = Time(day * DAY + 3_723);
            let (y, m, d) = t.date();
            assert_eq!(Time::new(y, m, d, 3_723), t);
            assert_eq!(t.time(), (1, 2, 3));
        }
        assert_eq!(Time::new(2028, 2, 29, 5).date(), (2028, 2, 29));
    }

    #[test]
    fn text_forms() {
        let t = Time::parse("2026-12-21 08:05:09").unwrap();
        assert_eq!(Time::parse("2026-12-21T08:05:09Z"), Some(t));
        assert_eq!(t.local_text(), "2026-12-21 08:05:09");
        assert_eq!(t.utc_text(), "2026-12-21T08:05:09Z");
        assert_eq!(t.command_text(), "2026&12&21&8&5&9");
        for bad in ["", "2026-13-01 00:00:00", "2026-12-21", "x-1-1 1:1:1"] {
            assert_eq!(Time::parse(bad), None, "{bad}");
        }
    }
}
