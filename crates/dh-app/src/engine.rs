//! Keeps one device connected and its cameras playing. Knows nothing of the UI.

use std::path::Path as FilePath;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::BytesMut;
use dh_client::{Cause, Credentials, Device, Endpoint, Error, Mark, Preset, Ptz, Time};
use dh_media::decode::{Picture, VideoDecoder};
use dh_media::dhav::{AudioFormat, DhavReader, Frame, FrameKind, VideoCodec};
use dh_media::sound::SoundDecoder;
use dh_transport::p2p::Path;
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, timeout};

use crate::clip::{self, Clip};
use crate::hardware;
use crate::player::{Cameras, Library, Speed};
use crate::speaker::Speaker;
use crate::steer::{self, Steer};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(40);
const SILENCE: Duration = Duration::from_secs(15);
const MAX_CAMERAS: u8 = 16;
/// Frames waiting for the decoder beyond which pictures are skipped.
const BACKLOG: usize = 5;
/// Larger than any picture.
pub const FULL: (u32, u32) = (16_384, 16_384);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Direct,
    Relay,
    Lan,
    /// Not a device, but recordings.
    Files,
}

/// What a camera is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Playing,
    Loading,
    /// It is tried again after some seconds.
    Retry(u64),
    NoSignal,
    /// Nothing to show, and nothing wrong.
    Idle,
    Problem,
}

/// One recording, in local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub start: Time,
    pub end: Time,
    /// What it was made for, if not by schedule.
    pub cause: Option<Cause>,
}

pub enum Event {
    Status(String),
    /// The connection was lost, and is tried again after some seconds.
    Retrying(u64),
    Connected {
        cameras: usize,
        route: Route,
    },
    Note {
        camera: usize,
        state: State,
        /// Says more than the state, or nothing.
        text: String,
    },
    Picture {
        camera: usize,
        picture: Picture,
        /// In the size asked for with [`Screen::want_full`].
        full: bool,
    },
    /// A camera's video is decoded by the hardware from now on.
    #[cfg(target_os = "android")]
    Surface {
        camera: usize,
        frames: Arc<hardware::Frames>,
    },
    /// The hardware has a new picture.
    #[cfg(target_os = "android")]
    Fresh,
    /// This camera has sound.
    Sound {
        camera: usize,
    },
    Stats {
        camera: usize,
        size: Option<(u16, u16)>,
        fps: f32,
        megabits: f32,
    },
    /// The picture at a time of a recording.
    Preview {
        at: Preview,
        picture: Picture,
    },
    /// Recordings of one day.
    Day {
        camera: u8,
        day: Time,
        recordings: Result<Vec<Found>, String>,
    },
    /// What happened on a day, as far as the device tells.
    Marks {
        day: Time,
        marks: Vec<Mark>,
    },
    /// This camera can be moved.
    Movable {
        ptz: Ptz,
        presets: Vec<Preset>,
    },
    /// This camera has ignored every known form of the command to move, except
    /// perhaps the older one.
    Still {
        camera: usize,
        older: bool,
    },
    /// Something the user should know, without a lasting effect.
    Notice(String),
    /// The days with recordings, day 1 in the lowest bit.
    Month {
        month: Month,
        days: u32,
    },
    /// Progress of saving a clip, as a part from 0 to 1.
    Saving {
        camera: u8,
        part: f32,
    },
    Saved {
        files: Vec<std::path::PathBuf>,
        problems: Vec<String>,
    },
    /// The local time of the recording being shown, in milliseconds.
    Position(i64),
    /// Playback has come to an end by itself.
    PlaybackEnded,
    /// The user name or password is wrong, and nothing more is tried.
    Refused(String),
    /// Connecting failed for another reason, and nothing more is tried.
    Failed(String),
    /// The connection has ended because the user has left the app.
    Away,
}

/// What the user wants to see. Times are the device's local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// All cameras. The substream needs less bandwidth. Recordings have no such
    /// choice.
    Live { substream: bool },
    /// The recordings of one day, without playing any.
    Day { cameras: Cameras, day: Time },
    Play {
        cameras: Cameras,
        at: Time,
        speed: Speed,
    },
    /// The picture at which playback has just stopped.
    Paused,
    /// The next or previous picture after that. The number makes each one new.
    Step { forward: bool, number: u32 },
}

/// A month whose recorded days the user wants to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Month {
    pub cameras: Cameras,
    pub year: u16,
    pub month: u8,
}

/// A small picture the user wants to see before playing. In local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Preview {
    pub camera: u8,
    pub at: Time,
}

/// What the user asks of a running connection.
pub struct Wishes {
    pub view: watch::Receiver<View>,
    /// Answered beside the view, without disturbing it.
    pub month: watch::Receiver<Option<Month>>,
    /// Saved beside the view. `None` cancels.
    pub clip: watch::Receiver<Option<Arc<Clip>>>,
    pub preview: watch::Receiver<Option<Preview>>,
    /// `None` stops the camera.
    pub steer: watch::Receiver<Option<Steer>>,
    /// The user has left the app, which happens on phones. There is no connection
    /// then, and afterwards the same is shown again.
    pub away: watch::Receiver<bool>,
    pub stop: watch::Receiver<bool>,
}

pub trait Sink: Fn(Event) + Send + Sync + 'static {}
impl<T: Fn(Event) + Send + Sync + 'static> Sink for T {}

/// What the window wants from the decoders. Cameras count from 0.
pub struct Screen {
    /// The size each camera is shown at, in pixels. Zero means it is hidden.
    sizes: Vec<(AtomicU32, AtomicU32)>,
    /// The next picture is wanted in its full size.
    full: Vec<AtomicBool>,
    /// The camera to be heard, or -1.
    audible: AtomicI32,
    speaker: Speaker,
    /// The sizes of the main streams, which show the true shape of a picture.
    /// Zero means unknown.
    shapes: Vec<(AtomicU32, AtomicU32)>,
    /// The cameras that move only with the older command, the first one in the
    /// lowest bit.
    older: AtomicU32,
    /// Hidden cameras are not decoded. A computer does it, to be ready at once.
    saves_work: bool,
}

impl Default for Screen {
    fn default() -> Self {
        let size = || (AtomicU32::new(960), AtomicU32::new(540));
        Self {
            sizes: (0..MAX_CAMERAS).map(|_| size()).collect(),
            full: (0..MAX_CAMERAS).map(|_| AtomicBool::default()).collect(),
            audible: AtomicI32::new(-1),
            speaker: Speaker::default(),
            shapes: (0..MAX_CAMERAS).map(|_| Default::default()).collect(),
            older: AtomicU32::new(0),
            saves_work: cfg!(target_os = "android"),
        }
    }
}

impl Screen {
    pub fn set(&self, camera: usize, (width, height): (u32, u32)) {
        if let Some((w, h)) = self.sizes.get(camera) {
            w.store(width, Relaxed);
            h.store(height, Relaxed);
        }
    }

    pub fn get(&self, camera: usize) -> (u32, u32) {
        self.sizes
            .get(camera)
            .map_or((0, 0), |(w, h)| (w.load(Relaxed), h.load(Relaxed)))
    }

    /// Ask for one picture in full size, which is then marked as such.
    pub fn want_full(&self, camera: usize) {
        if let Some(full) = self.full.get(camera) {
            full.store(true, Relaxed);
        }
    }

    pub fn take_full(&self, camera: usize) -> bool {
        self.full
            .get(camera)
            .is_some_and(|f| f.swap(false, Relaxed))
    }

    pub fn listen(&self, camera: Option<usize>) {
        let camera = camera.and_then(|c| i32::try_from(c).ok()).unwrap_or(-1);
        if self.audible.swap(camera, Relaxed) != camera {
            self.speaker.clear();
        }
    }

    pub fn set_older_moves(&self, cameras: u32) {
        self.older.store(cameras, Relaxed);
    }

    pub fn moves_the_older_way(&self, camera: u8) -> bool {
        self.older.load(Relaxed) >> camera & 1 == 1
    }

    fn set_shape(&self, camera: usize, (width, height): (u32, u32)) {
        if let Some((w, h)) = self.shapes.get(camera) {
            w.store(width, Relaxed);
            h.store(height, Relaxed);
        }
    }

    fn shape(&self, camera: usize) -> Option<(u32, u32)> {
        let (w, h) = self.shapes.get(camera)?;
        Some((w.load(Relaxed), h.load(Relaxed))).filter(|s| s.0 > 0 && s.1 > 0)
    }

    pub fn silence(&self) {
        self.speaker.clear();
    }
}

/// Completes when the user wants to stop.
pub async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|s| *s).await;
}

/// Completes when the user has left the app.
async fn left(away: &mut watch::Receiver<bool>) {
    if away.wait_for(|a| *a).await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn open(endpoint: &Endpoint, credentials: &Credentials) -> Result<Device, Error> {
    let session = dh_transport::connect(endpoint, credentials, CONNECT_TIMEOUT).await?;
    Device::login(session, credentials).await
}

/// Connect, show all cameras, and reconnect after interruptions until stopped.
///
/// Only a password that has worked is ever used again without the user.
pub async fn run(
    endpoint: Endpoint,
    credentials: Credentials,
    screen: Arc<Screen>,
    mut wishes: Wishes,
    sink: Arc<dyn Sink>,
) {
    let mut worked = false;
    let mut delay = Duration::from_secs(5);
    loop {
        // An attempt with a new password goes on, because the device might already
        // have refused it.
        if worked && *wishes.away.borrow() {
            sink(Event::Away);
            tokio::select! {
                _ = wishes.away.wait_for(|a| !*a) => {}
                () = stopped(&mut wishes.stop) => return,
            }
            delay = Duration::from_secs(5);
        }
        sink(Event::Status("Connecting…".into()));
        let opened = tokio::select! {
            r = open(&endpoint, &credentials) => r,
            () = stopped(&mut wishes.stop) => return,
        };
        match opened {
            Ok(device) => {
                worked = true;
                delay = Duration::from_secs(5);
                let device = Arc::new(device);
                let cameras = device.channels().clamp(1, MAX_CAMERAS);
                let route = match device.session().tunnel().map(|t| t.path()) {
                    Some(Path::Direct) => Route::Direct,
                    Some(Path::Relay) => Route::Relay,
                    None => Route::Lan,
                };
                sink(Event::Connected {
                    cameras: cameras.into(),
                    route,
                });
                let end = show_views(&device, cameras, &screen, &mut wishes, &sink);
                match end.await {
                    Next::Stop => return,
                    Next::Away => continue,
                    Next::Lost | Next::View => {}
                }
            }
            Err(e) if e.is_wrong_password() => return sink(Event::Refused(e.to_string())),
            Err(e) if e.is_refusal() => return sink(Event::Failed(e.to_string())),
            Err(e) if !worked => return sink(Event::Failed(e.to_string())),
            Err(_) => {}
        }
        sink(Event::Retrying(delay.as_secs()));
        tokio::select! {
            () = sleep(delay) => {}
            Ok(()) = wishes.away.changed() => {}
            () = stopped(&mut wishes.stop) => return,
        }
        delay = (delay * 2).min(Duration::from_secs(60));
    }
}

#[derive(Debug, PartialEq)]
enum Next {
    /// The connection was lost.
    Lost,
    Stop,
    Away,
    View,
}

/// Show what the user asks for, until told to stop or the connection is lost.
async fn show_views(
    device: &Arc<Device>,
    cameras: u8,
    screen: &Arc<Screen>,
    wishes: &mut Wishes,
    sink: &Arc<dyn Sink>,
) -> Next {
    let Wishes {
        view,
        month,
        clip,
        preview,
        steer,
        away,
        stop,
    } = wishes;
    let views = view;
    let mut library = Library::default();
    let mut months = tokio::task::JoinSet::new();
    let mut clips = tokio::task::JoinSet::new();
    let (mut clip_stop, _) = watch::channel(false);
    let mut previews = tokio::task::JoinSet::new();
    let (mut preview_stop, _) = watch::channel(false);
    let previewed = Arc::new(tokio::sync::Mutex::new(Library::default()));
    let mut steering = tokio::task::JoinSet::new();
    let (steer_stop, steer_stopped) = watch::channel(false);
    steering.spawn(steer::run(
        device.clone(),
        cameras,
        screen.clone(),
        steer.clone(),
        steer_stopped,
        sink.clone(),
    ));
    let mut marks = tokio::task::JoinSet::new();
    // The day whose events are shown or looked for.
    let (marked, _) = watch::channel(None);
    let marked = Arc::new(marked);
    let answers = Arc::new(AtomicBool::new(true));
    let mut shapes_known = false;
    loop {
        let view = *views.borrow_and_update();
        let day = match view {
            View::Day { day, .. } => Some(day),
            View::Play { at, .. } => Some(at.day_start()),
            _ => None,
        };
        if day.is_some() && *marked.borrow() != day {
            marked.send_replace(day);
            marks.spawn(show_marks(
                device.clone(),
                cameras,
                marked.clone(),
                answers.clone(),
                sink.clone(),
            ));
        }
        // Nothing from a view may arrive after the next one has begun.
        let current = Arc::new(AtomicBool::new(true));
        let gate: Arc<dyn Sink> = {
            let (sink, current) = (sink.clone(), current.clone());
            Arc::new(move |event| {
                if current.load(Relaxed) {
                    sink(event);
                }
            })
        };
        let (view_stop, view_stopped) = watch::channel(false);
        let work = async {
            match view {
                View::Live { substream } => {
                    if substream && !shapes_known {
                        shapes_known = true;
                        // Better a squeezed picture than a late one.
                        let sizes = timeout(Duration::from_secs(3), device.main_sizes()).await;
                        let sizes = sizes.ok().and_then(Result::ok).unwrap_or_default();
                        for (camera, size) in sizes.into_iter().enumerate() {
                            if let Some(size) = size {
                                screen.set_shape(camera, size);
                            }
                        }
                    }
                    let mut tasks = tokio::task::JoinSet::new();
                    for camera in 0..cameras {
                        tasks.spawn(play(
                            device.clone(),
                            camera,
                            substream,
                            screen.clone(),
                            view_stopped.clone(),
                            gate.clone(),
                        ));
                    }
                    while tasks.join_next().await.is_some() {}
                }
                View::Paused => library.still(None, screen, &*gate).await,
                View::Step { forward, .. } => {
                    library.still(Some(forward), screen, &*gate).await;
                }
                View::Day { cameras, day } => {
                    library.refresh();
                    library
                        .search(device, cameras, day, &view_stopped, &*gate)
                        .await;
                }
                View::Play { cameras, at, speed } => {
                    let (screen, gate) = (screen.clone(), gate.clone());
                    library
                        .play(device, cameras, at, speed, screen, view_stopped, gate)
                        .await;
                }
            }
        };
        tokio::pin!(work);
        let mut done = false;
        let next = loop {
            tokio::select! {
                () = &mut work, if !done => done = true,
                () = device.closed() => break Next::Lost,
                () = stopped(stop) => break Next::Stop,
                () = left(away) => break Next::Away,
                Ok(()) = month.changed() => {
                    if let Some(month) = *month.borrow_and_update() {
                        months.abort_all();
                        months.spawn(show_month(device.clone(), month, sink.clone()));
                    }
                }
                Ok(()) = clip.changed() => {
                    let _ = clip_stop.send(true);
                    let wanted = clip.borrow_and_update().clone();
                    if let Some(wanted) = wanted {
                        let stopped;
                        (clip_stop, stopped) = watch::channel(false);
                        clips.spawn(clip::save(device.clone(), wanted, stopped, sink.clone()));
                    }
                }
                Ok(()) = preview.changed() => {
                    let _ = preview_stop.send(true);
                    if let Some(wanted) = *preview.borrow_and_update() {
                        let stopped;
                        (preview_stop, stopped) = watch::channel(false);
                        let (device, sink) = (device.clone(), sink.clone());
                        let library = previewed.clone();
                        previews.spawn(async move {
                            // One at a time: the device has to hear that the
                            // previous one is over.
                            let mut library = library.lock().await;
                            if let Some(picture) = library.preview(&device, wanted, stopped).await {
                                sink(Event::Preview { at: wanted, picture });
                            }
                        });
                    }
                }
                changed = views.changed() => {
                    break if changed.is_ok() { Next::View } else { Next::Stop };
                }
            }
        };
        current.store(false, Relaxed);
        let on_purpose = matches!(next, Next::Stop | Next::Away);
        if on_purpose {
            let _ = steer_stop.send(true);
            let _ = clip_stop.send(true);
            let _ = preview_stop.send(true);
        }
        if next != Next::Lost && !done {
            // Let the cameras tell the device that they stop.
            let _ = view_stop.send(true);
            let _ = timeout(Duration::from_secs(3), &mut work).await;
        }
        if next != Next::View {
            // A clip being saved is deleted, or completed as far as it got.
            let saved = async {
                while on_purpose && steering.join_next().await.is_some() {}
                while clips.join_next().await.is_some() {}
                while on_purpose && previews.join_next().await.is_some() {}
            };
            let _ = timeout(Duration::from_secs(3), saved).await;
            return next;
        }
    }
}

/// Look for what happened on a day, unless another day is chosen meanwhile.
async fn show_marks(
    device: Arc<Device>,
    cameras: u8,
    marked: Arc<watch::Sender<Option<Time>>>,
    answers: Arc<AtomicBool>,
    sink: Arc<dyn Sink>,
) {
    let Some(day) = *marked.borrow() else { return };
    // The list of recordings is more urgent.
    sleep(Duration::from_secs(1)).await;
    let wanted = || *marked.borrow() == Some(day) && answers.load(Relaxed);
    let end = Time(day.0 + crate::player::DAY - 1);
    let channels: Vec<u8> = (0..cameras).collect();
    let mut marks = Vec::new();
    if wanted() {
        match device.detections(&channels, day, end, wanted).await {
            Ok(found) => marks.extend(found),
            // Each further try would hold up everything else.
            Err(_) => answers.store(false, Relaxed),
        }
    }
    if wanted() {
        match device.movement_log(day, end, cameras, wanted).await {
            Ok(found) => marks.extend(found),
            Err(_) => answers.store(false, Relaxed),
        }
    }
    if *marked.borrow() == Some(day) {
        sink(Event::Marks { day, marks });
    }
}

async fn show_month(device: Arc<Device>, month: Month, sink: Arc<dyn Sink>) {
    let mut days = 0;
    for camera in month.cameras.iter() {
        // Only a help for choosing a day, so do without if it fails.
        let found = device.recorded_days(camera, month.year, month.month).await;
        for day in found.unwrap_or_default() {
            days |= 1 << (day - 1);
        }
    }
    sink(Event::Month { month, days });
}

/// Play one camera until stopped, restarting its video when it is lost.
async fn play(
    device: Arc<Device>,
    channel: u8,
    substream: bool,
    screen: Arc<Screen>,
    mut stop: watch::Receiver<bool>,
    sink: Arc<dyn Sink>,
) {
    let camera = usize::from(channel);
    let advice = |state| match state {
        State::NoSignal if substream => "The main stream (HD) may work",
        _ => "",
    };
    let note = |state: State| {
        sink(Event::Note {
            camera,
            state,
            text: advice(state).into(),
        });
    };
    loop {
        note(State::Loading);
        let started = tokio::select! {
            r = device.live(channel, u8::from(substream)) => r,
            () = stopped(&mut stop) => return,
        };
        let wait = match started {
            Ok(mut live) => {
                let squeezed = substream;
                let frames = start_decoder(camera, squeezed, screen.clone(), sink.clone());
                let (mut reader, mut buf) = (DhavReader::new(), BytesMut::new());
                loop {
                    let data = tokio::select! {
                        d = timeout(SILENCE, live.next()) => d,
                        () = stopped(&mut stop) => {
                            let _ = timeout(Duration::from_secs(2), live.stop()).await;
                            return;
                        }
                    };
                    match data {
                        Err(_) => note(State::NoSignal),
                        Ok(None) => break,
                        Ok(Some(data)) => {
                            buf.extend_from_slice(&data);
                            while let Some(frame) = reader.read(&mut buf) {
                                if let Some((w, h)) = frame.extensions.size {
                                    if !substream {
                                        screen.set_shape(camera, (w.into(), h.into()));
                                    }
                                }
                                if frames.send(frame).await.is_err() {
                                    return; // the decoder has said why
                                }
                            }
                        }
                    }
                }
                note(State::Retry(5));
                5
            }
            Err(Error::Command { .. }) => {
                note(State::NoSignal);
                60
            }
            Err(_) => {
                note(State::Retry(5));
                5
            }
        };
        tokio::select! {
            () = sleep(Duration::from_secs(wait)) => {}
            () = stopped(&mut stop) => return,
        }
    }
}

/// Start a thread that turns frames into pictures. `squeezed` if they may not
/// have the shape of the main stream, but should.
pub fn start_decoder(
    camera: usize,
    squeezed: bool,
    screen: Arc<Screen>,
    sink: Arc<dyn Sink>,
) -> mpsc::Sender<Frame> {
    let (tx, rx) = mpsc::channel(100);
    std::thread::spawn(move || decode(camera, squeezed, &screen, &sink, rx));
    tx
}

/// The sound of one camera.
#[derive(Default)]
struct Sound {
    /// The format is given only now and then.
    format: Option<AudioFormat>,
    decoder: Option<SoundDecoder>,
}

impl Sound {
    fn frame(&mut self, camera: usize, frame: &Frame, screen: &Screen, sink: &dyn Sink) {
        let format = frame.extensions.audio.or(self.format);
        if format != self.format {
            self.format = format;
            self.decoder = format.and_then(|f| SoundDecoder::new(f).ok());
            if self.decoder.is_some() {
                sink(Event::Sound { camera });
            }
        }
        let Some(decoder) = &mut self.decoder else {
            return;
        };
        if screen.audible.load(Relaxed) == camera as i32 {
            let (samples, rate) = decoder.decode(&frame.payload);
            screen.speaker.play(&samples, rate);
        }
    }
}

/// Measures one camera's video.
struct Meter {
    since: Instant,
    frames: u32,
    bytes: usize,
    size: Option<(u16, u16)>,
}

impl Meter {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            frames: 0,
            bytes: 0,
            size: None,
        }
    }

    fn frame(&mut self, camera: usize, frame: &Frame, sink: &dyn Sink) {
        self.frames += 1;
        self.bytes += frame.payload.len();
        self.size = frame.extensions.size.or(self.size);
        let seconds = self.since.elapsed().as_secs_f32();
        if seconds >= 2.0 {
            sink(Event::Stats {
                camera,
                size: self.size,
                fps: self.frames as f32 / seconds,
                megabits: self.bytes as f32 * 8e-6 / seconds,
            });
            *self = Self {
                size: self.size,
                ..Self::new()
            };
        }
    }
}

/// The likely shape of a substream if the main stream's is unknown: these sizes
/// come from television, but the cameras of today are wide.
fn usual_shape(size: Option<(u16, u16)>) -> Option<(u32, u32)> {
    let old = [(704, 576), (704, 480), (640, 480), (352, 288), (352, 240)];
    size.filter(|s| old.contains(s)).map(|_| (16, 9))
}

/// The frames since the last key frame, from which a new decoder can start at once.
#[derive(Default)]
struct Group(Vec<Frame>);

impl Group {
    fn add(&mut self, frame: &Frame) {
        let key = frame.kind == FrameKind::VideoKey;
        // More than usual would take too much memory, and too long to catch up.
        if key || self.0.len() >= 300 {
            self.0.clear();
        }
        if key || !self.0.is_empty() {
            self.0.push(frame.clone());
        }
    }
}

enum Decoder {
    Software(VideoDecoder),
    Hardware(hardware::Decoder),
}

impl Decoder {
    fn codec(&self) -> VideoCodec {
        match self {
            Self::Software(d) => d.codec(),
            Self::Hardware(d) => d.codec(),
        }
    }
}

fn decode(
    camera: usize,
    squeezed: bool,
    screen: &Screen,
    sink: &Arc<dyn Sink>,
    mut frames: mpsc::Receiver<Frame>,
) {
    let mut decoder: Option<Decoder> = None;
    let mut hardware = Some(None); // when it was asked last, or None if it is broken
    let mut group = Group::default();
    let (mut sound, mut meter) = (Sound::default(), Meter::new());
    let mut noted = None;
    let mut note = |state: State, text: &'static str| {
        if noted != Some((state, text)) {
            noted = Some((state, text));
            sink(Event::Note {
                camera,
                state,
                text: text.into(),
            });
        }
    };
    let mut skipped = 0;
    let mut last = Instant::now();
    while let Some(frame) = frames.blocking_recv() {
        if frame.kind.is_sound() {
            sound.frame(camera, &frame, screen, &**sink);
            continue;
        }
        if !frame.kind.is_video() {
            continue;
        }
        meter.frame(camera, &frame, &**sink);
        if frame.extensions.encrypted {
            note(State::Problem, "Encrypted video is not supported");
            continue;
        }
        if screen.saves_work {
            group.add(&frame);
            // The hardware has only a few decoders, for the cameras that are shown.
            if screen.get(camera).0 == 0 {
                decoder = None;
                continue;
            }
        }
        // The frames that a new decoder needs before this one.
        let earlier = group.0.len().saturating_sub(1);
        let key = match group.0.first() {
            Some(first) if decoder.is_none() => Some(first),
            _ => Some(&frame).filter(|f| f.kind == FrameKind::VideoKey),
        };
        if let Some((key, codec)) = key.and_then(|k| Some((k, k.extensions.video_codec?))) {
            let size = key.extensions.size;
            let shape = || screen.shape(camera).or(usual_shape(size));
            let shape = squeezed.then(shape).flatten();
            if decoder.as_ref().is_some_and(|d| d.codec() != codec) {
                decoder = None;
            }
            // Another camera may have given one back.
            let now = Some(hardware::given_back());
            let on_hardware = matches!(decoder, Some(Decoder::Hardware(_)));
            let mut new = decoder.is_none();
            if !on_hardware && hardware.is_some_and(|asked| asked != now) {
                hardware = Some(now);
                if let Some(d) = hardware::Decoder::new(camera, codec, size, shape, sink) {
                    decoder = Some(Decoder::Hardware(d));
                    new = true;
                }
            }
            if decoder.is_none() {
                match VideoDecoder::new(codec) {
                    Ok(mut d) => {
                        d.set_shape(shape);
                        decoder = Some(Decoder::Software(d));
                    }
                    Err(_) => note(State::Problem, "This video format is not supported"),
                }
            }
            for frame in group.0.iter().take(if new { earlier } else { 0 }) {
                match &mut decoder {
                    Some(Decoder::Software(d)) => drop(d.decode(&frame.payload, (2, 2), false)),
                    Some(Decoder::Hardware(d)) => drop(d.decode(&frame.payload, false, false)),
                    None => {}
                }
            }
        }
        // Nothing can be decoded before the first key frame.
        let Some(running) = &mut decoder else {
            continue;
        };
        let full = screen.take_full(camera);
        let size = if full { FULL } else { screen.get(camera) };
        // When late, catch up by showing fewer pictures, but never none.
        // Fast playback has more pictures than a screen can show.
        let soon = last.elapsed() < Duration::from_millis(15);
        let show = full || size.0 > 0 && ((frames.len() <= BACKLOG && !soon) || skipped >= 10);
        if show {
            last = Instant::now();
        }
        skipped = if show { 0 } else { skipped + 1 };
        let software = match running {
            Decoder::Software(d) => d,
            Decoder::Hardware(d) => {
                match d.decode(&frame.payload, show, full) {
                    Ok(true) => note(State::Playing, ""),
                    Ok(false) => {}
                    Err(_) => {
                        // Go on without it.
                        (decoder, hardware) = (None, None);
                        if full {
                            screen.want_full(camera);
                        }
                    }
                }
                continue;
            }
        };
        if let Ok(Some(picture)) = software.decode(&frame.payload, size, show) {
            note(State::Playing, "");
            sink(Event::Picture {
                camera,
                picture,
                full,
            });
        } else if full {
            screen.want_full(camera);
        }
    }
}

/// Play recordings in the device's own format, one per camera.
pub async fn play_files(
    files: Vec<std::path::PathBuf>,
    screen: Arc<Screen>,
    mut stop: watch::Receiver<bool>,
    sink: Arc<dyn Sink>,
) {
    sink(Event::Connected {
        cameras: files.len(),
        route: Route::Files,
    });
    let mut tasks = tokio::task::JoinSet::new();
    for (camera, file) in files.into_iter().enumerate() {
        tasks.spawn(play_file(camera, file, screen.clone(), sink.clone()));
    }
    tokio::select! {
        () = async { while tasks.join_next().await.is_some() {} } => {}
        () = stopped(&mut stop) => {}
    }
}

async fn play_file(
    camera: usize,
    file: impl AsRef<FilePath>,
    screen: Arc<Screen>,
    sink: Arc<dyn Sink>,
) {
    let (state, text) = match std::fs::read(file) {
        Err(e) => (State::Problem, format!("Could not read the file: {e}")),
        Ok(data) => {
            let frames = start_decoder(camera, false, screen, sink.clone());
            let (mut reader, mut buf) = (DhavReader::new(), BytesMut::from(&data[..]));
            let mut clock: Option<u16> = None;
            while let Some(frame) = reader.read(&mut buf) {
                if frame.kind.is_video() {
                    let step = clock.map_or(0, |c| frame.millis.wrapping_sub(c));
                    clock = Some(frame.millis);
                    sleep(Duration::from_millis(step.min(1000).into())).await;
                }
                if frames.send(frame).await.is_err() {
                    break;
                }
            }
            (State::Idle, "End of recording".into())
        }
    };
    sink(Event::Note {
        camera,
        state,
        text,
    });
}

#[cfg(test)]
mod tests {
    //! The engine against a simulated recorder with two cameras.

    use super::*;
    use dh_client::Motion;
    use dh_proto::dvrip::{self, Challenge, LoginForm, Text};
    use serde_json::{json, Value};
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::Notify;

    const RECORDED: Time = Time(1_797_811_200 + 36_000);

    #[derive(Default)]
    struct Recorder {
        logins: AtomicUsize,
        stops: AtomicUsize,
        connections: AtomicU32,
        /// Which camera each connection was started for.
        started: Mutex<std::collections::HashMap<u32, u8>>,
        /// Start times of recordings that were asked for.
        played: Mutex<Vec<String>>,
        /// The kind of each live stream that was asked for.
        streams: Mutex<Vec<String>>,
        /// Commands for moving cameras.
        moves: Mutex<Vec<String>>,
        /// Older commands: whether each one stops, and what it does.
        older: Mutex<Vec<(u8, u8)>>,
        /// The camera does not react to any command.
        stuck: AtomicBool,
        position: AtomicU32,
        changed: Notify,
        /// Drops every connection.
        cut: Notify,
    }

    fn frame(kind: u8, set: &[(usize, u8)], data: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; 32];
        f[0] = kind;
        f[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
        set.iter().for_each(|(i, v)| f[*i] = *v);
        f.extend(data);
        f
    }

    /// The test pattern, one block per picture, in the device's container.
    /// Dates count from `start`.
    fn video(channel: u8, start: Time) -> Vec<Vec<u8>> {
        let data = include_bytes!("../../dh-media/tests/data/synthetic.h265");
        let starts: Vec<usize> = (0..data.len() - 3)
            .filter(|i| data[*i..].starts_with(&[0, 0, 1]))
            .collect();
        let mut from = 0;
        let mut blocks = Vec::new();
        for (n, at) in starts.iter().enumerate() {
            let nal = data[at + 3] >> 1 & 0x3F;
            if nal >= 32 {
                continue; // belongs to the picture after it
            }
            let end = starts.get(n + 1).copied().unwrap_or(data.len());
            let key = (16..24).contains(&nal);
            let ext: &[u8] = if key { &[0x81, 0, 0x0C, 25] } else { &[] };
            let length = (24 + ext.len() + end - from + 8) as u32;
            let mut b = b"DHAV".to_vec();
            b.extend([if key { 0xFD } else { 0xFC }, 0, channel, 0]);
            b.extend((blocks.len() as u32).to_le_bytes());
            b.extend(length.to_le_bytes());
            let millis = blocks.len() as u16 * 40;
            let now = Time(start.0 + i64::from(millis) / 1000);
            let ((year, month, day), (h, m, s)) = (now.date(), now.time());
            let date = (year - 2000) << 26 | month << 22 | day << 17 | h << 12 | m << 6 | s;
            b.extend((date as u32).to_le_bytes());
            b.extend(millis.to_le_bytes());
            b.extend([ext.len() as u8, 0]);
            b.extend(ext);
            b.extend(&data[from..end]);
            b.extend(b"dhav");
            b.extend(length.to_le_bytes());
            blocks.push(b);
            from = end;
        }
        blocks
    }

    async fn serve(mut s: TcpStream, state: Arc<Recorder>) {
        let challenge = Challenge {
            realm: "Login to X1".into(),
            random: "987".into(),
        };
        loop {
            let mut head = [0u8; 32];
            if s.read_exact(&mut head).await.is_err() {
                return;
            }
            let length = u32::from_le_bytes(head[4..8].try_into().unwrap());
            let mut data = vec![0; length as usize];
            s.read_exact(&mut data).await.unwrap();
            let reply = match head[0] {
                0xA0 if data.is_empty() => {
                    let text = b"Realm:Login to X1\r\nRandom:987\r\n\r\n";
                    frame(0xB0, &[(8, 1)], text)
                }
                0xA0 => {
                    state.logins.fetch_add(1, Relaxed);
                    if data[..]
                        == dvrip::login_answer(LoginForm::Y, "admin", "secret", &challenge)[32..]
                    {
                        frame(0xB0, &[(10, 2), (16, 7)], &[])
                    } else {
                        frame(0xB0, &[(8, 1)], &[])
                    }
                }
                0xA1 => frame(0xB1, &[], &[]),
                0x12 => {
                    assert_eq!(head[9], 1);
                    state.older.lock().unwrap().push((head[8], head[10]));
                    continue;
                }
                0xA5 => {
                    let mut days = [0; 96];
                    days[20] = 1;
                    frame(0xB6, &[], &days)
                }
                0xF6 => {
                    let v: Value =
                        serde_json::from_slice(data.strip_suffix(b"\n\0").unwrap()).unwrap();
                    let file = |from: i64| {
                        json!({"VideoStream": "Main", "Cluster": 1,
                            "StartTime": Time(RECORDED.0 + from).local_text(),
                            "Events": if from > 0 { json!(["VideoMotion"]) } else { json!([]) },
                            "EndTime": Time(RECORDED.0 + from + 1).local_text()})
                    };
                    let reply = match v["method"].as_str().unwrap() {
                        // Older devices may not answer, and it is not needed.
                        "global.getCurrentTime" => panic!("asked for the clock"),
                        "mediaFileFind.factory.create" => json!({"result": 5}),
                        "mediaFileFind.findNextFile" => json!({"result": true,
                            "params": {"found": 2, "infos": [file(0), file(60)]}}),
                        // Only camera 1 can be moved.
                        "ptz.factory.instance" => json!({"result": v["params"]["channel"]}),
                        "ptz.getCurrentProtocolCaps" => json!({"result": true,
                            "params": {"caps": {"Pan": true, "Tile": true}}}),
                        "ptz.getStatus" => json!({"result": true, "params": {"status":
                            {"AbsPosition": [state.position.load(Relaxed)]}}}),
                        "configManager.getConfig" => {
                            let video = json!({"Video": {"Width": 1920, "Height": 1080}});
                            let camera = json!({"MainFormat": [video]});
                            json!({"result": true, "params": {"table": [camera, camera]}})
                        }
                        "ptz.start" | "ptz.stop" => {
                            let p = &v["params"];
                            let text =
                                format!("{} {} {}{}", v["method"], p["code"], p["arg1"], p["arg2"]);
                            // Moves only with the speed in both places.
                            if p["arg1"] == p["arg2"] && !state.stuck.load(Relaxed) {
                                state.position.fetch_add(1, Relaxed);
                            }
                            state.moves.lock().unwrap().push(text.replace('"', ""));
                            json!({"result": true})
                        }
                        _ => json!({"result": true, "params": {}}),
                    };
                    let mut reply = reply;
                    reply["id"] = v["id"].clone();
                    frame(0xF6, &[], reply.to_string().as_bytes())
                }
                0xF4 => {
                    let text = String::from_utf8(data).unwrap();
                    let get = |name: &str| {
                        let line = text.lines().find(|l| l.starts_with(&format!("{name}:")));
                        line.map(|l| l[name.len() + 1..].to_owned())
                    };
                    let name = get("ParameterName").unwrap();
                    let mut connection: Option<u32> =
                        get("ConnectionID").and_then(|c| c.parse().ok());
                    if get("Method").as_deref() == Some("AddObject") {
                        connection = Some(state.connections.fetch_add(1, Relaxed) + 100);
                    }
                    let connection = connection.unwrap();
                    let id = get("TransactionID").unwrap().parse().unwrap();
                    let ok = Text::new(id, "Response", &name)
                        .line("ConnectionID", connection)
                        .line("FaultCode", "OK");
                    s.write_all(&ok.to_frame()).await.unwrap();
                    match (name.rsplit('.').next().unwrap(), get("state").as_deref()) {
                        ("AckSubChannel", _) => {
                            let channel = loop {
                                let changed = state.changed.notified();
                                if let Some(c) = state.started.lock().unwrap().get(&connection) {
                                    break *c;
                                }
                                changed.await;
                            };
                            // The recorder's playback is marked like this here.
                            let (kind, start) = match channel {
                                200 => (0xBB, RECORDED),
                                201 => (0xBB, Time(RECORDED.0 + 60)),
                                _ => (0xBC, RECORDED),
                            };
                            for block in video(channel, start) {
                                for part in block.chunks(1000) {
                                    let f = frame(kind, &[(8, channel)], part);
                                    if s.write_all(&f).await.is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                        ("General", None) => {
                            let at = get("StartTime").unwrap();
                            assert_eq!(get("channel").as_deref(), Some("2"));
                            let file = 200 + state.played.lock().unwrap().len() as u8;
                            state.played.lock().unwrap().push(at);
                            state.started.lock().unwrap().insert(connection, file);
                            state.changed.notify_waiters();
                        }
                        ("Stop", _) => {
                            state.stops.fetch_add(1, Relaxed);
                        }
                        ("General", Some("1")) => {
                            let channel = get("channel").unwrap().parse().unwrap();
                            state.streams.lock().unwrap().push(get("stream").unwrap());
                            state.started.lock().unwrap().insert(connection, channel);
                            state.changed.notify_waiters();
                        }
                        ("General", _) => {
                            state.stops.fetch_add(1, Relaxed);
                        }
                        _ => {}
                    }
                    continue;
                }
                other => panic!("unexpected frame {other:x}"),
            };
            s.write_all(&reply).await.unwrap();
        }
    }

    struct Run {
        screen: Arc<Screen>,
        recorder: Arc<Recorder>,
        events: mpsc::UnboundedReceiver<Event>,
        views: watch::Sender<View>,
        months: watch::Sender<Option<Month>>,
        clips: watch::Sender<Option<Arc<Clip>>>,
        previews: watch::Sender<Option<Preview>>,
        steers: watch::Sender<Option<Steer>>,
        away: watch::Sender<bool>,
        stop: watch::Sender<bool>,
        task: tokio::task::JoinHandle<()>,
    }

    async fn start(password: &str) -> Run {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let recorder = Arc::new(Recorder::default());
        let state = recorder.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                let state = state.clone();
                tokio::spawn(async move {
                    let cut = state.cut.notified();
                    tokio::select! {
                        () = serve(s, state.clone()) => {}
                        () = cut => {}
                    }
                });
            }
        });
        let (tx, events) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let endpoint = Endpoint::Direct {
            host: "127.0.0.1".into(),
            port,
        };
        let credentials = Credentials {
            user: "admin".into(),
            password: password.into(),
        };
        let sink = Arc::new(move |e| drop(tx.send(e)));
        let (views, view) = watch::channel(View::Live { substream: false });
        let screen = Arc::<Screen>::default();
        let (previews, preview) = watch::channel(None);
        let (months, month) = watch::channel(None);
        let (clips, clip) = watch::channel(None);
        let (steers, steer) = watch::channel(None);
        let (away, is_away) = watch::channel(false);
        let wishes = Wishes {
            view,
            month,
            clip,
            preview,
            steer,
            away: is_away,
            stop: stopped,
        };
        let task = tokio::spawn(run(endpoint, credentials, screen.clone(), wishes, sink));
        Run {
            screen,
            recorder,
            events,
            views,
            months,
            clips,
            previews,
            steers,
            away,
            stop,
            task,
        }
    }

    impl Run {
        /// Wait until both cameras have shown a picture. Returns the size of the
        /// last one.
        async fn pictures(&mut self) -> (u32, u32) {
            let mut size = (0, 0);
            let mut seen = [false; 2];
            while seen != [true; 2] {
                let event = timeout(Duration::from_secs(20), self.events.recv());
                match event.await.expect("pictures in time").unwrap() {
                    Event::Picture {
                        camera, picture, ..
                    } => {
                        assert!(picture.width > 0 && !picture.rgba.is_empty());
                        size = (picture.width, picture.height);
                        seen[camera] = true;
                    }
                    Event::Connected { cameras, route } => {
                        assert_eq!((cameras, route), (2, Route::Lan));
                    }
                    Event::Refused(_) | Event::Failed(_) => panic!("must keep running"),
                    _ => {}
                }
            }
            size
        }
    }

    #[tokio::test]
    async fn a_refused_password_is_tried_once() {
        let mut run = start("wrong").await;
        timeout(Duration::from_secs(10), run.task)
            .await
            .unwrap()
            .unwrap();
        let mut last = None;
        while let Some(e) = run.events.recv().await {
            last = Some(e);
        }
        assert!(matches!(last, Some(Event::Refused(reason)) if reason == "the password is wrong"));
        assert_eq!(run.recorder.logins.load(Relaxed), 1);
    }

    #[tokio::test]
    async fn leaving_the_app_ends_the_connection_until_the_return() {
        let mut run = start("secret").await;
        run.pictures().await;
        run.away.send(true).unwrap();
        while !matches!(run.events.recv().await, Some(Event::Away)) {}
        let count = |run: &Run| run.recorder.logins.load(Relaxed);
        sleep(Duration::from_millis(300)).await;
        assert_eq!((count(&run), run.recorder.stops.load(Relaxed)), (1, 2));
        run.away.send(false).unwrap();
        run.pictures().await;
        assert_eq!(count(&run), 2);
        // The app can also be closed while it is away.
        run.away.send(true).unwrap();
        while !matches!(run.events.recv().await, Some(Event::Away)) {}
        run.stop.send(true).unwrap();
        timeout(Duration::from_secs(5), run.task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.recorder.logins.load(Relaxed), 2);
    }

    #[tokio::test]
    async fn a_new_password_is_tried_once_even_when_the_user_leaves() {
        let mut run = start("wrong").await;
        run.away.send(true).unwrap();
        timeout(Duration::from_secs(10), &mut run.task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.recorder.logins.load(Relaxed), 1);
    }

    #[tokio::test]
    async fn shows_cameras_reconnects_and_stops_cleanly() {
        let mut run = start("secret").await;
        run.pictures().await;
        run.recorder.cut.notify_waiters();
        while !matches!(run.events.recv().await, Some(Event::Retrying(5))) {}
        // Pictures that were already waiting may still arrive before this.
        while !matches!(run.events.recv().await, Some(Event::Connected { .. })) {}
        run.pictures().await;
        assert_eq!(run.recorder.logins.load(Relaxed), 2);
        run.stop.send(true).unwrap();
        timeout(Duration::from_secs(4), run.task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.recorder.stops.load(Relaxed), 2, "one for each camera");
    }

    #[tokio::test]
    async fn a_moving_camera_is_stopped_when_the_connection_ends() {
        let mut run = start("secret").await;
        let ptz = loop {
            if let Some(Event::Movable { ptz, .. }) = run.events.recv().await {
                break ptz;
            }
        };
        assert_eq!((ptz.channel, ptz.pan, ptz.zoom), (1, true, false));
        sleep(Duration::from_millis(100)).await;
        let turn = |motion| {
            Some(Steer::Move {
                camera: 1,
                motion,
                speed: 4,
            })
        };
        let moves = |run: &Run| run.recorder.moves.lock().unwrap().join(", ");
        // The first form is ignored by the camera, so another one follows.
        for (wish, count) in [(turn(Motion::Left), 3), (None, 4), (turn(Motion::Up), 5)] {
            run.steers.send(wish).unwrap();
            while run.recorder.moves.lock().unwrap().len() < count {
                sleep(Duration::from_millis(10)).await;
            }
        }
        run.stop.send(true).unwrap();
        timeout(Duration::from_secs(4), &mut run.task)
            .await
            .unwrap()
            .unwrap();
        let expected = "ptz.start Left 04, ptz.stop Left 04, ptz.start Left 44, ptz.stop Left 44, \
                        ptz.start Up 44, ptz.stop Up 44";
        assert_eq!(moves(&run), expected);
    }

    #[tokio::test]
    async fn a_camera_that_ignores_everything_gets_the_older_command() {
        let mut run = start("secret").await;
        run.recorder.stuck.store(true, Relaxed);
        while !matches!(run.events.recv().await, Some(Event::Movable { .. })) {}
        sleep(Duration::from_millis(100)).await;
        let turn = Some(Steer::Move {
            camera: 1,
            motion: Motion::Right,
            speed: 4,
        });
        run.steers.send(turn).unwrap();
        let told = async {
            loop {
                if let Some(Event::Still { camera, older }) = run.events.recv().await {
                    break (camera, older);
                }
            }
        };
        let told = timeout(Duration::from_secs(10), told).await.unwrap();
        assert_eq!(told, (1, true));
        assert_eq!(run.recorder.moves.lock().unwrap().len(), 6);
        assert!(run.recorder.older.lock().unwrap().is_empty(), "not unasked");

        run.steers.send(None).unwrap();
        run.screen.set_older_moves(0b10);
        sleep(Duration::from_millis(50)).await;
        run.steers.send(turn).unwrap();
        sleep(Duration::from_millis(500)).await;
        run.steers.send(None).unwrap();
        sleep(Duration::from_millis(100)).await;
        let sent = run.recorder.older.lock().unwrap().clone();
        let starts = sent.iter().take_while(|s| **s == (0, 3)).count();
        assert!((3..=5).contains(&starts), "{sent:?}");
        assert_eq!(sent[starts..], [(1, 3), (1, 3)]);
        assert_eq!(run.recorder.moves.lock().unwrap().len(), 6);
    }

    #[tokio::test]
    async fn saves_a_clip_across_recordings() {
        let mut run = start("secret").await;
        run.pictures().await;
        let folder = std::env::temp_dir().join("ef-dahua-test-clip");
        let _ = std::fs::remove_dir_all(&folder); // from an earlier failure
        let clip = Clip {
            cameras: Cameras::one(1),
            from: RECORDED,
            to: Time(RECORDED.0 + 61),
            folder: folder.clone(),
            device: "Home".into(),
        };
        run.clips.send(Some(Arc::new(clip))).unwrap();
        let wait = async {
            loop {
                if let Some(Event::Saved { files, problems }) = run.events.recv().await {
                    break (files, problems);
                }
            }
        };
        let (files, problems) = timeout(Duration::from_secs(20), wait).await.unwrap();
        assert_eq!(problems, Vec::<String>::new());
        let path = folder.join("Home Camera 2 2026-12-21 10.00.00.mp4");
        assert_eq!(files, std::slice::from_ref(&path));
        // Both recordings, so more than the one test pattern.
        let pattern = include_bytes!("../../dh-media/tests/data/synthetic.h265").len();
        assert!(std::fs::metadata(&path).unwrap().len() as usize > pattern * 3 / 2);
        assert_eq!(run.recorder.played.lock().unwrap().len(), 2);
        assert_eq!(run.recorder.stops.load(Relaxed), 2, "live view goes on");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn pauses_steps_and_previews() {
        let mut run = start("secret").await;
        run.pictures().await;
        let at = Preview {
            camera: 1,
            at: RECORDED,
        };
        run.previews.send(Some(at)).unwrap();
        while !matches!(run.events.recv().await, Some(Event::Preview { at: a, picture }) if a == at && picture.width > 0)
        {
        }
        run.recorder.played.lock().unwrap().clear();
        run.views
            .send(View::Play {
                cameras: Cameras::one(1),
                at: RECORDED,
                speed: Speed::NORMAL,
            })
            .unwrap();
        while !matches!(run.events.recv().await, Some(Event::Position(_))) {}
        while !matches!(run.events.recv().await, Some(Event::Picture { .. })) {}
        run.views.send(View::Paused).unwrap();
        // The exact picture is shown again, then the one before and after.
        let mut times = Vec::new();
        for number in 0..3 {
            let wait = async {
                let mut time = None;
                loop {
                    match run.events.recv().await.unwrap() {
                        Event::Position(t) => time = Some(t),
                        Event::Picture { .. } if time.is_some_and(|t| times.last() != Some(&t)) => {
                            break time.unwrap();
                        }
                        _ => {}
                    }
                }
            };
            times.push(timeout(Duration::from_secs(10), wait).await.unwrap());
            if number == 0 {
                sleep(Duration::from_millis(500)).await;
                while let Ok(e) = run.events.try_recv() {
                    if let Event::Position(t) = e {
                        times[0] = t;
                    }
                }
            }
            let forward = number == 0;
            run.views.send(View::Step { forward, number }).unwrap();
        }
        assert_eq!(times[2], times[0]);
        let step = times[1] - times[0];
        // The next picture may be the first of the second recording.
        assert!(step == 40 || step > 50_000, "{times:?}");
    }

    #[test]
    fn a_hidden_camera_comes_back_without_a_key_frame() {
        let screen = Screen {
            saves_work: true,
            ..Screen::default()
        };
        let (tell, told) = std::sync::mpsc::channel();
        let sink: Arc<dyn Sink> = Arc::new(move |e| {
            if let Event::Picture { .. } = e {
                let _ = tell.send(());
            }
        });
        let mut reader = DhavReader::new();
        let mut data = BytesMut::from(&video(0, Time(0)).concat()[..]);
        let frames: Vec<Frame> = std::iter::from_fn(|| reader.read(&mut data)).collect();
        let is_key = |f: &Frame| f.kind == FrameKind::VideoKey;
        let next = frames.iter().skip(1).position(is_key).unwrap() + 1;
        assert!(is_key(&frames[0]) && next >= 6, "{next}");
        let (hidden, shown) = frames[..next].split_at(2);
        let (tx, rx) = mpsc::channel(20);
        std::thread::scope(|threads| {
            screen.set(0, (0, 0));
            threads.spawn(|| decode(0, false, &screen, &sink, rx));
            hidden
                .iter()
                .for_each(|f| tx.blocking_send(f.clone()).unwrap());
            let quiet = told.recv_timeout(Duration::from_millis(300));
            assert!(quiet.is_err());
            screen.set(0, (320, 240));
            for f in shown {
                std::thread::sleep(Duration::from_millis(20));
                tx.blocking_send(f.clone()).unwrap();
            }
            drop(tx);
            told.recv_timeout(Duration::from_secs(10)).unwrap();
        });
    }

    #[tokio::test]
    async fn plays_recordings_one_after_another() {
        let mut run = start("secret").await;
        run.pictures().await;
        let day = RECORDED.day_start();
        run.views
            .send(View::Day {
                cameras: Cameras::one(1),
                day,
            })
            .unwrap();
        let found = loop {
            if let Some(Event::Day { recordings, .. }) = run.events.recv().await {
                break recordings.unwrap();
            }
        };
        assert_eq!(run.recorder.stops.load(Relaxed), 2, "live view has stopped");
        assert_eq!(found[1].start, Time(RECORDED.0 + 60));
        assert_eq!(found[1].end, Time(RECORDED.0 + 61));
        assert_eq!(
            [found[0].cause, found[1].cause],
            [None, Some(Cause::Movement)]
        );

        // Start in the gap after nothing: the first file begins a bit later.
        let at = Time(RECORDED.0 - 30);
        run.views
            .send(View::Play {
                cameras: Cameras::one(1),
                at,
                speed: Speed::NORMAL,
            })
            .unwrap();
        // Opening the calendar does not disturb it.
        let month = Month {
            cameras: Cameras(0b11),
            year: 2026,
            month: 12,
        };
        run.months.send(Some(month)).unwrap();
        let mut recorded = None;
        let (mut pictures, mut positions, mut notes) = (0, Vec::new(), Vec::new());
        loop {
            match timeout(Duration::from_secs(10), run.events.recv()).await {
                Ok(Some(Event::Picture { camera, .. })) => {
                    assert_eq!(camera, 1);
                    pictures += 1;
                }
                Ok(Some(Event::Position(t))) => positions.push(t / 1000 - RECORDED.0),
                Ok(Some(Event::Note { text, .. })) => notes.push(text),
                Ok(Some(Event::PlaybackEnded)) => break,
                Ok(Some(Event::Month { month: m, days })) => recorded = Some((m, days)),
                Ok(Some(_)) => {}
                other => panic!("playback stalled: {}", other.is_ok()),
            }
        }
        assert!(pictures > 2);
        assert_eq!(recorded, Some((month, 1 << 20)));
        positions.dedup();
        assert!(
            positions.starts_with(&[0]) && positions.contains(&60),
            "{positions:?}"
        );
        assert_eq!(notes.last().unwrap(), "End of this day's recordings");
        let played = run.recorder.played.lock().unwrap().clone();
        assert_eq!(played, ["2026&12&21&10&0&0", "2026&12&21&10&1&0"]);
        assert_eq!(run.recorder.stops.load(Relaxed), 4);

        // Back to live view, over the same login.
        run.views.send(View::Live { substream: true }).unwrap();
        let size = run.pictures().await;
        // In the shape of the main stream, although the video is 4:3.
        assert_eq!(size, (427, 240));
        assert_eq!(run.recorder.logins.load(Relaxed), 1);
        let streams = run.recorder.streams.lock().unwrap().join("");
        assert_eq!(streams, "0011", "main streams, then substreams");
    }
}
