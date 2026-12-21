//! Finding and playing recordings. Follows `specs/playback.md`.

use dh_proto::dvrip::{self, media};
use dh_proto::rpc::ErrorKind;
use serde_json::{json, Value};

use crate::{failed, Cause, Command, Device, Error, MediaStream, Time};

const PAGE: u64 = 32;
/// More than any day can hold; stops a device that never ends its list.
const MAX_PAGES: usize = 200;

/// How a device expects times in searches and playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeForm {
    Utc,
    /// The device's own local time.
    Local,
}

/// One recorded file. Times are in the device's [`TimeForm`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recording {
    /// Counts from 0.
    pub channel: u8,
    pub start: Time,
    pub end: Time,
    /// What it was made for, if not by schedule.
    pub cause: Option<Cause>,
    disk: u32,
    partition: u32,
    cluster: u32,
}

impl Recording {
    /// A time without a known place on the disk. Whether devices can play that
    /// is not known.
    pub fn unplaced(channel: u8, start: Time, end: Time) -> Self {
        Self {
            channel,
            start,
            end,
            cause: None,
            disk: 0,
            partition: 0,
            cluster: 0,
        }
    }

    fn parse(info: &Value, channel: u8, form: TimeForm) -> Option<Self> {
        let text = |name: &str| info.get(name).and_then(Value::as_str);
        let number = |name: &str| {
            let n = info.get(name).and_then(Value::as_u64);
            n.and_then(|n| u32::try_from(n).ok()).unwrap_or(0)
        };
        // Other streams hold the same time again in lower quality.
        if text("VideoStream").is_some_and(|s| s != "Main") {
            return None;
        }
        let list = |name: &str| {
            let list = info.get(name).and_then(Value::as_array);
            list.into_iter().flatten().filter_map(Value::as_str)
        };
        let causes = list("Events").map(Cause::of_event);
        let flagged = list("Flags").any(|f| f == "Event");
        let cause = causes.chain(flagged.then_some(Cause::Movement)).max();
        let (start, end) = names(form);
        let (start, end) = (Time::parse(text(start)?)?, Time::parse(text(end)?)?);
        (start < end).then_some(Self {
            channel,
            start,
            end,
            cause,
            disk: number("Disk"),
            partition: number("Partition"),
            cluster: number("Cluster"),
        })
    }
}

fn names(form: TimeForm) -> (&'static str, &'static str) {
    match form {
        TimeForm::Utc => ("StartTimeRealUTC", "EndTimeRealUTC"),
        TimeForm::Local => ("StartTime", "EndTime"),
    }
}

impl Device {
    /// Which times this device expects.
    pub async fn time_form(&self) -> Result<TimeForm, Error> {
        let params = Some(json!({ "name": null }));
        let reply = match self.call("magicBox.getProductDefinition", params).await {
            Ok(reply) => reply.params.unwrap_or_default(),
            // Devices that support UTC were seen to answer.
            Err(Error::NoAnswer(_) | Error::Unreadable(_)) => return Ok(TimeForm::Local),
            Err(e) => return Err(e),
        };
        // The object may be nested, depending on how the reply is wrapped.
        let utc = find(&reply, "UnifiedUTC");
        let on = |name| utc.and_then(|u| u.get(name)).and_then(Value::as_bool) == Some(true);
        Ok(if on("SupportlUtcFind") && on("SupportlUtcPlay") {
            TimeForm::Utc
        } else {
            TimeForm::Local
        })
    }

    /// The device's clock, in its local time, if it tells.
    pub async fn clock(&self) -> Result<Option<Time>, Error> {
        let reply = self.call("global.getCurrentTime", None).await?;
        let params = reply.params.unwrap_or_default();
        let values = params.as_object().into_iter().flat_map(|o| o.values());
        Ok(values.filter_map(Value::as_str).find_map(Time::parse))
    }

    /// The days of a month, counted from 1, on which a camera has recordings.
    pub async fn recorded_days(&self, channel: u8, year: u16, month: u8) -> Result<Vec<u8>, Error> {
        let frame = dvrip::recorded_days(channel, year, month);
        let days = self
            .ask("the request for recorded days", |tx| {
                Command::Days(frame, tx)
            })
            .await?;
        Ok((1..=31)
            .zip(days)
            .filter(|d| d.1 == 1)
            .map(|d| d.0)
            .collect())
    }

    /// Recordings of one camera that overlap a time range, oldest first.
    pub async fn recordings(
        &self,
        channel: u8,
        from: Time,
        to: Time,
        form: TimeForm,
    ) -> Result<Vec<Recording>, Error> {
        let create = "mediaFileFind.factory.create";
        let reply = self.call(create, None).await?;
        let Some(finder) = reply.object_id() else {
            return Err(failed(create, reply));
        };
        let found = self.find_files(finder, channel, from, to, form).await;
        // The device holds the finder until told otherwise.
        for method in ["mediaFileFind.close", "mediaFileFind.destroy"] {
            if let Err(Error::Lost) = self.call_object(method, Some(finder), None).await {
                return Err(Error::Lost);
            }
        }
        let mut found = found?;
        found.sort_by_key(|r| (r.start, r.end));
        found.dedup_by_key(|r| (r.start, r.end));
        Ok(found)
    }

    async fn find_files(
        &self,
        finder: u64,
        channel: u8,
        from: Time,
        to: Time,
        form: TimeForm,
    ) -> Result<Vec<Recording>, Error> {
        let (start, end) = names(form);
        let mut condition = json!({ "Channel": channel, "Types": ["dav"] });
        match form {
            TimeForm::Utc => {
                condition[start] = from.utc_text().into();
                condition[end] = to.utc_text().into();
                condition["Flags"] = json!(["*"]);
                condition["VideoStream"] = "Main".into();
            }
            TimeForm::Local => {
                condition[start] = from.local_text().into();
                condition[end] = to.local_text().into();
            }
        }
        let find = "mediaFileFind.findFile";
        let params = json!({ "condition": condition });
        let reply = self.call_object(find, Some(finder), Some(params)).await?;
        if !reply.succeeded() {
            // A search without results may fail already here.
            return match &reply.error {
                None => Ok(Vec::new()),
                Some(e) if e.kind() == ErrorKind::NoData => Ok(Vec::new()),
                Some(_) => Err(failed(find, reply)),
            };
        }
        let mut out = Vec::new();
        for _ in 0..MAX_PAGES {
            let next = "mediaFileFind.findNextFile";
            let params = json!({ "count": PAGE });
            let reply = self.call_object(next, Some(finder), Some(params)).await?;
            if let Some(e) = &reply.error {
                if e.kind() != ErrorKind::NoData {
                    return Err(failed(next, reply));
                }
            }
            let params = reply.params.unwrap_or_default();
            let infos = params.get("infos").and_then(Value::as_array);
            let infos = infos.map(Vec::as_slice).unwrap_or_default();
            out.extend(
                infos
                    .iter()
                    .filter_map(|i| Recording::parse(i, channel, form)),
            );
            let found = params.get("found").and_then(Value::as_u64).unwrap_or(0);
            if found < PAGE || infos.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    /// Play a recording from `from`, which should lie within it. The device
    /// starts at the key frame before, and sends `times` as fast as normal if it
    /// can. An empty piece of data marks the end of the recording.
    pub async fn play(
        &self,
        recording: &Recording,
        from: Time,
        form: TimeForm,
        times: u8,
    ) -> Result<MediaStream<'_>, Error> {
        let what = media::Playback {
            channel: recording.channel,
            utc: form == TimeForm::Utc,
            start: from.max(recording.start),
            end: recording.end,
            disk: recording.disk,
            partition: recording.partition,
            cluster: recording.cluster,
        };
        let stream = self
            .media(
                dvrip::PLAYBACK_MEDIA,
                |id, c| media::play(id, c, &what),
                |id, c| media::stop_playback(id, c, what.channel),
            )
            .await?;
        let id = self.id();
        let speed = media::speed(id, stream.connection(), what.channel, times);
        match self.text(id, speed).await {
            // It then plays at normal speed.
            Ok(_) | Err(Error::Command { .. } | Error::NoAnswer(_)) => Ok(stream),
            Err(e) => Err(e),
        }
    }
}

/// Look for a member called `name`, at most a few levels deep.
fn find<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    fn search<'a>(value: &'a Value, name: &str, depth: u8) -> Option<&'a Value> {
        let object = value.as_object()?;
        object.get(name).or_else(|| {
            let mut inner = object.values().filter(|_| depth > 0);
            inner.find_map(|v| search(v, name, depth - 1))
        })
    }
    search(value, name, 3)
}
