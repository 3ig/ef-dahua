//! Finds recordings and plays them: several cameras in step, and for each one
//! file after another.
//!
//! Follows `specs/playback.md`. Pausing and jumping are done by stopping and
//! starting again, the only way that was seen to work.

use std::collections::{hash_map::Entry, HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::BytesMut;
use chrono::{Offset, TimeZone};
use dh_client::{Device, Error, MediaStream, Recording, Time, TimeForm};
use dh_media::clock::FrameClock;
use dh_media::decode::{still, Picture};
use dh_media::dhav::{DhavReader, Frame, FrameKind};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout, Instant};

use crate::engine::{start_decoder, stopped, Event, Found, Preview, Screen, Sink, State, FULL};

pub const DAY: i64 = 86_400;
/// Loaded before the first picture, to even out the network.
const HEAD_START: Duration = Duration::from_millis(500);
/// Not yet shown, for each camera. The device is slowed down beyond this.
const MAX_BUFFER: usize = 32 * 1024 * 1024;
/// The same as playing time, in milliseconds.
const MAX_AHEAD: i64 = 8_000;
/// How early a recording is requested, in milliseconds of playing time.
const LEAD: i64 = 5_000;
/// Kept of what was shown, for stepping back.
const MAX_PAST: usize = 32 * 1024 * 1024;
/// Largest size of a preview.
const PREVIEW: (u32, u32) = (480, 270);
const POLL: Duration = Duration::from_millis(50);

/// Converts between a device's times and its local time.
#[derive(Debug, Clone, Copy)]
pub struct Zone {
    form: TimeForm,
    /// Local time minus UTC at present, in seconds.
    offset: i64,
    /// The device keeps the same time as this computer, so that the
    /// computer's rules for daylight saving apply to it.
    as_computer: bool,
}

fn computer_offset(utc: Time) -> i64 {
    match chrono::Local.timestamp_opt(utc.0, 0).single() {
        Some(t) => t.offset().fix().local_minus_utc().into(),
        None => 0,
    }
}

/// The present date and time on this computer.
pub fn computer_now() -> Time {
    let utc = Time(chrono::Utc::now().timestamp());
    Time(utc.0 + computer_offset(utc))
}

impl Zone {
    pub async fn find(device: &Device) -> Result<Self, Error> {
        let form = device.time_form().await?;
        // Not needed for local times, and older devices may not answer. Without
        // a clock, the time zone of this computer is assumed.
        let clock = match form {
            TimeForm::Local => None,
            TimeForm::Utc => match device.clock().await {
                Err(Error::NoAnswer(_) | Error::Unreadable(_)) => None,
                other => other?,
            },
        };
        let utc = Time(chrono::Utc::now().timestamp());
        Ok(Self::new(form, clock, utc))
    }

    fn new(form: TimeForm, clock: Option<Time>, utc: Time) -> Self {
        let here = computer_offset(utc);
        // Zones differ by quarters of an hour; the rest is an inexact clock.
        let offset = clock.map_or(here, |c| quarters(c.0 - utc.0));
        Self {
            form,
            offset,
            as_computer: offset == here,
        }
    }

    fn offset(&self, utc: Time) -> i64 {
        if self.as_computer {
            computer_offset(utc)
        } else {
            self.offset
        }
    }

    pub fn to_local(self, t: Time) -> Time {
        match self.form {
            TimeForm::Local => t,
            TimeForm::Utc => Time(t.0 + self.offset(t)),
        }
    }

    pub fn to_device(self, local: Time) -> Time {
        match self.form {
            TimeForm::Local => local,
            TimeForm::Utc => Time(local.0 - self.offset(Time(local.0 - self.offset))),
        }
    }
}

/// Round to a quarter of an hour.
fn quarters(seconds: i64) -> i64 {
    (seconds + 450).div_euclid(900) * 900
}

/// A set of cameras, counted from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cameras(pub u16);

impl Cameras {
    pub fn one(camera: u8) -> Self {
        Self(1 << camera)
    }

    pub fn has(self, camera: u8) -> bool {
        self.0 & (1 << camera) != 0
    }

    pub fn iter(self) -> impl Iterator<Item = u8> {
        (0..16).filter(move |c| self.has(*c))
    }
}

/// Playing speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Speed {
    pub halves: u8,
}

impl Speed {
    pub const NORMAL: Self = Self { halves: 2 };

    fn factor(self) -> f64 {
        f64::from(self.halves) / 2.0
    }

    /// What to ask the device for. It knows only whole numbers; slow motion is
    /// done here.
    fn times(self) -> u8 {
        (self.halves / 2).max(1)
    }
}

/// What is known about the recordings of a device.
#[derive(Default)]
pub struct Library {
    zone: Option<Zone>,
    day: Option<Time>,
    /// By camera, for that day.
    found: HashMap<u8, Vec<Recording>>,
    /// Where playback has stopped, in local milliseconds, and what was loaded
    /// around that by each camera.
    at: i64,
    held: Vec<(u8, Held)>,
}

/// Frames in the order of their times.
type Held = Arc<Vec<(i64, Frame)>>;

impl Library {
    /// Forget what was found if it may have grown since.
    pub fn refresh(&mut self) {
        if self.day.is_some_and(|d| d.0 + DAY > computer_now().0) {
            self.found.clear();
        }
    }

    /// Search one day, given as local midnight, for cameras not yet known.
    /// Reports what it finds, and problems as notes. Returns early if stopped.
    pub async fn search(
        &mut self,
        device: &Device,
        cameras: Cameras,
        day: Time,
        stop: &watch::Receiver<bool>,
        sink: &dyn Sink,
    ) {
        if self.day != Some(day) {
            self.found.clear();
        }
        self.day = Some(day);
        for camera in cameras.iter() {
            if *stop.borrow() {
                return;
            }
            let recordings = match self.search_one(device, camera, day).await {
                Ok(found) => Ok(found),
                Err(e) => Err(format!("Could not list the recordings: {e}")),
            };
            sink(Event::Day {
                camera,
                day,
                recordings,
            });
        }
    }

    async fn search_one(
        &mut self,
        device: &Device,
        camera: u8,
        day: Time,
    ) -> Result<Vec<Found>, Error> {
        let zone = match self.zone {
            Some(z) => z,
            None => *self.zone.insert(Zone::find(device).await?),
        };
        let found = match self.found.entry(camera) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                let (from, to) = (zone.to_device(day), zone.to_device(Time(day.0 + DAY - 1)));
                e.insert(device.recordings(camera, from, to, zone.form).await?)
            }
        };
        let local = |r: &Recording| Found {
            start: zone.to_local(r.start),
            end: zone.to_local(r.end),
            cause: r.cause,
        };
        Ok(found.iter().map(local).collect())
    }

    /// Recordings of a camera found earlier that overlap a local time range,
    /// and how to read their times.
    pub fn between(&self, camera: u8, from: Time, to: Time) -> Option<(Zone, Vec<Recording>)> {
        let (zone, found) = (self.zone?, self.found.get(&camera)?);
        let (from, to) = (zone.to_device(from), zone.to_device(to));
        let inside = |r: &&Recording| r.end > from && r.start < to;
        Some((zone, found.iter().filter(inside).copied().collect()))
    }

    /// Play cameras in step, from a local time to the end of that day.
    #[allow(clippy::too_many_arguments)]
    pub async fn play(
        &mut self,
        device: &Arc<Device>,
        cameras: Cameras,
        at: Time,
        speed: Speed,
        screen: Arc<Screen>,
        mut stop: watch::Receiver<bool>,
        sink: Arc<dyn Sink>,
    ) {
        let note = |camera: u8, state: State, text: &str| {
            sink(Event::Note {
                camera: camera.into(),
                state,
                text: text.into(),
            });
        };
        cameras.iter().for_each(|c| note(c, State::Loading, ""));
        self.held.clear();
        let day = at.day_start();
        self.search(device, cameras, day, &stop, &*sink).await;
        let now = Arc::new(AtomicI64::new(at.0 * 1000));
        let mut loaders = JoinSet::new();
        let mut tracks = Vec::new();
        for camera in cameras.iter() {
            let (Some(zone), Some(found)) = (self.zone, self.found.get(&camera)) else {
                note(camera, State::Problem, "Could not list the recordings");
                continue;
            };
            let from = zone.to_device(at);
            let recordings = found.iter().copied().filter(|r| r.end > from).collect();
            let track = Arc::new(Mutex::new(Track::new(at)));
            let loader = Loader {
                device: device.clone(),
                zone,
                speed,
                now: now.clone(),
                track: track.clone(),
            };
            loaders.spawn(loader.run(recordings, from, stop.clone()));
            tracks.push((camera, track));
        }
        tokio::select! {
            () = show(&tracks, &now, speed, &screen, &sink) => sink(Event::PlaybackEnded),
            () = stopped(&mut stop) => {}
        }
        // They stop by themselves, after telling the device.
        while loaders.join_next().await.is_some() {}
        self.at = now.load(Relaxed);
        let held = |(camera, track): &(u8, Shared)| {
            let mut track = lock(track);
            let mut frames = std::mem::take(&mut track.past);
            frames.extend(track.frames.drain(..).map(|f| (f.time, f.frame)));
            frames.retain(|(_, f)| f.kind.is_video());
            (*camera, Arc::new(Vec::from(frames)))
        };
        self.held = tracks.iter().map(held).collect();
    }

    /// Show the exact pictures where playback has stopped, or first move to the
    /// next or previous one. Does nothing beyond what was loaded.
    pub async fn still(&mut self, forward: Option<bool>, screen: &Arc<Screen>, sink: &dyn Sink) {
        screen.silence();
        // The others follow the first camera that has something.
        let lead = self.held.iter().map(|(_, h)| h).find(|h| !h.is_empty());
        let Some(lead) = lead else { return };
        let now = lead.partition_point(|(t, _)| *t <= self.at);
        let wanted = match forward {
            None => now.checked_sub(1),
            Some(true) => Some(now),
            Some(false) => now.checked_sub(2),
        };
        let Some((at, _)) = wanted.and_then(|i| lead.get(i)) else {
            return;
        };
        self.at = *at;
        let mut tasks = JoinSet::new();
        for (camera, held) in &self.held {
            let camera = usize::from(*camera);
            // Cameras do not take their pictures at the very same time.
            let end = held.partition_point(|(t, _)| *t <= self.at + 20);
            let key = |f: &(i64, Frame)| f.1.kind == FrameKind::VideoKey;
            let Some(start) = held[..end].iter().rposition(key) else {
                continue;
            };
            let Some(codec) = held[start].1.extensions.video_codec else {
                continue;
            };
            let full = screen.take_full(camera);
            let size = if full { FULL } else { screen.get(camera) };
            let held = held.clone();
            if size.0 > 0 {
                tasks.spawn_blocking(move || {
                    let frames = held[start..end].iter().map(|(_, f)| &f.payload[..]);
                    let picture = still(codec, frames, size).ok().flatten();
                    (camera, full, picture)
                });
            }
        }
        sink(Event::Position(self.at));
        while let Some(done) = tasks.join_next().await {
            if let Ok((camera, full, Some(picture))) = done {
                sink(Event::Picture {
                    camera,
                    picture,
                    full,
                });
            }
        }
    }

    /// A small picture of a recording, or none if stopped or not possible.
    pub async fn preview(
        &mut self,
        device: &Device,
        what: Preview,
        mut stop: watch::Receiver<bool>,
    ) -> Option<Picture> {
        let Preview { camera, at } = what;
        let mut place = None;
        // The recording may be newer than what is known of today.
        for _ in 0..2 {
            let cameras = Cameras::one(camera);
            self.search(device, cameras, at.day_start(), &stop, &|_| {})
                .await;
            let (zone, found) = self.between(camera, at, Time(at.0 + 1))?;
            place = found.first().map(|r| (zone, *r));
            if place.is_some() {
                break;
            }
            self.refresh();
        }
        let (zone, recording) = place?;
        let open = Reader::open(device, &recording, zone.to_device(at), zone, 1);
        let mut reader = tokio::select! {
            r = open => r.ok()?,
            () = stopped(&mut stop) => return None,
        };
        let frame = loop {
            let frames = tokio::select! {
                f = reader.next() => f,
                () = stopped(&mut stop) => break None,
            };
            let Ok(Some(frames)) = frames else { break None };
            let key = |f: &(i64, Frame)| f.1.kind == FrameKind::VideoKey;
            if let Some((_, frame)) = frames.into_iter().find(key) {
                break Some(frame);
            }
        };
        reader.stop().await;
        let frame = frame?;
        let codec = frame.extensions.video_codec?;
        let decoded =
            tokio::task::spawn_blocking(move || still(codec, [&frame.payload[..]], PREVIEW));
        decoded.await.ok()?.ok()?
    }
}

#[derive(Debug, PartialEq)]
enum Phase {
    /// Loading a recording.
    Loading,
    /// The next recording does not begin soon.
    Waiting,
    /// Nothing more will come. Says why.
    Done(State, String),
}

/// What is loaded of one camera. Times are local, in milliseconds.
struct Track {
    frames: VecDeque<Queued>,
    bytes: usize,
    /// Already shown, from a key frame on.
    past: VecDeque<(i64, Frame)>,
    past_bytes: usize,
    /// Everything before this time is loaded, or does not exist.
    until: i64,
    phase: Phase,
}

struct Queued {
    time: i64,
    /// The first of a recording.
    first: bool,
    frame: Frame,
}

impl Track {
    fn new(at: Time) -> Self {
        Self {
            frames: VecDeque::new(),
            bytes: 0,
            past: VecDeque::new(),
            past_bytes: 0,
            until: at.0 * 1000,
            phase: Phase::Loading,
        }
    }
}

impl Track {
    /// Keep a frame that was shown, and forget the oldest ones.
    fn keep(&mut self, time: i64, frame: Frame) {
        self.past_bytes += frame.payload.len();
        self.past.push_back((time, frame));
        let key = |(_, f): &&(i64, Frame)| f.kind == FrameKind::VideoKey;
        while self.past.iter().filter(key).count() > 3 || self.past_bytes > MAX_PAST {
            let Some((_, old)) = self.past.pop_front() else {
                return;
            };
            self.past_bytes -= old.payload.len();
        }
    }
}

type Shared = Arc<Mutex<Track>>;

fn lock(track: &Shared) -> MutexGuard<'_, Track> {
    // Nothing panics while holding it.
    track.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Fills one track, one recording after another.
struct Loader {
    device: Arc<Device>,
    zone: Zone,
    speed: Speed,
    /// What is being shown.
    now: Arc<AtomicI64>,
    track: Shared,
}

impl Loader {
    /// How far a time lies ahead, in milliseconds as the user experiences it.
    fn ahead(&self, time: i64) -> i64 {
        ((time - self.now.load(Relaxed)) as f64 / self.speed.factor()) as i64
    }

    async fn run(self, recordings: Vec<Recording>, from: Time, mut stop: watch::Receiver<bool>) {
        let mut ending = Ok(());
        let mut any = false;
        for r in &recordings {
            let start = self.zone.to_local(r.start.max(from)).0 * 1000;
            {
                let mut track = lock(&self.track);
                track.until = track.until.max(start);
                track.phase = Phase::Waiting;
            }
            while self.ahead(start) > LEAD {
                tokio::select! {
                    () = sleep(POLL) => {}
                    () = stopped(&mut stop) => return,
                }
            }
            lock(&self.track).phase = Phase::Loading;
            match self.load(r, from, &mut stop).await {
                Ok(true) => any = true,
                Ok(false) => return,
                Err(text) => {
                    ending = Err(text);
                    break;
                }
            }
        }
        lock(&self.track).phase = match ending {
            Err(text) => Phase::Done(State::Problem, text),
            Ok(()) if any => Phase::Done(State::Idle, "End of this day's recordings".into()),
            Ok(()) => Phase::Done(State::Idle, "No recordings after this time".into()),
        };
    }

    /// Load one recording from `from`. Returns false if stopped.
    async fn load(
        &self,
        recording: &Recording,
        from: Time,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<bool, String> {
        let open = Reader::open(&self.device, recording, from, self.zone, self.speed.times());
        let mut reader = tokio::select! {
            r = open => r?,
            () = stopped(stop) => return Ok(false),
        };
        // At other speeds it would not be understood.
        reader.sound = self.speed == Speed::NORMAL;
        let mut first = true;
        let outcome = loop {
            let full = {
                let track = lock(&self.track);
                track.bytes > MAX_BUFFER || self.ahead(reader.last) > MAX_AHEAD
            };
            if full {
                tokio::select! {
                    () = sleep(POLL) => continue,
                    () = stopped(stop) => break Ok(false),
                }
            }
            let frames = tokio::select! {
                f = reader.next() => f,
                () = stopped(stop) => break Ok(false),
            };
            let frames = match frames {
                Ok(Some(f)) => f,
                Ok(None) => break Ok(true),
                Err(e) => break Err(e),
            };
            let mut track = lock(&self.track);
            track.until = track.until.max(reader.last);
            for (time, frame) in frames {
                track.bytes += frame.payload.len();
                track.frames.push_back(Queued { time, first, frame });
                first = false;
            }
        };
        reader.stop().await;
        outcome
    }
}

/// Reads the video of one recording.
pub struct Reader<'a> {
    stream: MediaStream<'a>,
    reader: DhavReader,
    buf: BytesMut,
    clock: FrameClock,
    /// The device's local time can differ from ours by whole quarters of an
    /// hour, if its daylight saving rules are not what we think.
    shift: Option<i64>,
    /// Wanted start, in local seconds.
    begin: i64,
    /// End of the recording and time of the last frame, in local milliseconds.
    pub end: i64,
    pub last: i64,
    /// The device has marked the end, so nothing is missing.
    pub ended: bool,
    /// Whether to give sound as well.
    pub sound: bool,
}

impl<'a> Reader<'a> {
    pub async fn open(
        device: &'a Device,
        recording: &Recording,
        from: Time,
        zone: Zone,
        times: u8,
    ) -> Result<Self, String> {
        let from = from.max(recording.start);
        let started = device.play(recording, from, zone.form, times).await;
        let stream = started.map_err(|e| match e {
            Error::Command { reason, .. } => {
                format!("The device refused to play this recording ({reason})")
            }
            e => format!("Could not play this recording: {e}"),
        })?;
        let begin = zone.to_local(from).0;
        Ok(Self {
            stream,
            reader: DhavReader::new(),
            buf: BytesMut::new(),
            clock: FrameClock::default(),
            shift: None,
            begin,
            end: zone.to_local(recording.end).0 * 1000,
            last: begin * 1000,
            ended: false,
            sound: false,
        })
    }

    /// The next frames, with local times in milliseconds. `None` at the end of
    /// the recording. Cancelling this loses nothing.
    pub async fn next(&mut self) -> Result<Option<Vec<(i64, Frame)>>, String> {
        // The end should be marked; silence is the second sign of it.
        let left = self.end - self.last;
        let patience = match left {
            left if left <= 2_000 => Duration::from_secs(1),
            left if left <= 10_000 => Duration::from_secs(3),
            _ => Duration::from_secs(15),
        };
        let data = match timeout(patience, self.stream.next()).await {
            Ok(Some(d)) if d.is_empty() => {
                self.ended = true;
                return Ok(None);
            }
            Ok(Some(d)) => d,
            _ if left <= 10_000 => return Ok(None),
            Ok(None) => return Err("The video was interrupted".into()),
            Err(_) => return Err("The device sent no more video".into()),
        };
        self.buf.extend_from_slice(&data);
        let mut frames = Vec::new();
        while let Some(frame) = self.reader.read(&mut self.buf) {
            if self.sound && frame.kind.is_sound() {
                // It belongs to the picture before it.
                frames.push((self.last, frame));
                continue;
            }
            if !frame.kind.is_video() {
                continue;
            }
            let time = self.clock.time(&frame);
            let begin = self.begin;
            let shift = self
                .shift
                .get_or_insert_with(|| quarters(time / 1000 - begin) * 1000);
            let time = time - *shift;
            self.last = self.last.max(time);
            frames.push((time, frame));
        }
        Ok(Some(frames))
    }

    pub async fn stop(self) {
        let _ = timeout(Duration::from_secs(2), self.stream.stop()).await;
    }
}

/// The time being shown, common to all cameras.
struct Clock {
    now: i64,
    /// Parts of a millisecond not yet in `now`.
    rest: f64,
    speed: Speed,
    /// Waiting until enough is loaded again.
    holding: bool,
}

impl Clock {
    /// Move on by some real time, as far as all cameras have loaded.
    fn advance(&mut self, elapsed: Duration, tracks: &[&Track]) {
        let open = || {
            tracks
                .iter()
                .filter(|t| !matches!(t.phase, Phase::Done(..)))
        };
        let limit = open().map(|t| t.until).min().unwrap_or(i64::MAX);
        if self.holding {
            let enough = (HEAD_START.as_millis() as f64 * self.speed.factor().max(1.0)) as i64;
            self.holding = open().any(|t| {
                // A camera whose recording begins later has nothing to load yet.
                t.phase == Phase::Loading
                    && t.until < self.now + enough
                    && (!t.frames.is_empty() || t.until <= self.now)
            });
            if self.holding {
                return;
            }
        }
        let step = elapsed.as_secs_f64() * 1000.0 * self.speed.factor() + self.rest;
        self.rest = step.fract();
        let next = self.now + step as i64;
        // Pass over times that no camera has recorded.
        let last = tracks
            .iter()
            .filter_map(|t| t.frames.front())
            .map(|f| f.time);
        let first = last.chain(open().map(|t| t.until)).min();
        if let Some(first) = first.filter(|f| *f > self.now + 1_000) {
            self.now = first;
            return;
        }
        if next > limit {
            self.now = self.now.max(limit);
            self.holding = open().any(|t| t.until == limit && t.phase == Phase::Loading);
        } else {
            self.now = next;
        }
    }
}

/// Show all tracks in step until everything has been shown.
async fn show(
    tracks: &[(u8, Shared)],
    now: &AtomicI64,
    speed: Speed,
    screen: &Arc<Screen>,
    sink: &Arc<dyn Sink>,
) {
    let mut clock = Clock {
        now: now.load(Relaxed),
        rest: 0.0,
        speed,
        holding: true,
    };
    let mut decoders: Vec<Option<mpsc::Sender<Frame>>> = tracks.iter().map(|_| None).collect();
    let mut noted = vec![String::new(); tracks.len()];
    let mut position = None;
    let mut before = Instant::now();
    loop {
        sleep(Duration::from_millis(10)).await;
        // After a hold-up, such as a busy computer, go on from where it was.
        let elapsed = before.elapsed().min(Duration::from_millis(100));
        before = Instant::now();
        let mut due = Vec::new();
        let mut finished = true;
        {
            let mut locked: Vec<_> = tracks.iter().map(|(_, t)| lock(t)).collect();
            clock.advance(elapsed, &locked.iter().map(|t| &**t).collect::<Vec<_>>());
            for (i, track) in locked.iter_mut().enumerate() {
                while track.frames.front().is_some_and(|f| f.time <= clock.now) {
                    let f = track.frames.pop_front().expect("there is one");
                    track.bytes -= f.frame.payload.len();
                    track.keep(f.time, f.frame.clone());
                    due.push((i, f));
                }
                let empty = track.frames.is_empty();
                finished &= empty && matches!(track.phase, Phase::Done(..));
                let (state, text) = match &track.phase {
                    Phase::Done(state, why) if empty => (*state, why.as_str()),
                    Phase::Waiting if empty && track.until > clock.now + 1_000 => {
                        (State::Idle, "No recording at this time")
                    }
                    _ => (State::Playing, ""),
                };
                if noted[i] != text {
                    noted[i] = text.into();
                    // The next picture clears it.
                    if !text.is_empty() {
                        decoders[i] = None;
                        sink(Event::Note {
                            camera: tracks[i].0.into(),
                            state,
                            text: text.into(),
                        });
                    }
                }
            }
        }
        now.store(clock.now, Relaxed);
        for (i, f) in due {
            if f.first || decoders[i].is_none() {
                let camera = tracks[i].0.into();
                decoders[i] = Some(start_decoder(camera, false, screen.clone(), sink.clone()));
            }
            if let Some(decoder) = &decoders[i] {
                // If the decoder has ended, it has said why.
                let _ = decoder.send(f.frame).await;
            }
        }
        // Often enough for the playhead to move smoothly.
        let part = clock.now.div_euclid(200);
        if !clock.holding && position != Some(part) {
            position = Some(part);
            sink(Event::Position(clock.now));
        }
        if finished {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones() {
        let now = Time::new(2026, 12, 21, 12 * 3600);
        // A device 5:45 ahead, whose clock is two minutes slow.
        let clock = Time(now.0 + 20_700 - 120);
        let zone = Zone::new(TimeForm::Utc, Some(clock), now);
        if !zone.as_computer {
            assert_eq!(zone.to_local(now), Time(now.0 + 20_700));
        }
        // Without a clock the computer's zone is assumed. Every time of day
        // converts back, also across daylight saving changes.
        let zone = Zone::new(TimeForm::Utc, None, now);
        for hour in 0..24 * 365 {
            let utc = Time(now.0 + hour * 3600);
            let back = zone.to_device(zone.to_local(utc));
            assert!((back.0 - utc.0).abs() <= 3600);
        }
        let zone = Zone::new(TimeForm::Local, Some(clock), now);
        assert_eq!(zone.to_device(now), now);
        assert_eq!(quarters(-3_700), -3_600);
        assert_eq!(quarters(449), 0);
    }

    fn track(until: i64, phase: Phase, frames: &[i64]) -> Track {
        let mut data = BytesMut::new();
        let queued = |time: &i64| {
            // The smallest frame there can be; only its time matters.
            data.extend_from_slice(
                b"DHAV\xfd\0\0\0\0\0\0\0\x20\0\0\0\0\0\0\0\0\0\0\0dhav\x20\0\0\0",
            );
            Queued {
                time: *time,
                first: false,
                frame: DhavReader::new().read(&mut data).expect("a frame"),
            }
        };
        Track {
            frames: frames.iter().map(queued).collect(),
            bytes: 0,
            past: VecDeque::new(),
            past_bytes: 0,
            until,
            phase,
        }
    }

    fn clock(now: i64, halves: u8) -> Clock {
        Clock {
            now,
            rest: 0.0,
            speed: Speed { halves },
            holding: false,
        }
    }

    const STEP: Duration = Duration::from_millis(100);

    #[test]
    fn clock_keeps_cameras_in_step() {
        for (halves, step) in [(1, 50), (2, 100), (16, 800)] {
            let mut c = clock(1_000, halves);
            c.advance(STEP, &[&track(9_000, Phase::Loading, &[1_500])]);
            assert_eq!(c.now, 1_000 + step);
        }
        // All wait for the one that has not loaded, until it has some reserve.
        let mut c = clock(1_000, 2);
        let ready = track(9_000, Phase::Loading, &[1_040]);
        c.advance(STEP, &[&ready, &track(1_050, Phase::Loading, &[])]);
        c.advance(STEP, &[&ready, &track(1_300, Phase::Loading, &[1_300])]);
        assert_eq!((c.now, c.holding), (1_050, true));
        c.advance(STEP, &[&ready, &track(1_600, Phase::Loading, &[1_300])]);
        assert_eq!((c.now, c.holding), (1_150, false));
        // Not for one that has ended, nor for one that begins later.
        let ended = track(0, Phase::Done(State::Idle, String::new()), &[]);
        let later = track(99_000, Phase::Waiting, &[]);
        c.advance(STEP, &[&ready, &ended, &later]);
        assert_eq!(c.now, 1_250);
    }

    #[test]
    fn clock_passes_over_empty_times() {
        let mut c = clock(1_000, 2);
        let a = track(50_000, Phase::Waiting, &[]);
        let b = track(70_000, Phase::Loading, &[40_000]);
        c.advance(STEP, &[&a, &b]);
        assert_eq!(c.now, 40_000, "to the first recording of any camera");
        // Not while a camera may still have something to show before that.
        let mut c = clock(1_000, 2);
        c.advance(STEP, &[&a, &track(1_050, Phase::Loading, &[])]);
        assert_eq!((c.now, c.holding), (1_050, true));
    }
}
