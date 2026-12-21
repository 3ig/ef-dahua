//! Moves cameras for the user, and makes sure that they stop again.
//!
//! Recorders accept forms of the command that their cameras then ignore. So the
//! camera is asked whether its position changes, and until it does, one form is
//! tried after the other.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use dh_client::{Device, Error, Motion, Position, Ptz, Way};
use tokio::sync::watch;
use tokio::time::{sleep, sleep_until, Instant};

use crate::engine::{stopped, Event, Screen, Sink};

/// Asking comes after the cameras have been started, which is more urgent.
const PATIENCE: Duration = Duration::from_secs(3);
/// No movement lasts longer, even if the end of it gets lost on the way.
const LONGEST: Duration = Duration::from_secs(20);
/// A click should move the camera visibly.
const SHORTEST: Duration = Duration::from_millis(300);
/// How long a camera has to show that it moves.
const TRIAL: Duration = Duration::from_millis(1000);
/// The older command has to be repeated this often.
const REPEAT: Duration = Duration::from_millis(150);
const WAYS: [Way; 3] = [Way::Second, Way::Both, Way::First];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Steer {
    /// Until something else is asked for.
    Move {
        camera: u8,
        motion: Motion,
        speed: u8,
    },
    /// The number makes each request a new one.
    Preset { camera: u8, index: u32, number: u32 },
}

/// What has been found out about a camera.
#[derive(Default)]
struct Known {
    /// Index into [`WAYS`].
    way: usize,
    proven: bool,
    failed: usize,
}

impl Known {
    /// Go on to the next way. False if every one has failed.
    fn next(&mut self) -> bool {
        self.failed += 1;
        self.way = (self.way + 1) % WAYS.len();
        let more = self.failed < WAYS.len();
        if !more {
            self.failed = 0;
        }
        more
    }
}

struct Moving<'a> {
    ptz: &'a Ptz,
    motion: Motion,
    speed: u8,
    way: Way,
    /// When this way was started.
    since: Instant,
    /// When something has to be done about it.
    wake: Instant,
    /// When it has to end.
    end: Instant,
    /// Where the camera pointed, unless that need not be known.
    before: Option<Position>,
}

impl Moving<'_> {
    async fn start(&mut self, device: &Device, known: &mut Known) -> Result<(), Error> {
        loop {
            if self.way != Way::Older {
                self.way = WAYS[known.way];
            }
            let started = device
                .start_moving(self.ptz, self.motion, self.speed, self.way)
                .await;
            self.since = Instant::now();
            self.wake = match self.way {
                Way::Older => self.since + REPEAT,
                _ if known.proven => self.end,
                _ => self.since + TRIAL,
            };
            match started {
                Err(Error::Command { .. }) if !known.proven && known.next() => {}
                // Without an answer it may be moving nevertheless.
                Err(e @ (Error::Command { .. } | Error::Lost)) => return Err(e),
                _ => return Ok(()),
            }
        }
    }

    /// The one command that must not get lost.
    async fn stop(&self, device: &Device) -> Result<(), Error> {
        sleep_until(self.since + SHORTEST).await;
        for _ in 0..2 {
            let stopped = device.stop_moving(self.ptz, self.motion, self.speed, self.way);
            match stopped.await {
                // This one is not answered.
                Ok(()) if self.way == Way::Older => {}
                Err(Error::Lost) => return Err(Error::Lost),
                Ok(()) => break,
                Err(_) => {}
            }
        }
        Ok(())
    }

    async fn has_moved(&self, device: &Device) -> bool {
        let now = device.position(self.ptz).await.ok().flatten();
        now.is_some() && now != self.before
    }
}

/// Find the cameras that can be moved, then move them as asked. `None` stops.
pub async fn run(
    device: Arc<Device>,
    cameras: u8,
    screen: Arc<Screen>,
    mut wish: watch::Receiver<Option<Steer>>,
    mut stop: watch::Receiver<bool>,
    sink: Arc<dyn Sink>,
) {
    let movable = tokio::select! {
        found = find(&device, cameras, &*sink) => found,
        () = stopped(&mut stop) => return,
    };
    wish.mark_unchanged();
    let mut all_known: BTreeMap<u8, Known> = BTreeMap::new();
    let mut moving: Option<Moving> = None;
    let still = |ptz: &Ptz, motion: Motion| {
        sink(Event::Still {
            camera: ptz.channel.into(),
            older: motion.has_older(),
        });
    };
    loop {
        let wake = moving.as_ref().map(|m| m.wake);
        // Nothing, if the time has come to look after the movement.
        let wanted = tokio::select! {
            changed = wish.changed() => Some((changed.is_err(), *wish.borrow_and_update())),
            () = stopped(&mut stop) => Some((true, None)),
            () = sleep_until(wake.unwrap_or_else(Instant::now)), if wake.is_some() => None,
        };
        if let (None, Some(m)) = (wanted, &mut moving) {
            let known = all_known.entry(m.ptz.channel).or_default();
            if Instant::now() < m.end {
                if m.way == Way::Older {
                    let again = device.start_moving(m.ptz, m.motion, m.speed, m.way);
                    if again.await.is_err() {
                        return;
                    }
                    m.wake = Instant::now() + REPEAT;
                    continue;
                }
                if m.has_moved(&device).await {
                    (known.proven, m.wake) = (true, m.end);
                    continue;
                }
                if m.stop(&device).await.is_err() {
                    return;
                }
                if known.next() {
                    match m.start(&device, known).await {
                        Ok(()) => continue,
                        Err(Error::Lost) => return,
                        Err(_) => {}
                    }
                }
                still(m.ptz, m.motion);
                moving = None;
                continue;
            }
        }
        if let Some(m) = moving.take() {
            if m.stop(&device).await.is_err() {
                return;
            }
            let known = all_known.entry(m.ptz.channel).or_default();
            if !known.proven && m.way != Way::Older && !matches!(wanted, Some((true, _))) {
                if m.has_moved(&device).await {
                    known.proven = true;
                } else if !known.next() {
                    still(m.ptz, m.motion);
                }
            }
        }
        let Some((ended, wanted)) = wanted else {
            continue;
        };
        if ended {
            for ptz in movable.values() {
                let _ = device.release_ptz(ptz).await;
            }
            return;
        }
        let result = match wanted {
            None => Ok(()),
            Some(Steer::Move {
                camera,
                motion,
                speed,
            }) => {
                let Some(ptz) = movable.get(&camera) else {
                    continue;
                };
                let known = all_known.entry(camera).or_default();
                let older = motion.has_older() && screen.moves_the_older_way(camera);
                let before = match older || known.proven {
                    true => None,
                    false => device.position(ptz).await.ok().flatten(),
                };
                let now = Instant::now();
                let mut m = Moving {
                    ptz,
                    motion,
                    speed,
                    way: if older { Way::Older } else { WAYS[known.way] },
                    since: now,
                    wake: now,
                    end: now + LONGEST,
                    before,
                };
                let started = m.start(&device, known).await;
                if started.is_ok() {
                    moving = Some(m);
                }
                started
            }
            Some(Steer::Preset { camera, index, .. }) => match movable.get(&camera) {
                Some(ptz) => device.go_to_preset(ptz, index).await,
                None => Ok(()),
            },
        };
        match result {
            Err(Error::Lost) => return,
            Err(e) => sink(Event::Notice(format!("The camera did not move: {e}"))),
            Ok(()) => {}
        }
    }
}

async fn find(device: &Device, cameras: u8, sink: &dyn Sink) -> BTreeMap<u8, Ptz> {
    sleep(PATIENCE).await;
    let mut movable = BTreeMap::new();
    for camera in 0..cameras {
        match device.ptz(camera).await {
            Ok(Some(ptz)) => {
                let presets = device.presets(&ptz).await.unwrap_or_default();
                movable.insert(camera, ptz);
                sink(Event::Movable { ptz, presets });
            }
            Ok(None) | Err(Error::Command { .. }) => {}
            // Waiting for each camera would hold up everything else.
            Err(_) => break,
        }
    }
    movable
}
