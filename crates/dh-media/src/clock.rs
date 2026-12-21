//! Time of frames in a recording. Follows "Timing" in `specs/media-dhav.md`.

use dh_proto::time::Time;

use crate::dhav::{Frame, FrameDate};

impl From<FrameDate> for Time {
    fn from(d: FrameDate) -> Self {
        let seconds = i64::from(d.hour) * 3600 + i64::from(d.minute) * 60 + i64::from(d.second);
        Self::new(d.year.into(), d.month.into(), d.day.into(), seconds)
    }
}

/// Gives each frame of one stream a time in milliseconds that never runs
/// backwards within a recording and does not jitter with the one-second dates.
#[derive(Debug, Default)]
pub struct FrameClock {
    last: Option<(Time, u16, i64)>,
}

impl FrameClock {
    /// Time of `frame` in milliseconds, on the scale of [`Time`].
    pub fn time(&mut self, frame: &Frame) -> i64 {
        let date = Time::from(frame.date);
        let time = match self.last {
            Some((_, millis, time)) => {
                let next = time + i64::from(frame.millis.wrapping_sub(millis));
                // The dates tell when the counter jumped, as between two
                // recordings. Otherwise the counter is the finer clock.
                if (next - date.0 * 1000).abs() > 2000 {
                    date.0 * 1000
                } else {
                    next
                }
            }
            None => date.0 * 1000,
        };
        self.last = Some((date, frame.millis, time));
        time
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dhav::{Extensions, FrameKind};

    #[test]
    fn frame_times_are_smooth_and_follow_jumps() {
        let frame = |second, millis| Frame {
            kind: FrameKind::VideoDelta,
            channel: 0,
            sequence: 0,
            date: FrameDate {
                year: 2026,
                month: 1,
                day: 1,
                hour: 0,
                minute: 0,
                second,
            },
            millis,
            extensions: Extensions::default(),
            payload: bytes::Bytes::new(),
        };
        let start = Time::new(2026, 1, 1, 0).0 * 1000;
        let mut clock = FrameClock::default();
        // The counter wraps, and dates change a little early or late.
        assert_eq!(clock.time(&frame(0, 65_500)), start);
        assert_eq!(clock.time(&frame(0, 4)), start + 40);
        assert_eq!(clock.time(&frame(1, 44)), start + 80);
        assert_eq!(clock.time(&frame(30, 84)), start + 30_000);
        assert_eq!(clock.time(&frame(30, 124)), start + 30_040);
    }
}
