//! The app itself, for every system. `main.rs` starts it on computers, and the
//! crate `dh-android` on Android.

mod clip;
mod engine;
mod focus;
#[cfg(target_os = "android")]
mod hardware;
#[cfg(not(target_os = "android"))]
#[path = "no_hardware.rs"]
mod hardware;
mod layout;
mod player;
mod speaker;
mod steer;
pub mod system;
mod updates;
mod web;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clip::Clip;
use dh_client::{Cause, Credentials, Endpoint, Mark, Motion, Time};
use dh_media::decode::Picture;
use dh_store::{password, Address, Profile, Store};
use dh_transport::DEFAULT_SERVICE_PORT;
use engine::{Event, Found, Month, Preview, Route, Screen, State, View, Wishes};
use layout::{arrange, neighbour, scroll, Direction, Layout, Place, DIRECTIONS, LAYOUTS};
use player::{Cameras, Speed, DAY};
use slint::{
    ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer,
    TimerMode, VecModel,
};
use steer::Steer;
use system::{android, open};
use tokio::runtime::Runtime;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Generated from the files in `ui`.
#[allow(clippy::all)]
mod ui {
    slint::include_modules!();
}
use ui::{
    Camera, Cell as FreeCell, Day, DeviceRow, Dialog, Form as FormFactor, Link, MainWindow, Remote,
    Span, Theme, TileState, Web,
};

/// What to do at the start, besides showing the window.
#[derive(Default)]
pub struct Start {
    /// Play recordings in the device's own format instead, one per tile.
    pub files: Vec<PathBuf>,
    /// Connect to a simulated recorder at this port of this computer, with this
    /// password.
    pub simulator: Option<(u16, String)>,
    /// Look for new versions at this address instead of GitHub.
    pub update_server: Option<String>,
}

/// The six weeks shown for a month, each starting on Monday.
fn month_days((year, month): (i64, i64), recorded: u32, selected: Time, today: Time) -> Vec<Day> {
    let first = Time::new(year, month, 1, 0);
    // 1 January 1970 was a Thursday.
    let before = (first.0.div_euclid(DAY) + 3).rem_euclid(7);
    (0..42)
        .map(|field| {
            let day = Time(first.0 + (field - before) * DAY);
            let (_, m, number) = day.date();
            if m != month {
                return Day::default();
            }
            Day {
                number: number as i32,
                recorded: recorded & (1 << (number - 1)) != 0,
                selected: day == selected,
                today: day == today,
            }
        })
        .collect()
}

/// State of the recordings screen. Times are the device's local time.
#[derive(Clone, Copy)]
struct Playback {
    /// Shown instead of live view.
    on: bool,
    cameras: Cameras,
    speed: Speed,
    /// Midnight at the start of the day.
    day: Time,
    /// What is or was being shown, in milliseconds.
    position: Option<i64>,
    playing: bool,
}

impl Playback {
    fn new() -> Self {
        Self {
            on: false,
            cameras: Cameras::one(0),
            speed: Speed::NORMAL,
            day: player::computer_now().day_start(),
            position: None,
            playing: false,
        }
    }
}

/// The running connection.
struct Running {
    /// Empty when playing files.
    profile: String,
    views: watch::Sender<View>,
    months: watch::Sender<Option<Month>>,
    clips: watch::Sender<Option<Arc<Clip>>>,
    previews: watch::Sender<Option<Preview>>,
    steers: watch::Sender<Option<Steer>>,
    away: watch::Sender<bool>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

/// What the user has chosen about the grid.
#[derive(Clone, Copy)]
struct Grid {
    /// Index into [`LAYOUTS`].
    layout: usize,
    selected: usize,
    /// The selected camera alone, for the moment.
    expanded: bool,
}

struct App {
    window: MainWindow,
    runtime: Runtime,
    store: RefCell<Store>,
    cameras: Rc<VecModel<Camera>>,
    /// Apart from the cameras, because they change all the time.
    pictures: Rc<VecModel<Image>>,
    #[cfg(target_os = "android")]
    painter: hardware::Painter,
    running: RefCell<Option<Running>>,
    /// Counts connections, so that late events of an old one are ignored.
    generation: Cell<u64>,
    screen: RefCell<Arc<Screen>>,
    grid: Cell<Grid>,
    /// Size of the part of the window with the cameras, in logical pixels.
    area: Cell<(f32, f32)>,
    /// How much the user has enlarged each picture.
    zooms: RefCell<Vec<f32>>,
    audible: Cell<Option<usize>>,
    /// When something is tried again: a camera, or the connection itself.
    retries: RefCell<HashMap<Option<usize>, Instant>>,
    /// The profile a dialog is about.
    subject: RefCell<String>,
    /// Whether the password dialog is for the web page of the device.
    asking_for_web: Cell<bool>,
    /// The web pages of devices, by profile.
    pages: RefCell<HashMap<String, web::Page>>,
    page_count: Cell<u64>,
    /// A password to keep, unless the device says that it is wrong.
    unproven: RefCell<Option<(String, String)>>,
    playback: Cell<Playback>,
    /// Makes each step to another picture a new one.
    steps: Cell<u32>,
    /// Recordings of the chosen day, by camera.
    recordings: RefCell<BTreeMap<u8, Result<Vec<Span>, String>>>,
    /// What happened on that day.
    marks: RefCell<Vec<Mark>>,
    updates: updates::Updates,
    /// Whether live view uses the substream.
    substream: Cell<bool>,
    /// The cameras that move only with the older command, as bits.
    older_moves: Cell<u32>,
    /// The camera that has ignored the usual commands, and all that the user was
    /// asked about.
    still: Cell<(usize, u32)>,
    /// Numbers of the positions saved in each camera.
    presets: RefCell<HashMap<usize, Vec<u32>>>,
    /// Pictures shown above the timeline, and the one wanted now.
    previews: RefCell<HashMap<Preview, Image>>,
    pointed: Cell<Option<Preview>>,
    preview_delay: Timer,
    /// Year and month shown in the calendar, and its days with recordings.
    calendar: Cell<(i64, i64, Option<u32>)>,
    saving: Cell<bool>,
    /// Where the last clip was saved.
    clip_folder: RefCell<PathBuf>,
    /// What to open to show what was saved last.
    saved: RefCell<OsString>,
    /// Whether the screen is kept on. Only on Android.
    awake: Cell<bool>,
    notice_delay: Timer,
}

/// In the order of the window.
const MOTIONS: [Motion; 12] = [
    Motion::Up,
    Motion::Down,
    Motion::Left,
    Motion::Right,
    Motion::LeftUp,
    Motion::RightUp,
    Motion::LeftDown,
    Motion::RightDown,
    Motion::ZoomIn,
    Motion::ZoomOut,
    Motion::FocusNear,
    Motion::FocusFar,
];

/// The window's number for a cause. Above 0 means that something happened.
fn cause_number(cause: Option<Cause>) -> i32 {
    match cause {
        None => 0,
        Some(Cause::Movement) => 1,
        Some(Cause::Vehicle) => 2,
        Some(Cause::Person) => 3,
    }
}

/// Events so close together look like one.
const SAME_EVENT: i64 = 5;

/// Join events of the same kind that follow each other closely.
fn join_marks(mut marks: Vec<Mark>) -> Vec<Mark> {
    marks.sort_by_key(|m| (m.channel, m.cause, m.start));
    marks.dedup_by(|next, last| {
        let same = (next.channel, next.cause) == (last.channel, last.cause)
            && next.start.0 - last.end.0 <= SAME_EVENT;
        if same {
            last.end = last.end.max(next.end);
        }
        same
    });
    // The more important ones are drawn last.
    marks.sort_by_key(|m| m.cause);
    marks
}

const SPEEDS: [(&str, Speed); 5] = [
    ("½×", Speed { halves: 1 }),
    ("1×", Speed::NORMAL),
    ("2×", Speed { halves: 4 }),
    ("4×", Speed { halves: 8 }),
    ("8×", Speed { halves: 16 }),
];

thread_local! {
    // It is const already, but Clippy does not see that on Android.
    #[allow(clippy::missing_const_for_thread_local)]
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// Run something on the UI thread.
fn on_ui(f: impl FnOnce(&App) + Send + 'static) {
    // This fails only when the application is closing.
    let _ = slint::invoke_from_event_loop(move || {
        let app = APP.with(|a| a.borrow().clone());
        if let Some(app) = app {
            f(&app);
        }
    });
}

type Pixels = SharedPixelBuffer<Rgba8Pixel>;
type Slot = Arc<Mutex<Option<Pixels>>>;

fn pixels(p: &Picture) -> Pixels {
    SharedPixelBuffer::clone_from_slice(&p.rgba, p.width, p.height)
}

fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

impl App {
    fn profile(&self, id: &str) -> Option<Profile> {
        let store = self.store.borrow();
        store.profiles().iter().find(|p| p.id == id).cloned()
    }

    fn active(&self) -> String {
        let running = self.running.borrow();
        running
            .as_ref()
            .map(|r| r.profile.clone())
            .unwrap_or_default()
    }

    fn show_devices(&self) {
        let active = self.active();
        let pages = self.pages.borrow();
        let mut rows: Vec<DeviceRow> = self
            .store
            .borrow()
            .profiles()
            .iter()
            .map(|p| DeviceRow {
                id: p.id.as_str().into(),
                name: p.name.as_str().into(),
                detail: summary(p).into(),
                active: p.id == active,
                saved: true,
                web: match pages.get(&p.id) {
                    None => Web::Closed,
                    Some(page) if page.is_open() => Web::Open,
                    Some(_) => Web::Opening,
                },
            })
            .collect();
        if active.is_empty() && self.running.borrow().is_some() {
            rows.push(DeviceRow {
                name: "This computer".into(),
                detail: "Not a saved device".into(),
                active: true,
                ..DeviceRow::default()
            });
        }
        self.window.set_devices(list(rows));
    }

    /// Start with some cameras afresh.
    fn show_cameras(&self, count: usize) {
        let mut grid = self.grid.get();
        (grid.selected, grid.expanded) = (0, false);
        self.grid.set(grid);
        self.zooms.replace(vec![1.0; count]);
        self.listen(None);
        self.retries.borrow_mut().retain(|k, _| k.is_none());
        self.pictures.set_vec(vec![Image::default(); count]);
        let old: Vec<Camera> = self.cameras.iter().collect();
        let same = old.len() == count;
        let camera = |n: usize| Camera {
            title: format!("Camera {n}").into(),
            number: format!("{n:02}").into(),
            state: TileState::Loading,
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            stats: "".into(),
            note: "".into(),
            sound: false,
            ..old.get(n - 1).filter(|_| same).cloned().unwrap_or_default()
        };
        self.cameras
            .set_vec((1..=count).map(camera).collect::<Vec<_>>());
        self.arrange();
    }

    /// Put the cameras of the present view in their places.
    fn arrange(&self) {
        let (grid, p) = (self.grid.get(), self.playback.get());
        let count = self.cameras.row_count();
        let included = |c: usize| !p.on || u8::try_from(c).is_ok_and(|c| p.cameras.has(c));
        let present = self.present();
        let lane = present.iter().position(|c| *c == grid.selected);
        self.window.set_selected_lane(lane.unwrap_or(0) as i32);
        let layout = if grid.expanded {
            Layout::Grid(1)
        } else {
            LAYOUTS[grid.layout]
        };
        let (width, height) = self.area.get();
        let upright = self.window.get_upright() && !grid.expanded && width > 0.0;
        let (places, free, all) = if upright {
            let (places, all) = scroll(layout, &present, width < 600.0, height / width);
            (places, Vec::new(), all)
        } else {
            let (places, free) = arrange(layout, &present, grid.selected);
            (places, free, 1.0)
        };
        self.window.set_content(all);
        let scale = self.window.window().scale_factor();
        for i in 0..count {
            let place = places.iter().find(|(c, _)| *c == i).map(|p| p.1);
            self.change_camera(i, |c| {
                c.included = included(i);
                c.shown = place.is_some();
                c.selected = grid.selected == i && places.len() > 1;
                if let Some(p) = place {
                    (c.x, c.y, c.width, c.height) = (p.x, p.y, p.width, p.height);
                }
            });
            // The decoders make the pictures as large as they are shown.
            let zoom = self.zooms.borrow().get(i).copied().unwrap_or(1.0) * scale;
            let size = place.map_or((0, 0), |p| {
                let size = |part: f32, whole: f32| (part * whole * zoom).ceil() as u32;
                (size(p.width, width), size(p.height, height))
            });
            self.screen.borrow().set(i, size);
        }
        let free = free.iter().filter(|_| count > 0).map(|p| FreeCell {
            x: p.x,
            y: p.y,
            width: p.width,
            height: p.height,
        });
        self.window.set_free_cells(list(free.collect()));
        self.window.set_grid(grid.layout as i32);
        self.window.set_expanded(grid.expanded);
        let title = |c: &usize| self.cameras.row_data(*c).map(|c| c.title);
        self.window
            .set_lanes(list(present.iter().filter_map(title).collect()));
    }

    fn choose_grid(&self, layout: i32) {
        let mut grid = self.grid.get();
        if let Some(layout) = usize::try_from(layout).ok().filter(|l| *l < LAYOUTS.len()) {
            (grid.layout, grid.expanded) = (layout, false);
            self.grid.set(grid);
            self.arrange();
        }
    }

    fn select(&self, camera: usize) {
        let mut grid = self.grid.get();
        grid.selected = camera;
        self.grid.set(grid);
        self.arrange();
    }

    /// The cameras that take part in the present view.
    fn present(&self) -> Vec<usize> {
        let p = self.playback.get();
        let included = |c: &usize| !p.on || u8::try_from(*c).is_ok_and(|c| p.cameras.has(c));
        (0..self.cameras.row_count()).filter(included).collect()
    }

    /// Select the camera that an arrow of a remote control leads to. False when
    /// there is none.
    fn select_neighbour(&self, to: Direction) -> bool {
        let grid = self.grid.get();
        let shown: Vec<(usize, Place)> = (0..self.cameras.row_count())
            .filter_map(|i| Some((i, self.cameras.row_data(i)?)))
            .filter(|(_, c)| c.shown)
            .map(|(i, c)| {
                let place = Place {
                    x: c.x,
                    y: c.y,
                    width: c.width,
                    height: c.height,
                };
                (i, place)
            })
            .collect();
        let places: Vec<Place> = shown.iter().map(|s| s.1).collect();
        let next = match (LAYOUTS[grid.layout], to) {
            // The selected one is always the large one, so that the arrows cannot
            // lead to all of the small ones.
            (Layout::Focus(_), _) => None,
            _ => shown
                .iter()
                .position(|s| s.0 == grid.selected)
                .and_then(|from| neighbour(&places, from, to))
                .map(|i| shown[i].0),
        };
        let present = self.present();
        let next = next.or_else(|| match (LAYOUTS[grid.layout], to) {
            (Layout::Focus(_), Direction::Right) => {
                present.iter().copied().find(|c| *c > grid.selected)
            }
            (Layout::Focus(_), Direction::Left) => {
                present.iter().copied().rfind(|c| *c < grid.selected)
            }
            // Another page of the grid.
            (_, Direction::Right) => {
                let last = shown.last()?.0;
                present.iter().copied().find(|c| *c > last)
            }
            (_, Direction::Left) => {
                let first = shown.first()?.0;
                present.iter().copied().rfind(|c| *c < first)
            }
            _ => None,
        });
        if let Some(next) = next {
            self.select(next);
        }
        next.is_some()
    }

    /// Show a camera alone, or go back to the grid. Below 0 means the selected
    /// one.
    fn expand(&self, camera: i32) {
        let mut grid = self.grid.get();
        grid.expanded = !grid.expanded && self.cameras.row_count() > 0;
        grid.selected = usize::try_from(camera).unwrap_or(grid.selected);
        self.grid.set(grid);
        self.arrange();
    }

    fn leave(&self) {
        if self.grid.get().expanded {
            self.expand(-1);
        }
    }

    /// A camera in the sidebar was clicked.
    fn camera_clicked(&self, camera: usize) {
        let p = self.playback.get();
        if p.on {
            self.choose_cameras(Cameras(p.cameras.0 ^ (1 << camera)));
        } else {
            self.select(camera);
        }
    }

    fn steer(&self, wish: Option<Steer>) {
        if let Some(running) = &*self.running.borrow() {
            let _ = running.steers.send(wish);
        }
    }

    fn stop_moving(&self, camera: usize) {
        let moves = |wish: &Option<Steer>| matches!(wish, Some(Steer::Move { camera: c, .. }) if usize::from(*c) == camera);
        if let Some(running) = &*self.running.borrow() {
            running.steers.send_if_modified(|wish| {
                let stop = moves(wish);
                if stop {
                    *wish = None;
                }
                stop
            });
        }
    }

    fn move_camera(&self, camera: i32, motion: i32, speed: i32) {
        let motion = usize::try_from(motion).ok().and_then(|m| MOTIONS.get(m));
        self.steer(motion.map(|motion| Steer::Move {
            camera: camera as u8,
            motion: *motion,
            speed: speed as u8,
        }));
    }

    /// Offer the older command, but only once: the camera may just be at the end
    /// of its range.
    fn camera_is_still(&self, camera: usize, older: bool) {
        let bit = 1 << camera;
        let (_, asked) = self.still.get();
        if older && asked & bit == 0 && self.window.get_dialog() == Dialog::None {
            self.still.set((camera, asked | bit));
            self.window
                .set_dialog_device(format!("Camera {}", camera + 1).into());
            self.window.set_dialog(Dialog::Older);
        } else {
            let text = format!("Camera {} did not report any movement", camera + 1);
            self.show_notice(&text, None);
        }
    }

    fn use_older_moves(&self) {
        self.window.set_dialog(Dialog::None);
        let cameras = self.older_moves.get() | 1 << self.still.get().0;
        self.older_moves.set(cameras);
        self.screen.borrow().set_older_moves(cameras);
        self.show_notice("Now hold a direction again", None);
        if let Some(mut profile) = self.profile(&self.active()) {
            profile.older_moves = cameras;
            self.save_choice(profile);
        }
    }

    fn save_choice(&self, profile: Profile) {
        if let Err(e) = self.store.borrow_mut().save(profile) {
            let text = format!("Your choice was not saved. {e}");
            self.window.set_warning(text.into());
        }
    }

    fn go_to_preset(&self, camera: i32, preset: i32) {
        let presets = self.presets.borrow();
        let list = presets.get(&(camera as usize));
        if let Some(index) = list.and_then(|l| l.get(preset as usize)) {
            self.steps.set(self.steps.get() + 1);
            self.steer(Some(Steer::Preset {
                camera: camera as u8,
                index: *index,
                number: self.steps.get(),
            }));
        }
    }

    /// Hear one camera, or none.
    fn listen(&self, camera: Option<usize>) {
        self.audible.set(camera);
        self.screen.borrow().listen(camera);
        self.window.set_audible(camera.map_or(-1, |c| c as i32));
    }

    fn toggle_sound(&self, camera: i32) {
        let camera = usize::try_from(camera).unwrap_or(self.grid.get().selected);
        let has_sound = self.cameras.row_data(camera).is_some_and(|c| c.sound);
        if self.audible.get() == Some(camera) {
            self.listen(None);
        } else if has_sound {
            self.listen(Some(camera));
        } else if self.cameras.row_count() > 0 {
            self.show_notice("This camera sends no sound", None);
        }
    }

    fn snapshot(&self, camera: i32) {
        let camera = usize::try_from(camera).unwrap_or(self.grid.get().selected);
        let picture = self.pictures.row_data(camera);
        if picture.is_none_or(|p| p.size().width == 0) {
            return;
        }
        self.screen.borrow().want_full(camera);
        let p = self.playback.get();
        if p.on && !p.playing {
            self.view(View::Paused); // it shows its pictures again
        }
    }

    /// Save a picture in full size.
    fn save_snapshot(&self, camera: usize, pixels: Pixels) {
        let p = self.playback.get();
        let time = match p.position {
            Some(t) if p.on => Time(t.div_euclid(1000)),
            _ => player::computer_now(),
        };
        let name = clip::file_name(&self.device_name(), camera as u8, time);
        self.runtime.spawn_blocking(move || {
            let folder = dh_store::pictures_folder();
            let save = || -> anyhow::Result<_> {
                std::fs::create_dir_all(&folder)?;
                let path = clip::free_name(&folder, &name, "png");
                let (width, height) = (pixels.width(), pixels.height());
                let kind = image::ExtendedColorType::Rgba8;
                image::save_buffer(&path, pixels.as_bytes(), width, height, kind)?;
                let shown = system::publish(&path).map_err(anyhow::Error::msg)?;
                Ok((path, shown))
            };
            let saved = save();
            on_ui(move |app| match saved {
                Ok((path, shown)) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    app.show_notice(&format!("Saved {name}"), shown.as_deref());
                }
                Err(e) => app.show_notice(&format!("The snapshot was not saved: {e}"), None),
            });
        });
    }

    fn device_name(&self) -> String {
        self.profile(&self.active())
            .map(|p| p.name)
            .unwrap_or_default()
    }

    /// End the current connection. The returned task finishes soon after.
    fn stop(&self) -> Option<JoinHandle<()>> {
        self.generation.set(self.generation.get() + 1);
        let running = self.running.borrow_mut().take()?;
        let _ = running.stop.send(true);
        self.window.set_recordings_available(false);
        if matches!(self.window.get_dialog(), Dialog::Calendar | Dialog::Clip) {
            self.window.set_dialog(Dialog::None);
        }
        if self.saving.take() {
            self.show_notice("", None);
        }
        self.previews.borrow_mut().clear();
        self.point(None);
        self.retries.borrow_mut().clear();
        self.playback.set(Playback::new());
        self.show_cameras(0);
        self.show_playback();
        self.window.set_link(Link::None);
        self.window.set_status("".into());
        self.show_devices();
        Some(running.task)
    }

    /// A sink that delivers one connection's events to this thread.
    fn sink(&self) -> Arc<dyn engine::Sink> {
        let generation = self.generation.get();
        let slots: Vec<Slot> = (0..16).map(|_| Slot::default()).collect();
        let deliver = move |f: Box<dyn FnOnce(&App) + Send>| {
            on_ui(move |app| {
                if app.generation.get() == generation {
                    f(app);
                }
            });
        };
        Arc::new(move |event: Event| match event {
            Event::Picture {
                camera,
                picture,
                full,
            } => {
                // Prepared here, so that the window's thread only shows it.
                let pixels = pixels(&picture);
                if full {
                    let pixels = pixels.clone();
                    deliver(Box::new(move |app| app.save_snapshot(camera, pixels)));
                }
                // Keep only the newest picture if that thread is busy.
                let Some(slot) = slots.get(camera).cloned() else {
                    return;
                };
                let previous = slot.lock().expect("slot lock").replace(pixels);
                if previous.is_none() {
                    // Taken in any case, or later ones would never arrive.
                    on_ui(move |app| {
                        let pixels = slot.lock().expect("slot lock").take();
                        if let Some(p) = pixels.filter(|_| app.generation.get() == generation) {
                            app.show_picture(camera, Image::from_rgba8(p));
                        }
                    });
                }
            }
            Event::Preview { at, picture } => {
                let pixels = pixels(&picture);
                deliver(Box::new(move |app| {
                    app.add_preview(at, Image::from_rgba8(pixels))
                }));
            }
            event => deliver(Box::new(move |app| app.event(event))),
        })
    }

    fn show_picture(&self, camera: usize, picture: Image) {
        let old = self.pictures.row_data(camera);
        let cleared = old.is_none_or(|p| p.size().width == 0);
        let state = self.cameras.row_data(camera).map(|c| c.state);
        // The last pictures of a view that has ended may come after it was cleared.
        if !cleared || state.is_some_and(|s| s != TileState::Idle) {
            self.pictures.set_row_data(camera, picture);
        }
    }

    fn change_camera(&self, camera: usize, change: impl FnOnce(&mut Camera)) {
        if let Some(old) = self.cameras.row_data(camera) {
            let mut new = old.clone();
            change(&mut new);
            if new != old {
                self.cameras.set_row_data(camera, new);
            }
        }
    }

    fn show_state(&self, camera: usize, state: State, text: &str) {
        let mut retries = self.retries.borrow_mut();
        retries.remove(&Some(camera));
        if state != State::Playing {
            // The controls have disappeared, perhaps while being held.
            self.stop_moving(camera);
        }
        let state = match state {
            State::Playing => TileState::Playing,
            State::Loading => TileState::Loading,
            State::NoSignal => TileState::NoSignal,
            State::Idle => TileState::Idle,
            State::Problem => TileState::Problem,
            State::Retry(seconds) => {
                let at = Instant::now() + Duration::from_secs(seconds);
                retries.insert(Some(camera), at);
                TileState::Retry
            }
        };
        self.change_camera(camera, |c| {
            c.state = state;
            c.note = text.into();
        });
        drop(retries);
        self.count_down();
    }

    /// Say how long it takes until something is tried again.
    fn count_down(&self) {
        for (what, at) in &*self.retries.borrow() {
            let left = at.saturating_duration_since(Instant::now());
            let text = match left.as_secs_f32().ceil() as u64 {
                0 => "now".into(),
                n => format!("in {n} s"),
            };
            match what {
                Some(camera) => self.change_camera(*camera, |c| c.note = text.into()),
                None => self
                    .window
                    .set_status(format!("Connection lost. Trying again {text}").into()),
            }
        }
    }

    fn all_cameras(&self, state: State, text: &str) {
        for i in 0..self.cameras.row_count() {
            self.show_state(i, state, text);
        }
    }

    fn event(&self, event: Event) {
        match event {
            Event::Status(text) => {
                self.retries.borrow_mut().remove(&None);
                let lost = self.window.get_link() == Link::Lost;
                self.window
                    .set_link(if lost { Link::Lost } else { Link::Connecting });
                self.window.set_status(text.into());
                self.all_cameras(State::Loading, "");
            }
            Event::Retrying(seconds) => {
                self.window.set_link(Link::Lost);
                // The last pictures stay, marked as such.
                self.all_cameras(State::Retry(seconds), "");
                let at = Instant::now() + Duration::from_secs(seconds);
                self.retries.borrow_mut().insert(None, at);
                self.count_down();
                // After an interruption, go on where it happened.
                if self.playback.get().playing {
                    self.play();
                }
            }
            Event::Connected { cameras, route } => {
                let name = match self.device_name() {
                    name if name.is_empty() => String::new(),
                    name => format!("{name}  ·  "),
                };
                let text = match route {
                    Route::Direct => "Direct connection",
                    Route::Relay => "Through the vendor's relay",
                    Route::Lan => "Local network",
                    Route::Files => "Files",
                };
                self.window.set_status(format!("{name}{text}").into());
                self.window.set_route(text.into());
                self.remember_cameras(cameras);
                self.window.set_link(Link::Online);
                if self.cameras.row_count() != cameras {
                    self.show_cameras(cameras);
                }
                self.window.set_recordings_available(route != Route::Files);
                self.show_playback();
                let p = self.playback.get();
                if p.on && !p.playing {
                    self.rest();
                }
                self.keep_password();
            }
            Event::Note {
                camera,
                state,
                text,
            } => self.show_state(camera, state, &text),
            Event::Picture { .. } | Event::Preview { .. } => {}
            Event::Sound { camera } => self.change_camera(camera, |c| c.sound = true),
            Event::Stats {
                camera,
                size,
                fps,
                megabits,
            } => {
                let size = size.map(|(w, h)| format!("{w}×{h}  ")).unwrap_or_default();
                let text = format!("{size}{fps:>2.0} fps  {megabits:>4.1} Mbit/s");
                self.change_camera(camera, |c| c.stats = text.into());
            }
            Event::Day {
                camera,
                day,
                recordings,
            } => {
                let p = self.playback.get();
                if p.day == day {
                    self.add_recordings(camera, recordings);
                }
            }
            Event::Marks { day, marks } => {
                if self.playback.get().day == day {
                    self.marks.replace(join_marks(marks));
                    self.show_recorded();
                }
            }
            Event::Movable { ptz, presets } => {
                let camera = usize::from(ptz.channel);
                self.change_camera(camera, |c| {
                    (c.pan, c.tilt, c.zoom, c.focus) = (ptz.pan, ptz.tilt, ptz.zoom, ptz.focus);
                    let name = |p: &dh_client::Preset| match p.name.as_str() {
                        "" => format!("Position {}", p.index).into(),
                        name => name.into(),
                    };
                    c.presets = list(presets.iter().map(name).collect());
                });
                let numbers = presets.iter().map(|p| p.index).collect();
                self.presets.borrow_mut().insert(camera, numbers);
            }
            #[cfg(target_os = "android")]
            Event::Surface { camera, frames } => self.painter.attach(camera, frames),
            #[cfg(target_os = "android")]
            Event::Fresh => self.window.window().request_redraw(),
            Event::Still { camera, older } => self.camera_is_still(camera, older),
            Event::Notice(text) => self.show_notice(&text, None),
            Event::Month { month, days } => {
                let (year, m, _) = self.calendar.get();
                if (year, m) == (month.year.into(), month.month.into()) {
                    self.calendar.set((year, m, Some(days)));
                    self.show_calendar();
                }
            }
            // Something may still arrive after the user has cancelled.
            Event::Saving { camera, part } => {
                if self.saving.get() {
                    let text = format!("Saving camera {}", camera + 1);
                    self.window.set_notice(text.into());
                    self.window.set_notice_part(part);
                }
            }
            Event::Saved { files, problems } => {
                if self.saving.take() {
                    self.publish_clip(files, problems);
                }
            }
            Event::Position(time) => {
                let mut p = self.playback.get();
                if p.on {
                    p.position = Some(time);
                    self.playback.set(p);
                    self.show_position();
                }
            }
            Event::Away => {
                // Go on there after the return.
                if self.playback.get().playing {
                    self.play();
                }
            }
            Event::PlaybackEnded => {
                let mut p = self.playback.get();
                p.playing = false;
                self.playback.set(p);
                self.show_position();
            }
            Event::Refused(reason) => {
                let id = self.active();
                self.stop();
                self.unproven.take();
                let forget = id.clone();
                self.runtime
                    .spawn_blocking(move || password::forget(&forget));
                self.ask_password(&id, false, &refusal(&reason));
            }
            Event::Failed(reason) => {
                self.stop();
                // The password was not the problem, so do not ask for it again.
                self.keep_password();
                self.window
                    .set_status(format!("Could not connect: {reason}").into());
            }
        }
    }

    /// Save the password just entered, if the user wants that.
    fn keep_password(&self) {
        let Some((id, secret)) = self.unproven.take() else {
            return;
        };
        self.runtime.spawn_blocking(move || {
            if let Err(e) = password::save(&id, &secret) {
                on_ui(move |app| {
                    let text = format!("The password was not saved. {e}");
                    app.window.set_warning(text.into());
                });
            }
        });
    }

    /// Tell the engine what to show.
    fn view(&self, view: View) {
        if let Some(running) = &*self.running.borrow() {
            let _ = running.views.send(view);
        }
    }

    fn live(&self) -> View {
        let substream = self.substream.get();
        View::Live { substream }
    }

    /// Choose the stream for live view, and remember it for this device.
    fn use_substream(&self, on: bool) {
        if self.playback.get().on || self.substream.replace(on) == on {
            return;
        }
        self.window.set_substream(on);
        for i in 0..self.cameras.row_count() {
            self.change_camera(i, |c| c.stats = "".into());
        }
        self.view(self.live());
        if let Some(mut profile) = self.profile(&self.active()) {
            profile.substream = on;
            self.save_choice(profile);
        }
    }

    /// Bring the window in line with the state of the recordings screen.
    fn show_playback(&self) {
        let p = self.playback.get();
        self.window.set_recordings_mode(p.on);
        let speed = SPEEDS.iter().position(|s| s.1 == p.speed);
        self.window.set_speed(speed.unwrap_or(1) as i32);
        let (year, month, day) = p.day.date();
        // 1 January 1970 was a Thursday.
        let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]
            [p.day.0.div_euclid(DAY).rem_euclid(7) as usize];
        self.window
            .set_day_text(format!("{weekday} {year}-{month:02}-{day:02}").into());
        self.arrange();
        self.show_position();
    }

    fn show_position(&self) {
        let p = self.playback.get();
        self.window.set_playing(p.playing);
        let day = p.day.0 * 1000;
        let shown = p.position.filter(|t| (0..DAY * 1000).contains(&(t - day)));
        self.window
            .set_position(shown.map_or(-1.0, |t| (t - day) as f32 / 1000.0));
        let text = shown.map(|t| {
            let (h, m, s) = Time(t.div_euclid(1000)).time();
            let text = format!("{h:02}:{m:02}:{s:02}");
            // Steps between pictures are much shorter than a second.
            match p.playing {
                true => text,
                false => format!("{text}.{:03}", t.rem_euclid(1000)),
            }
        });
        self.window
            .set_position_text(text.unwrap_or_default().into());
    }

    /// Take in the recordings of one camera on the chosen day.
    fn add_recordings(&self, camera: u8, found: Result<Vec<Found>, String>) {
        let day = self.playback.get().day;
        let second = |t: Time| (t.0 - day.0).clamp(0, DAY) as f32;
        let spans = found.map(|r| {
            let span = |r: &Found| Span {
                start: second(r.start),
                end: second(r.end),
                lane: 0,
                cause: cause_number(r.cause),
            };
            r.iter().map(span).collect()
        });
        self.recordings.borrow_mut().insert(camera, spans);
        self.show_recorded();
    }

    fn show_recorded(&self) {
        let recordings = self.recordings.borrow();
        let (mut spans, mut searching, mut problem) = (Vec::new(), false, None);
        for (lane, camera) in self.playback.get().cameras.iter().enumerate() {
            match recordings.get(&camera) {
                None => searching = true,
                Some(Err(e)) => problem = Some(e.as_str()),
                Some(Ok(found)) => spans.extend(found.iter().cloned().map(|mut s| {
                    s.lane = lane as i32;
                    s
                })),
            }
        }
        let note = match problem {
            Some(e) => e,
            None if searching => "Looking for recordings…",
            None if spans.is_empty() => "No recordings on this day",
            None if self.playback.get().position.is_some() => "",
            None if android().is_some() => "Choose a time to play",
            None => "Click the timeline to play",
        };
        self.window.set_day_note(note.into());
        let cameras: Vec<u8> = self.playback.get().cameras.iter().collect();
        let day = self.playback.get().day.0;
        let marks = self.marks.borrow();
        let mark = |m: &Mark| {
            Some(Span {
                start: (m.start.0 - day) as f32,
                end: (m.end.0 - day) as f32,
                lane: cameras.iter().position(|c| *c == m.channel)? as i32,
                cause: cause_number(Some(m.cause)),
            })
        };
        let marks: Vec<Span> = marks.iter().filter_map(mark).collect();
        let all = || spans.iter().chain(&marks);
        let causes = (1..=3).filter(|n| all().any(|s| s.cause == *n));
        self.window.set_causes(list(causes.collect()));
        self.window.set_marks(list(marks));
        self.window.set_spans(list(spans));
    }

    /// Nothing is playing.
    fn rest(&self) {
        for i in 0..self.cameras.row_count() {
            let empty = self
                .pictures
                .row_data(i)
                .is_none_or(|p| p.size().width == 0);
            match empty {
                true => self.show_state(i, State::Idle, "Choose a time below"),
                false => self.show_state(i, State::Playing, ""),
            }
        }
    }

    /// Show the recordings of a day, playing nothing.
    fn open_day(&self, day: Time) {
        let mut p = self.playback.get();
        (p.on, p.day, p.position, p.playing) = (true, day, None, false);
        self.playback.set(p);
        self.recordings.borrow_mut().clear();
        self.marks.borrow_mut().clear();
        self.pictures
            .set_vec(vec![Image::default(); self.cameras.row_count()]);
        self.rest();
        self.show_playback();
        self.show_recorded();
        self.view(View::Day {
            cameras: p.cameras,
            day,
        });
    }

    fn show_recordings(&self, on: bool) {
        let mut p = self.playback.get();
        if on == p.on || self.cameras.row_count() == 0 {
            return;
        }
        if on {
            // The cameras that were being watched.
            let shown = self.cameras.iter().enumerate().filter(|(_, c)| c.shown);
            p.cameras = Cameras(shown.fold(0, |all, (i, _)| all | 1 << i));
            self.playback.set(p);
            self.open_day(p.day);
        } else {
            (p.on, p.playing) = (false, false);
            self.playback.set(p);
            let grid = self.grid.get();
            self.show_cameras(self.cameras.row_count());
            self.grid.set(grid);
            self.show_playback();
            self.view(self.live());
        }
    }

    /// Play from the present position, or from the day's first recording.
    fn play(&self) {
        let mut p = self.playback.get();
        if !p.on {
            return;
        }
        let first = || {
            let spans = self.window.get_spans();
            let start = spans.iter().map(|s| s.start).reduce(f32::min)?;
            Some((p.day.0 + start as i64) * 1000)
        };
        let Some(at) = p.position.or_else(first) else {
            return;
        };
        p.position = Some(at);
        p.playing = true;
        self.playback.set(p);
        self.show_position();
        self.show_recorded();
        let (cameras, speed) = (p.cameras, p.speed);
        let at = Time(at.div_euclid(1000));
        self.view(View::Play { cameras, at, speed });
    }

    /// Play from some seconds after midnight.
    fn play_at(&self, second: f32) {
        let mut p = self.playback.get();
        let second = (second as i64).clamp(0, DAY - 1);
        p.position = Some((p.day.0 + second) * 1000);
        self.playback.set(p);
        self.play();
    }

    fn skip(&self, seconds: i64) {
        let p = self.playback.get();
        if let Some(at) = p.position {
            self.play_at((at / 1000 - p.day.0 + seconds) as f32);
        }
    }

    /// An arrow key.
    fn arrow(&self, by: i32) {
        let p = self.playback.get();
        if p.on && p.playing {
            self.skip(i64::from(by) * 5);
        } else if p.on {
            self.steps.set(self.steps.get() + 1);
            self.view(View::Step {
                forward: by > 0,
                number: self.steps.get(),
            });
        } else if self.cameras.row_count() > 0 {
            let count = self.cameras.row_count() as i32;
            let next = (self.grid.get().selected as i32 + by).rem_euclid(count);
            self.select(next as usize);
        }
    }

    fn toggle_play(&self) {
        let mut p = self.playback.get();
        if !p.playing {
            return self.play();
        }
        p.playing = false;
        self.playback.set(p);
        self.show_position();
        self.view(View::Paused);
    }

    /// The pointer is over a time of a camera, or no longer.
    fn hover(&self, lane: i32, second: f32, exact: f32) {
        let p = self.playback.get();
        let here = |s: &Span| s.lane == lane && s.start - exact <= second && s.end + exact > second;
        let causes = |spans: ModelRc<Span>| spans.iter().filter(here).map(|s| s.cause).max();
        let cause = causes(self.window.get_marks()).max(causes(self.window.get_spans()));
        self.window.set_pointed_cause(cause.unwrap_or(0));
        let lane = usize::try_from(lane).ok();
        let camera = lane.and_then(|l| p.cameras.iter().nth(l));
        let second = (second as i64).clamp(0, DAY - 1);
        let recorded = |camera: &u8| {
            let recordings = self.recordings.borrow();
            let spans = recordings.get(camera).and_then(|r| r.as_ref().ok());
            let inside = |s: &Span| s.start as i64 <= second && s.end as i64 > second;
            spans.is_some_and(|s| s.iter().any(inside))
        };
        self.point(camera.filter(recorded).map(|camera| Preview {
            camera,
            // Pictures so close together look the same.
            at: Time(p.day.0 + second / 5 * 5),
        }));
    }

    fn point(&self, at: Option<Preview>) {
        if self.pointed.replace(at) == at {
            return;
        }
        let known = at.and_then(|at| self.previews.borrow().get(&at).cloned());
        let wanted = at.filter(|_| known.is_none());
        self.window.set_preview(known.unwrap_or_default());
        self.preview_delay.stop();
        // The device has enough to do while it plays or saves.
        if wanted.is_some() && !self.playback.get().playing && !self.saving.get() {
            let wait = Duration::from_millis(200);
            self.preview_delay.start(TimerMode::SingleShot, wait, || {
                with_app(|app| app.want_preview(app.pointed.get()));
            });
        }
    }

    fn want_preview(&self, at: Option<Preview>) {
        if let Some(running) = &*self.running.borrow() {
            let _ = running.previews.send(at);
        }
    }

    fn add_preview(&self, at: Preview, picture: Image) {
        let mut previews = self.previews.borrow_mut();
        if previews.len() >= 200 {
            previews.clear();
        }
        if self.pointed.get() == Some(at) {
            self.window.set_preview(picture.clone());
        }
        previews.insert(at, picture);
    }

    fn choose_speed(&self, index: i32) {
        let chosen = usize::try_from(index).ok().and_then(|i| SPEEDS.get(i));
        let Some((_, speed)) = chosen else { return };
        let mut p = self.playback.get();
        p.speed = *speed;
        self.playback.set(p);
        self.show_playback();
        if p.playing {
            self.play();
        }
    }

    /// Change which cameras are shown. At least one always is.
    fn choose_cameras(&self, cameras: Cameras) {
        let mut p = self.playback.get();
        if cameras.iter().next().is_none() || cameras == p.cameras {
            return;
        }
        let added = Cameras(cameras.0 & !p.cameras.0);
        p.cameras = cameras;
        self.playback.set(p);
        for camera in added.iter() {
            // An old picture would be of another time.
            self.pictures.set_row_data(camera.into(), Image::default());
            self.show_state(camera.into(), State::Idle, "Choose a time below");
        }
        self.show_playback();
        self.show_recorded();
        if p.playing {
            self.play();
        } else {
            self.view(View::Day {
                cameras,
                day: p.day,
            });
        }
    }

    fn open_calendar(&self) {
        let (year, month, _) = self.playback.get().day.date();
        self.open_month(year, month);
        self.window.set_dialog(Dialog::Calendar);
    }

    fn move_month(&self, by: i64) {
        let (year, month, _) = self.calendar.get();
        let months = year * 12 + month - 1 + by;
        self.open_month(months.div_euclid(12), months.rem_euclid(12) + 1);
    }

    fn open_month(&self, year: i64, month: i64) {
        self.calendar.set((year, month, None));
        self.show_calendar();
        let (Ok(year), Ok(month)) = (u16::try_from(year), u8::try_from(month)) else {
            return;
        };
        if let Some(running) = &*self.running.borrow() {
            let cameras = self.playback.get().cameras;
            let _ = running.months.send(Some(Month {
                cameras,
                year,
                month,
            }));
        }
    }

    fn show_calendar(&self) {
        let (year, month, recorded) = self.calendar.get();
        let names = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        let name = names[(month - 1) as usize];
        self.window.set_month_text(format!("{name} {year}").into());
        self.window.set_month_note(
            match recorded {
                None => "Looking for days with recordings…",
                Some(0) => "No days with recordings were found",
                Some(_) => "Marked days have recordings",
            }
            .into(),
        );
        let days = month_days(
            (year, month),
            recorded.unwrap_or(0),
            self.playback.get().day,
            player::computer_now().day_start(),
        );
        self.window.set_month_days(list(days));
    }

    fn choose_day(&self, day: i32) {
        let (year, month, _) = self.calendar.get();
        self.window.set_dialog(Dialog::None);
        self.open_day(Time::new(year, month, day.into(), 0));
    }

    /// Tell the user something for a few seconds, and offer to open something if
    /// there is anything.
    fn show_notice(&self, text: &str, shown: Option<&OsStr>) {
        if self.saving.get() {
            return; // its progress is shown there
        }
        self.window.set_notice(text.into());
        self.window.set_notice_part(-1.0);
        self.window.set_notice_folder(shown.is_some());
        if let Some(shown) = shown {
            self.saved.replace(shown.to_owned());
        }
        let wait = Duration::from_secs(8);
        self.notice_delay.start(TimerMode::SingleShot, wait, || {
            with_app(|app| {
                if !app.saving.get() {
                    app.window.set_notice("".into());
                }
            });
        });
    }

    fn open_clip(&self) {
        let p = self.playback.get();
        if !p.on || self.saving.get() {
            return;
        }
        if p.playing {
            self.toggle_play(); // the device may not send the same video twice
        }
        let spans = self.window.get_spans();
        let first = spans.iter().map(|s| s.start).fold(DAY as f32, f32::min);
        let from = p
            .position
            .map_or(first as i64, |t| t.div_euclid(1000) - p.day.0);
        let from = from.clamp(0, DAY - 60);
        let text = |s: i64| format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
        let cameras: Vec<String> = p.cameras.iter().map(|c| (c + 1).to_string()).collect();
        let what = if cameras.len() == 1 {
            "Camera"
        } else {
            "One file for each of the cameras"
        };
        let about = format!(
            "{what} {}, {}",
            cameras.join(", "),
            self.window.get_day_text()
        );
        self.window.set_clip_about(about.into());
        self.window.set_clip_from(text(from).into());
        self.window.set_clip_to(text(from + 60).into());
        let folder = self.clip_folder.borrow().display().to_string();
        self.window.set_clip_folder(folder.into());
        self.window.set_dialog_message("".into());
        self.window.set_dialog(Dialog::Clip);
    }

    fn save_clip(&self, from: &str, to: &str, folder: &str) {
        let p = self.playback.get();
        let folder = PathBuf::from(folder.trim());
        let problem = match (clip::parse_time(from), clip::parse_time(to)) {
            (None, _) | (_, None) => "Enter the times like 14:30 or 14:30:15.",
            (Some(from), Some(to)) if from >= to => "The end must be after the start.",
            _ if !folder.is_absolute() => "Enter the full path of a folder.",
            (Some(from), Some(to)) => {
                let clip = Clip {
                    cameras: p.cameras,
                    from: Time(p.day.0 + from),
                    to: Time(p.day.0 + to),
                    folder: folder.clone(),
                    device: self.device_name(),
                };
                self.clip_folder.replace(folder);
                self.window.set_dialog(Dialog::None);
                self.want_preview(None);
                self.window.set_notice("Saving…".into());
                self.window.set_notice_part(0.0);
                self.window.set_notice_folder(false);
                self.saving.set(true);
                if let Some(running) = &*self.running.borrow() {
                    let _ = running.clips.send(Some(Arc::new(clip)));
                }
                return;
            }
        };
        self.window.set_dialog_message(problem.into());
    }

    /// Bring the files to where the user finds them, which can take a while.
    fn publish_clip(&self, files: Vec<PathBuf>, mut problems: Vec<String>) {
        let generation = self.generation.get();
        self.runtime.spawn_blocking(move || {
            let mut shown = None;
            let mut saved = Vec::new();
            for file in files {
                match system::publish(&file) {
                    Ok(s) => {
                        shown = shown.or(s);
                        saved.push(file);
                    }
                    Err(e) => problems.push(e),
                }
            }
            on_ui(move |app| {
                if app.generation.get() == generation {
                    app.clip_saved(&saved, shown.as_deref(), &problems);
                }
            });
        });
    }

    fn clip_saved(&self, files: &[PathBuf], shown: Option<&OsStr>, problems: &[String]) {
        let mut text = match files {
            [] => "Nothing was saved".into(),
            [file] => {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                format!("Saved {name}")
            }
            files => format!("Saved {} files", files.len()),
        };
        for problem in problems {
            text = format!("{text}. {problem}");
        }
        self.show_notice(&text, shown);
        // A clip can take long, so the user may be away.
        self.notice_delay.stop();
    }

    /// Cancel saving, or put away the notice.
    fn end_notice(&self) {
        if self.saving.take() {
            if let Some(running) = &*self.running.borrow() {
                let _ = running.clips.send(None);
            }
        }
        self.show_notice("", None);
    }

    fn open_folder(&self) {
        let shown = self.saved.borrow().clone();
        self.runtime.spawn_blocking(move || open(&shown));
    }

    /// The user leaves the app or comes back, on a phone or a TV.
    fn set_away(&self, away: bool) {
        self.steer(None);
        if away && self.saving.get() {
            self.end_notice();
            self.show_notice("The clip was not saved, because you left the app", None);
            self.notice_delay.stop(); // until the user has seen it
        }
        if let Some(running) = &*self.running.borrow() {
            running.away.send_replace(away);
        }
    }

    /// Keep the screen on while there is something to watch, and while saving a
    /// clip: Android counts a dark screen as leaving the app, which ends that.
    fn keep_awake(&self) {
        let Some(android) = android() else { return };
        let p = self.playback.get();
        let watching = self.window.get_link() == Link::Online && (!p.on || p.playing);
        let wanted = watching || self.saving.get();
        if self.awake.replace(wanted) != wanted {
            android.keep_awake(wanted);
        }
    }

    /// Ask for the password, to watch the device or to open its web page.
    fn ask_password(&self, id: &str, for_web: bool, message: &str) {
        let Some(profile) = self.profile(id) else {
            return;
        };
        self.subject.replace(id.into());
        self.window.set_dialog_device(profile.name.into());
        self.window.set_dialog_message(message.into());
        self.asking_for_web.set(for_web);
        self.window.set_dialog_for_web(for_web);
        self.window.set_dialog(Dialog::Password);
    }

    /// Connect with the saved password, or ask for it.
    fn connect(&self, id: &str) {
        let id = id.to_owned();
        self.runtime.spawn_blocking(move || {
            let saved = password::load(&id);
            on_ui(move |app| match saved {
                Ok(Some(secret)) => {
                    app.unproven.take(); // from an earlier, abandoned attempt
                    app.start(&id, secret);
                }
                Ok(None) => app.ask_password(&id, false, ""),
                Err(e) => app.ask_password(
                    &id,
                    false,
                    &format!("The saved password is not available. {e}"),
                ),
            });
        });
    }

    fn start(&self, id: &str, secret: String) {
        let Some(profile) = self.profile(id) else {
            return;
        };
        let previous = self.stop();
        self.substream.set(profile.substream);
        self.older_moves.set(profile.older_moves);
        self.still.set((0, 0));
        let endpoint = match profile.address {
            Address::Serial(serial) => Endpoint::P2p {
                serial,
                port: profile.port,
            },
            Address::Host(host) => Endpoint::Direct {
                host,
                port: profile.port.unwrap_or(DEFAULT_SERVICE_PORT),
            },
        };
        let credentials = Credentials {
            user: profile.user,
            password: secret,
        };
        self.launch(id.into(), |screen, wishes, sink| async move {
            if let Some(task) = previous {
                let _ = task.await; // it may be the same device
            }
            engine::run(endpoint, credentials, screen, wishes, sink).await;
        });
    }

    fn launch<F: std::future::Future<Output = ()> + Send + 'static>(
        &self,
        profile: String,
        work: impl FnOnce(Arc<Screen>, Wishes, Arc<dyn engine::Sink>) -> F,
    ) {
        let (stop, stopped) = watch::channel(false);
        let (views, view) = watch::channel(self.live());
        let (months, month) = watch::channel(None);
        let (clips, clip) = watch::channel(None);
        let (previews, preview) = watch::channel(None);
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
        let screen = Arc::new(Screen::default());
        screen.set_older_moves(self.older_moves.get());
        self.screen.replace(screen.clone());
        self.window.set_warning("".into());
        self.window.set_substream(self.substream.get());
        self.window.set_link(Link::Connecting);
        let task = self.runtime.spawn(work(screen, wishes, self.sink()));
        self.running.replace(Some(Running {
            profile,
            views,
            months,
            clips,
            previews,
            steers,
            away,
            stop,
            task,
        }));
        self.show_devices();
    }

    fn password_entered(&self, secret: String, remember: bool) {
        if secret.is_empty() {
            self.window.set_dialog_message("Enter the password.".into());
            return;
        }
        let id = self.subject.borrow().clone();
        self.window.set_dialog(Dialog::None);
        if self.asking_for_web.get() {
            return self.start_web(&id, secret);
        }
        self.unproven
            .replace(remember.then(|| (id.clone(), secret.clone())));
        self.start(&id, secret);
    }

    fn add(&self, form: Form) {
        let secret = form.password.clone();
        let remember = form.remember;
        let saved = form.profile(None).and_then(|mut profile| {
            // Phones and TVs are slower, and often far from the device.
            profile.substream = android().is_some();
            let id = profile.id.clone();
            let mut store = self.store.borrow_mut();
            store.save(profile).map_err(|e| e.to_string())?;
            Ok(id)
        });
        match saved {
            Ok(id) => {
                self.show_devices();
                self.subject.replace(id);
                self.asking_for_web.set(false);
                self.password_entered(secret, remember);
            }
            Err(message) => self.window.set_dialog_message(message.into()),
        }
    }

    fn ask_edit(&self, id: &str) {
        let Some(p) = self.profile(id) else { return };
        self.subject.replace(p.id);
        let (Address::Serial(address) | Address::Host(address)) = p.address;
        self.window.set_edit_name(p.name.into());
        self.window.set_edit_address(address.into());
        let port = p.port.map(|p| p.to_string()).unwrap_or_default();
        self.window.set_edit_port(port.into());
        self.window.set_edit_user(p.user.into());
        self.window.set_dialog_message("".into());
        self.window.set_dialog(Dialog::Edit);
    }

    /// Save the changed details, and connect again where they make a difference.
    fn edit(&self, form: Form) {
        let Some(old) = self.profile(&self.subject.borrow()) else {
            return;
        };
        let saved = form.profile(Some(&old)).and_then(|new| {
            let mut store = self.store.borrow_mut();
            store.save(new.clone()).map_err(|e| e.to_string())?;
            Ok(new)
        });
        let new = match saved {
            Ok(new) => new,
            Err(message) => return self.window.set_dialog_message(message.into()),
        };
        self.show_devices();
        self.window.set_dialog(Dialog::None);
        let moved = new.port != old.port || !same_account(&new, &old);
        if moved || !form.password.is_empty() {
            self.close_web(&new.id);
        }
        if !form.password.is_empty() {
            self.asking_for_web.set(false);
            self.password_entered(form.password, form.remember);
        } else if moved && self.active() == new.id {
            self.connect(&new.id);
        }
    }

    /// The list tells how many cameras a device has.
    fn remember_cameras(&self, cameras: usize) {
        let cameras = u8::try_from(cameras).unwrap_or(0);
        let profile = self.profile(&self.active());
        if let Some(mut profile) = profile.filter(|p| p.cameras != cameras) {
            profile.cameras = cameras;
            // It is only a help, and comes again with the next connection.
            let _ = self.store.borrow_mut().save(profile);
            self.show_devices();
        }
    }

    fn remove(&self) {
        let id = self.subject.borrow().clone();
        self.window.set_dialog(Dialog::None);
        if self.active() == id {
            self.stop();
        }
        self.close_web(&id);
        if let Err(e) = self.store.borrow_mut().remove(&id) {
            self.window.set_warning(e.to_string().into());
            return;
        }
        self.show_devices();
        self.runtime.spawn_blocking(move || {
            if let Err(e) = password::forget(&id) {
                on_ui(move |app| {
                    let text = format!("The saved password was not deleted. {e}");
                    app.window.set_warning(text.into());
                });
            }
        });
    }
}

/// What to tell about a password that the device has refused.
fn refusal(reason: &str) -> String {
    format!(
        "Login failed: {reason}. Check your details before you try again: \
         repeated failures can lock the account."
    )
}

/// Whether both lead to the same account of the same device.
fn same_account(a: &Profile, b: &Profile) -> bool {
    (&a.address, &a.user) == (&b.address, &b.user)
}

/// What the dialog for adding or changing a device holds.
struct Form {
    name: String,
    address: String,
    port: String,
    user: String,
    password: String,
    remember: bool,
}

impl Form {
    /// The device it describes. When it changes an old one, the password may be
    /// left out.
    fn profile(&self, old: Option<&Profile>) -> Result<Profile, String> {
        let address = self.address.trim();
        if address.is_empty() || address.contains(|c: char| c.is_whitespace() || c == '/') {
            return Err("Enter the serial number or address of the device.".into());
        }
        let port = match self.port.trim() {
            "" => None,
            p => match p.parse() {
                Ok(p) if p > 0 => Some(p),
                _ => return Err("The port must be a number from 1 to 65535.".into()),
            },
        };
        let user = self.user.trim();
        if user.is_empty() {
            return Err("Enter the user name.".into());
        }
        let address = if is_serial(address) {
            Address::Serial(address.into())
        } else {
            Address::Host(address.into())
        };
        let name = match self.name.trim() {
            "" => describe(&address),
            n => n.into(),
        };
        let mut new = Profile::new(name, address, port, user.into());
        let same = old.filter(|old| same_account(&new, old));
        if self.password.is_empty() && same.is_none() {
            // The saved one must not go to another device.
            return Err(match old {
                None => "Enter the password.".into(),
                Some(_) => "Enter the password for this address and user name.".into(),
            });
        }
        if let Some(old) = old {
            new.id = old.id.clone();
            new.substream = old.substream;
            if new.address == old.address {
                (new.older_moves, new.cameras) = (old.older_moves, old.cameras);
            }
        }
        Ok(new)
    }
}

/// Serial numbers are long, with only letters and digits, and some of both.
fn is_serial(address: &str) -> bool {
    address.len() >= 10
        && address.bytes().all(|b| b.is_ascii_alphanumeric())
        && address.bytes().any(|b| b.is_ascii_digit())
}

/// Short text for a device. The whole serial number is not shown, because
/// screenshots of the list could give it away.
fn describe(address: &Address) -> String {
    match address {
        Address::Serial(s) => format!("Serial …{}", &s[s.len().saturating_sub(4)..]),
        Address::Host(h) => h.clone(),
    }
}

/// The second line of a device in the list.
fn summary(p: &Profile) -> String {
    match (&p.address, p.cameras) {
        (address, 0) => describe(address),
        (address, n) => {
            let address = describe(address);
            let address = address.strip_prefix("Serial ").unwrap_or(&address);
            let s = if n == 1 { "" } else { "s" };
            format!("{n} camera{s}  ·  {address}")
        }
    }
}

/// Run something with the application, which `main` puts into APP and removes.
fn with_app(f: impl FnOnce(&App)) {
    if let Some(app) = APP.with(|a| a.borrow().clone()) {
        f(&app);
    }
}

/// Pictures from the hardware are made while the window is being drawn.
#[cfg(target_os = "android")]
fn watch_drawing(app: &App) {
    use slint::RenderingState;
    let shown = app
        .window
        .window()
        .set_rendering_notifier(|state, api| match state {
            RenderingState::RenderingSetup => with_app(|a| a.painter.set_up(api)),
            RenderingState::BeforeRendering => with_app(|a| {
                for drawn in a.painter.paint(|camera| a.screen.borrow().get(camera)) {
                    a.show_picture(drawn.camera, drawn.image);
                    if let Some(pixels) = drawn.full {
                        a.save_snapshot(drawn.camera, pixels);
                    }
                }
            }),
            RenderingState::RenderingTeardown => with_app(|a| {
                a.painter.tear_down();
                // They were in the memory that is gone now.
                for camera in 0..a.pictures.row_count() {
                    a.pictures.set_row_data(camera, Image::default());
                }
            }),
            _ => {}
        });
    // Without it, FFmpeg decodes everything.
    if let Err(e) = shown {
        eprintln!("no hardware decoding: {e}");
    }
}

/// Android's window is prepared before the app starts.
#[cfg(target_os = "android")]
fn prepare_window() -> Result<(), slint::PlatformError> {
    Ok(())
}

/// On macOS the window's own top bar takes the place of the title bar.
#[cfg(not(target_os = "android"))]
fn prepare_window() -> Result<(), slint::PlatformError> {
    let backend = slint::BackendSelector::new().backend_name("winit".into());
    #[cfg(target_os = "macos")]
    let backend = backend.with_winit_window_attributes_hook(|a| {
        use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
        use slint::winit_030::winit::window::Theme;
        a.with_titlebar_transparent(true)
            .with_title_hidden(true)
            .with_fullsize_content_view(true)
            .with_theme(Some(Theme::Dark))
    });
    backend.select()?;
    // Linux finds the icon of the window with it.
    slint::set_xdg_app_id("ef-dahua")
}

/// Make the letter shortcuts work with other scripts, such as Cyrillic, by the
/// place of the key.
#[cfg(not(target_os = "android"))]
fn watch_letters(window: &MainWindow) {
    use slint::winit_030::winit::event::{ElementState, WindowEvent};
    use slint::winit_030::winit::keyboard::{Key, KeyCode, ModifiersState, PhysicalKey};
    use slint::winit_030::{EventResult, WinitWindowAccessor};
    let weak = window.as_weak();
    let mut modifiers = ModifiersState::empty();
    window.window().on_winit_window_event(move |_, event| {
        match event {
            WindowEvent::ModifiersChanged(m) => modifiers = m.state(),
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state == ElementState::Pressed && !key.repeat =>
            {
                let foreign = matches!(&key.logical_key, Key::Character(c) if !c.is_ascii());
                let letter = match key.physical_key {
                    PhysicalKey::Code(KeyCode::KeyF) => "f",
                    PhysicalKey::Code(KeyCode::KeyM) => "m",
                    PhysicalKey::Code(KeyCode::KeyS) => "s",
                    PhysicalKey::Code(KeyCode::KeyB) => "b",
                    PhysicalKey::Code(KeyCode::KeyQ) => "q",
                    _ => return EventResult::Propagate,
                };
                let command = modifiers - ModifiersState::SHIFT;
                if foreign && command.is_empty() {
                    if let Some(window) = weak.upgrade() {
                        if window.invoke_letter(letter.into()) {
                            return EventResult::PreventDefault;
                        }
                    }
                }
            }
            _ => {}
        }
        EventResult::Propagate
    });
}

/// The user leaves the app or comes back. To be called on the window's thread.
pub fn set_away(away: bool) {
    with_app(|a| a.set_away(away));
}

/// Show the window until the user closes it.
pub fn run(start: Start) -> anyhow::Result<()> {
    let (store, damaged) = Store::open()?;
    prepare_window()?;
    let window = MainWindow::new()?;
    #[cfg(not(target_os = "android"))]
    watch_letters(&window);
    let theme = window.global::<Theme>();
    theme.set_mac(cfg!(target_os = "macos"));
    if let Some(android) = android() {
        theme.set_form(if android.is_television() {
            FormFactor::Tv
        } else {
            FormFactor::Phone
        });
    }
    theme.set_mono(match std::env::consts::OS {
        "macos" => "Menlo".into(),
        "windows" => "Consolas".into(),
        "android" => "monospace".into(),
        _ => SharedString::from("DejaVu Sans Mono"),
    });
    let cameras = Rc::new(VecModel::default());
    window.set_cameras(ModelRc::from(cameras.clone()));
    let pictures = Rc::new(VecModel::default());
    window.set_pictures(ModelRc::from(pictures.clone()));
    if let Some(path) = damaged {
        let text = format!(
            "The device list was damaged. It is kept in {}",
            path.display()
        );
        window.set_warning(text.into());
    }
    let app = Rc::new(App {
        window,
        runtime: Runtime::new()?,
        store: RefCell::new(store),
        cameras,
        pictures,
        #[cfg(target_os = "android")]
        painter: hardware::Painter::default(),
        running: RefCell::default(),
        generation: Cell::new(0),
        screen: RefCell::default(),
        grid: Cell::new(Grid {
            layout: 0,
            selected: 0,
            expanded: false,
        }),
        area: Cell::new((960.0, 540.0)),
        zooms: RefCell::default(),
        audible: Cell::new(None),
        retries: RefCell::default(),
        subject: RefCell::default(),
        asking_for_web: Cell::new(false),
        pages: RefCell::default(),
        page_count: Cell::new(0),
        unproven: RefCell::default(),
        playback: Cell::new(Playback::new()),
        steps: Cell::new(0),
        recordings: RefCell::default(),
        marks: RefCell::default(),
        updates: updates::Updates::new(start.update_server.as_deref()),
        substream: Cell::new(false),
        older_moves: Cell::new(0),
        still: Cell::new((0, 0)),
        presets: RefCell::default(),
        previews: RefCell::default(),
        pointed: Cell::new(None),
        preview_delay: Timer::default(),
        calendar: Cell::new((2000, 1, None)),
        saving: Cell::new(false),
        clip_folder: RefCell::new(dh_store::videos_folder()),
        saved: RefCell::default(),
        awake: Cell::new(false),
        notice_delay: Timer::default(),
    });
    APP.with(|a| a.replace(Some(app.clone())));
    #[cfg(target_os = "android")]
    watch_drawing(&app);
    let countdown = Timer::default();
    countdown.start(TimerMode::Repeated, Duration::from_millis(500), || {
        with_app(|a| {
            a.count_down();
            a.keep_awake();
            // Without a focus, the keys of a remote control would do nothing.
            let tv = a.window.global::<Theme>().get_form() == FormFactor::Tv;
            if tv && focus::is_lost(a.window.window()) {
                a.window.invoke_home();
            }
        });
    });

    let w = &app.window;
    w.on_connect(|id: slint::SharedString| with_app(|a| a.connect(&id)));
    w.on_disconnect(|| with_app(|a| drop(a.stop())));
    w.on_ask_remove(|id: slint::SharedString| {
        with_app(|a| {
            let Some(profile) = a.profile(&id) else {
                return;
            };
            a.subject.replace(profile.id);
            a.window.set_dialog_device(profile.name.into());
            a.window.set_dialog(Dialog::Remove);
        });
    });
    w.on_remove(|| with_app(App::remove));
    w.on_open_web(|id: slint::SharedString| with_app(|a| a.open_web(&id)));
    w.on_ask_edit(|id: slint::SharedString| with_app(|a| a.ask_edit(&id)));
    w.on_edit(|name, address, port, user, password, remember| {
        with_app(|a| {
            a.edit(Form {
                name: name.into(),
                address: address.into(),
                port: port.into(),
                user: user.into(),
                password: password.into(),
                remember,
            });
        });
    });
    w.on_password_entered(|p, keep| with_app(|a| a.password_entered(p.into(), keep)));
    w.on_choose_grid(|i| with_app(|a| a.choose_grid(i)));
    w.on_select(|i| with_app(|a| a.select(i as usize)));
    w.on_expand(|i| with_app(|a| a.expand(i)));
    w.on_leave(|| with_app(App::leave));
    w.global::<Remote>()
        .on_without_breaks(|text| text.replace(['\r', '\n'], "").into());
    let window = app.window.as_weak();
    w.global::<Remote>().on_go(move |to| {
        let to = usize::try_from(to).ok().and_then(|to| DIRECTIONS.get(to));
        let window = window.upgrade();
        window
            .zip(to)
            .is_some_and(|(w, to)| focus::go(w.window(), *to))
    });
    let window = app.window.as_weak();
    w.on_enter(move |number| {
        if let Some(w) = window.upgrade() {
            focus::enter(w.window(), number.max(0) as usize);
        }
    });
    let window = app.window.as_weak();
    w.on_settle(move |number| {
        if let Some(w) = window.upgrade().filter(|w| focus::is_lost(w.window())) {
            focus::enter(w.window(), number.max(0) as usize);
        }
    });
    let memory = Rc::new(focus::Memory::default());
    let (window, kept) = (app.window.as_weak(), memory.clone());
    w.on_remember_focus(move || {
        if let Some(w) = window.upgrade() {
            kept.keep(w.window());
        }
    });
    let window = app.window.as_weak();
    w.on_restore_focus(move || window.upgrade().is_some_and(|w| memory.restore(w.window())));
    w.on_neighbour(|to| {
        let to = usize::try_from(to).ok().and_then(|to| DIRECTIONS.get(to));
        let mut moved = false;
        with_app(|a| moved = to.is_some_and(|to| a.select_neighbour(*to)));
        moved
    });
    w.on_put_away(|| {
        if let Some(android) = android() {
            android.put_away();
        }
    });
    w.on_camera_clicked(|i| with_app(|a| a.camera_clicked(i as usize)));
    w.on_steer(|camera, motion, speed| with_app(|a| a.move_camera(camera, motion, speed)));
    w.on_preset(|camera, preset| with_app(|a| a.go_to_preset(camera, preset)));
    w.on_toggle_sound(|i| with_app(|a| a.toggle_sound(i)));
    w.on_snapshot(|i| with_app(|a| a.snapshot(i)));
    w.on_zoomed(|i, zoom| {
        with_app(|a| {
            if let Some(z) = a.zooms.borrow_mut().get_mut(i as usize) {
                *z = zoom;
            }
            a.arrange();
        });
    });
    w.on_area_changed(|width, height| {
        with_app(|a| {
            a.area.set((width, height));
            a.arrange();
        });
    });
    w.on_theater_changed(|| {
        with_app(|a| {
            let on = a.window.get_theater();
            a.window.window().set_fullscreen(on);
            if let Some(android) = android() {
                android.hide_bars(on);
            }
        });
    });
    w.on_arrow(|by| with_app(|a| a.arrow(by)));
    w.on_skip(|seconds| with_app(|a| a.skip(seconds.into())));
    w.on_hovered(|lane, at, exact| with_app(|a| a.hover(lane, at, exact)));
    w.on_use_older(|| with_app(App::use_older_moves));
    w.on_use_substream(|on| with_app(|a| a.use_substream(on)));
    w.on_show_recordings(|on| with_app(|a| a.show_recordings(on)));
    let speeds = SPEEDS.map(|(name, _)| name.into());
    w.set_speeds(list(speeds.to_vec()));
    w.on_all_cameras(|| {
        with_app(|a| {
            let all = (1u32 << a.cameras.row_count()) - 1;
            a.choose_cameras(Cameras(all as u16));
        });
    });
    w.on_choose_speed(|i| with_app(|a| a.choose_speed(i)));
    w.on_open_calendar(|| with_app(App::open_calendar));
    w.on_move_month(|by| with_app(|a| a.move_month(by.into())));
    w.on_choose_day(|day| with_app(|a| a.choose_day(day)));
    w.on_open_clip(|| with_app(App::open_clip));
    w.on_save_clip(|from, to, folder| with_app(|a| a.save_clip(&from, &to, &folder)));
    w.on_end_notice(|| with_app(App::end_notice));
    w.on_open_folder(|| with_app(App::open_folder));
    w.on_move_day(|days| {
        with_app(|a| {
            a.open_day(match days {
                0 => player::computer_now().day_start(),
                n => Time(a.playback.get().day.0 + i64::from(n) * DAY),
            });
        });
    });
    w.on_play_at(|part| with_app(|a| a.play_at(part)));
    w.on_toggle_play(|| with_app(App::toggle_play));
    w.on_add(|name, address, port, user, password, remember| {
        with_app(|a| {
            a.add(Form {
                name: name.into(),
                address: address.into(),
                port: port.into(),
                user: user.into(),
                password: password.into(),
                remember,
            });
        });
    });
    w.on_look_for_update(|| with_app(|a| a.look_for_update(true)));
    w.on_install_update(|| with_app(App::install_update));
    w.on_open_release(|| with_app(App::open_release));
    w.on_restart(|| with_app(App::restart));
    w.on_change_check_for_updates(|on| with_app(|a| a.check_for_updates(on)));
    app.start_updates();
    app.show_devices();
    if !start.files.is_empty() {
        app.launch(String::new(), |screen, wishes, sink| {
            engine::play_files(start.files, screen, wishes.stop, sink)
        });
    }
    if let Some((port, password)) = start.simulator {
        let endpoint = Endpoint::Direct {
            host: "127.0.0.1".into(),
            port,
        };
        let credentials = Credentials {
            user: "admin".into(),
            password,
        };
        app.launch(String::new(), |screen, wishes, sink| {
            engine::run(endpoint, credentials, screen, wishes, sink)
        });
    }
    app.window.run()?;

    if let Some(task) = app.stop() {
        // Give the device a moment to hear that we are leaving.
        let _ = app
            .runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(4), task).await });
    }
    APP.with(|a| a.take());
    app.updates.restart();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Form {
        Form {
            name: String::new(),
            address: " ABC1234XYZ ".into(),
            port: String::new(),
            user: "admin".into(),
            password: "pw".into(),
            remember: true,
        }
    }

    #[test]
    fn months_are_laid_out_in_weeks() {
        let day = |n| Time::new(2026, 12, n, 0);
        let days = month_days((2026, 12), 0b101, day(3), day(21));
        // 1 December 2026 is a Tuesday.
        let numbers: Vec<i32> = days.iter().map(|d| d.number).collect();
        assert_eq!(numbers[..3], [0, 1, 2]);
        assert_eq!((numbers[31], numbers[32], numbers.len()), (31, 0, 42));
        let marked = |f: fn(&Day) -> bool| -> Vec<i32> {
            days.iter().filter(|d| f(d)).map(|d| d.number).collect()
        };
        assert_eq!(marked(|d| d.recorded), [1, 3]);
        assert_eq!(marked(|d| d.selected), [3]);
        assert_eq!(marked(|d| d.today), [21]);
        // Six weeks are needed here.
        let days = month_days((2026, 8), 0, day(1), day(1));
        assert_eq!(days[35].number, 31);
    }

    #[test]
    fn form_checks_its_fields() {
        let p = form().profile(None).unwrap();
        assert_eq!(p.address, Address::Serial("ABC1234XYZ".into()));
        assert_eq!(p.name, "Serial …4XYZ");
        for host in [
            "192.168.1.108",
            "localhost",
            "nvr2",
            "my-recorder-01",
            "fe80::1",
        ] {
            assert!(!is_serial(host), "{host}");
        }
        for bad in [
            Form {
                address: "a/b".into(),
                ..form()
            },
            Form {
                address: String::new(),
                ..form()
            },
            Form {
                port: "0".into(),
                ..form()
            },
            Form {
                port: "70000".into(),
                ..form()
            },
            Form {
                user: " ".into(),
                ..form()
            },
            Form {
                password: String::new(),
                ..form()
            },
        ] {
            assert!(bad.profile(None).is_err());
        }
        let host = Form {
            address: "10.0.0.5".into(),
            port: "40000".into(),
            ..form()
        };
        let p = host.profile(None).unwrap();
        assert_eq!(
            (p.address, p.port),
            (Address::Host("10.0.0.5".into()), Some(40000))
        );
    }

    #[test]
    fn a_saved_password_stays_with_its_device() {
        let mut old = form().profile(None).unwrap();
        (old.cameras, old.older_moves, old.substream) = (4, 2, true);
        let form = || Form {
            password: String::new(),
            ..form()
        };
        let renamed = Form {
            name: "Garden".into(),
            port: "40000".into(),
            ..form()
        };
        let new = renamed.profile(Some(&old)).unwrap();
        assert_eq!((new.name.as_str(), new.port), ("Garden", Some(40000)));
        let kept = |p: &Profile| (p.id.clone(), p.cameras, p.older_moves, p.substream);
        assert_eq!(kept(&new), kept(&old));
        let elsewhere = |password: &str| Form {
            address: "10.0.0.5".into(),
            password: password.into(),
            ..form()
        };
        assert!(elsewhere("").profile(Some(&old)).is_err());
        let new = elsewhere("pw").profile(Some(&old)).unwrap();
        assert_eq!(kept(&new), (old.id.clone(), 0, 0, true));
        let other_user = Form {
            user: "guest".into(),
            ..form()
        };
        assert!(other_user.profile(Some(&old)).is_err());
    }

    #[test]
    fn devices_are_summed_up() {
        let mut p = form().profile(None).unwrap();
        assert_eq!(summary(&p), "Serial …4XYZ");
        p.cameras = 4;
        assert_eq!(summary(&p), "4 cameras  ·  …4XYZ");
        (p.cameras, p.address) = (1, Address::Host("nvr.local".into()));
        assert_eq!(summary(&p), "1 camera  ·  nvr.local");
    }
}
