//! What happened on a day: detections of persons and vehicles, and movement
//! from the device's log. Follows "Event marks" in `specs/playback.md`.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::{Device, Error, Time};

const PAGE: u64 = 100;
/// Enough for a busy day; stops a device that never ends its list.
const MAX_PAGES: usize = 60;
/// How long something lasted if the device does not say.
const SHORT: i64 = 1;

/// The more important ones come last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    /// Movement, or another event without a better name.
    Movement,
    Vehicle,
    Person,
}

impl Cause {
    pub(crate) fn of_event(name: &str) -> Self {
        if name.contains("Human") {
            Self::Person
        } else if name.contains("Vehicle") {
            Self::Vehicle
        } else {
            Self::Movement
        }
    }
}

/// Something that happened in view of a camera. In the device's local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    /// Counts from 0.
    pub channel: u8,
    pub start: Time,
    pub end: Time,
    pub cause: Cause,
}

fn time(entry: &Value, name: &str) -> Option<Time> {
    Time::parse(entry.get(name)?.as_str()?)
}

fn number(params: &Value, name: &str) -> u64 {
    params.get(name).and_then(Value::as_u64).unwrap_or(0)
}

/// Pair each start of a movement with the next stop of the same camera.
///
/// It is not known whether these channel numbers count from 0 or from 1, so
/// nothing is returned if the entries do not show it.
fn pair(mut moments: Vec<(Time, u64, bool)>, cameras: u8) -> Vec<Mark> {
    let any = |n: u64| moments.iter().any(|m| m.1 == n);
    let first = match (any(0), any(cameras.into())) {
        (true, false) => 0,
        (false, true) => 1,
        _ => return Vec::new(),
    };
    // A stop before a start at the same moment, as it ends an earlier one.
    moments.sort_by_key(|(time, channel, start)| (*time, *channel, *start));
    let mut out: Vec<Mark> = Vec::new();
    let mut open: BTreeMap<u64, usize> = BTreeMap::new();
    for (at, number, start) in moments {
        let Some(channel) = number.checked_sub(first).and_then(|c| u8::try_from(c).ok()) else {
            continue;
        };
        if !start {
            if let Some(i) = open.remove(&number) {
                out[i].end = at.max(out[i].end);
            }
        } else if let std::collections::btree_map::Entry::Vacant(e) = open.entry(number) {
            e.insert(out.len());
            out.push(Mark {
                channel,
                start: at,
                end: Time(at.0 + SHORT),
                cause: Cause::Movement,
            });
        }
    }
    out
}

impl Device {
    /// A call whose refusal only means that there is nothing to show.
    async fn optional(&self, method: &str, params: Value) -> Result<Option<Value>, Error> {
        let reply = self.call(method, Some(params)).await?;
        Ok(reply.succeeded().then(|| reply.params.unwrap_or_default()))
    }

    /// Persons and vehicles that the device has detected, oldest first. Empty
    /// if it cannot do so. `go_on` is asked between the steps.
    pub async fn detections(
        &self,
        channels: &[u8],
        from: Time,
        to: Time,
        go_on: impl Fn() -> bool,
    ) -> Result<Vec<Mark>, Error> {
        let condition = json!({
            "Channels": channels,
            "StartTime": from.local_text(),
            "EndTime": to.local_text(),
            "SmdType": ["smdTypeHuman", "smdTypeVehicle"],
            "Order": "ascOrder",
        });
        let params = json!({ "Condition": condition });
        let started = self.optional("SmdDataFinder.startFind", params).await?;
        let Some(started) = started.filter(|s| number(s, "Token") > 0) else {
            return Ok(Vec::new());
        };
        let (token, count) = (number(&started, "Token"), number(&started, "Count"));
        let (mut out, mut offset) = (Vec::new(), 0);
        for _ in 0..MAX_PAGES {
            if offset >= count || !go_on() {
                break;
            }
            let params = json!({ "Token": token, "Offset": offset, "Count": PAGE });
            let page = self.optional("SmdDataFinder.doFind", params).await?;
            let entries = page.as_ref().and_then(|p| p.get("SmdInfo")?.as_array());
            let entries = entries.map(Vec::as_slice).unwrap_or_default();
            if entries.is_empty() {
                break;
            }
            offset += entries.len() as u64;
            out.extend(entries.iter().filter_map(|e| {
                let start = time(e, "StartTime")?;
                let end = time(e, "EndTime").filter(|end| *end > start);
                Some(Mark {
                    channel: u8::try_from(e.get("Channel")?.as_u64()?).ok()?,
                    start,
                    end: end.unwrap_or(Time(start.0 + SHORT)),
                    cause: Cause::of_event(e.get("Type")?.as_str()?),
                })
            }));
        }
        let params = json!({ "Token": token });
        self.optional("SmdDataFinder.stopFind", params).await?;
        out.sort_by_key(|m| (m.start, m.channel));
        Ok(out)
    }

    /// Movement noted in the device's log, oldest first. Empty if it has none,
    /// or if it is not clear which of `cameras` cameras it is about.
    pub async fn movement_log(
        &self,
        from: Time,
        to: Time,
        cameras: u8,
        go_on: impl Fn() -> bool,
    ) -> Result<Vec<Mark>, Error> {
        let condition = json!({
            "Types": ["Event.VideoMotion.Start", "Event.VideoMotion.Stop"],
            "StartTime": from.local_text(),
            "EndTime": to.local_text(),
            "Order": "Descent",
            "Translate": true,
        });
        let params = json!({ "condition": condition });
        let started = self.optional("log.startFind", params).await?;
        let token = started.map_or(0, |s| number(&s, "token"));
        if token == 0 {
            return Ok(Vec::new());
        }
        let params = json!({ "token": token });
        let counted = self.optional("log.getCount", params.clone()).await?;
        let count = counted.map_or(0, |c| number(&c, "count"));
        let (mut moments, mut offset) = (Vec::new(), 0);
        for _ in 0..MAX_PAGES {
            if offset >= count || !go_on() {
                break;
            }
            let params = json!({ "token": token, "offset": offset, "count": PAGE });
            let page = self.optional("log.doSeekFind", params).await?;
            let items = page.as_ref().and_then(|p| p.get("items")?.as_array());
            let items = items.map(Vec::as_slice).unwrap_or_default();
            if items.is_empty() {
                break;
            }
            offset += items.len() as u64;
            moments.extend(items.iter().filter_map(|e| {
                let kind = e.get("Type")?.as_str()?;
                let start = match kind.rsplit('.').next()? {
                    "Start" => true,
                    "Stop" => false,
                    _ => return None,
                };
                let several = || e.get("Channels")?.as_array()?.first()?.as_u64();
                let one = e.get("Channel").and_then(Value::as_u64);
                Some((time(e, "Time")?, one.or_else(several)?, start))
            }));
        }
        self.optional("log.stopFind", params).await?;
        Ok(pair(moments, cameras))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_numbers_must_be_clear() {
        let at = |t, channel, start| (Time(t), channel, start);
        // Camera 4 of 4 exists only when counting from 1.
        let marks = pair(vec![at(5, 4, false), at(1, 4, true), at(2, 1, true)], 4);
        let found: Vec<_> = marks
            .iter()
            .map(|m| (m.channel, m.start.0, m.end.0))
            .collect();
        assert_eq!(found, [(3, 1, 5), (0, 2, 3)]);
        assert!(pair(vec![at(1, 2, true)], 4).is_empty());
        assert!(pair(vec![at(1, 0, true), at(1, 4, true)], 4).is_empty());
    }
}
