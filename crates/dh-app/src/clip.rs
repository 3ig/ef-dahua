//! Saves part of a day's recordings as MP4 files, one for each camera.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use dh_client::{Device, Recording, Time};
use dh_media::dhav::{Frame, FrameKind, VideoCodec};
use dh_media::mp4::ClipWriter;
use tokio::sync::{mpsc, oneshot, watch};

use crate::engine::{stopped, Event, Sink};
use crate::player::{Cameras, Library, Reader, Zone};

/// How much faster than normal to fetch. If the device leaves out frames at
/// that speed, it is done again at normal speed.
const FAST: u8 = 4;

/// What to save. Times are the device's local time, within one day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    pub cameras: Cameras,
    pub from: Time,
    pub to: Time,
    /// Created if it does not exist.
    pub folder: PathBuf,
    /// Name of the device, for the file names.
    pub device: String,
}

/// The name of a file about one camera at a local time, without its extension.
pub fn file_name(device: &str, camera: u8, time: Time) -> String {
    let device: String = device
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    let device = device.trim().trim_start_matches('.');
    let time = time.local_text().replace(':', ".");
    format!("{device} Camera {} {time}", camera + 1)
        .trim()
        .to_owned()
}

/// How saving one camera ended, other than by being stopped.
struct Outcome {
    files: Vec<PathBuf>,
    problem: Option<String>,
}

/// Save a clip, and report progress and the result.
pub async fn save(
    device: Arc<Device>,
    clip: Arc<Clip>,
    stop: watch::Receiver<bool>,
    sink: Arc<dyn Sink>,
) {
    let mut library = Library::default();
    let errors = Arc::new(Mutex::new(Vec::new()));
    let noted = errors.clone();
    let note = move |event: Event| {
        if let Event::Day {
            camera,
            recordings: Err(e),
            ..
        } = event
        {
            let text = format!("Camera {}: {e}", camera + 1);
            noted.lock().expect("no panics").push(text);
        }
    };
    let day = clip.from.day_start();
    library
        .search(&device, clip.cameras, day, &stop, &note)
        .await;
    let mut problems = std::mem::take(&mut *errors.lock().expect("no panics"));
    let mut files = Vec::new();
    for camera in clip.cameras.iter() {
        let Some((zone, recordings)) = library.between(camera, clip.from, clip.to) else {
            continue; // the search has said why
        };
        if recordings.is_empty() {
            problems.push(format!("Camera {} has no recording then", camera + 1));
            continue;
        }
        let Some(outcome) =
            save_camera(&device, &clip, camera, zone, &recordings, &stop, &*sink).await
        else {
            return;
        };
        files.extend(outcome.files);
        problems.extend(
            outcome
                .problem
                .map(|p| format!("Camera {}: {p}", camera + 1)),
        );
    }
    if !*stop.borrow() {
        sink(Event::Saved { files, problems });
    }
}

/// Returns `None` if stopped.
async fn save_camera(
    device: &Device,
    clip: &Clip,
    camera: u8,
    zone: Zone,
    recordings: &[Recording],
    stop: &watch::Receiver<bool>,
    sink: &dyn Sink,
) -> Option<Outcome> {
    for times in [FAST, 1] {
        let (tx, rx) = mpsc::channel(100);
        let (done, result) = oneshot::channel();
        let (folder, name) = (
            clip.folder.clone(),
            file_name(&clip.device, camera, clip.from),
        );
        std::thread::spawn(move || {
            let _ = done.send(write(rx, &folder, &name));
        });
        let fetched = fetch(
            device,
            clip,
            camera,
            zone,
            recordings,
            times,
            stop.clone(),
            sink,
            &tx,
        )
        .await;
        let (end, problem) = match &fetched {
            Ok(Fetched::Stopped | Fetched::Skipping) => (Message::Discard, None),
            Ok(Fetched::All) => (Message::Complete, None),
            Err(e) => (Message::Incomplete, Some(e.clone())),
        };
        let _ = tx.send(end).await;
        let written = result.await;
        match fetched {
            Ok(Fetched::Stopped) => return None,
            Ok(Fetched::Skipping) => continue,
            _ => {}
        }
        return Some(match written {
            Ok(Ok(files)) => Outcome { files, problem },
            Ok(Err(e)) => Outcome {
                files: Vec::new(),
                problem: problem.or(Some(e)),
            },
            Err(_) => Outcome {
                files: Vec::new(),
                problem: Some("The file could not be written".into()),
            },
        });
    }
    None // not reached: nothing counts as skipping at normal speed
}

#[derive(Clone, Copy)]
enum Fetched {
    All,
    Stopped,
    /// The device leaves out frames at this speed.
    Skipping,
}

/// Read the recordings from the device and pass them on to the writer.
#[allow(clippy::too_many_arguments)]
async fn fetch(
    device: &Device,
    clip: &Clip,
    camera: u8,
    zone: Zone,
    recordings: &[Recording],
    times: u8,
    mut stop: watch::Receiver<bool>,
    sink: &dyn Sink,
    writer: &mpsc::Sender<Message>,
) -> Result<Fetched, String> {
    let (from, to) = (clip.from.0 * 1000, clip.to.0 * 1000);
    let mut percent = -1;
    for recording in recordings {
        let open = Reader::open(device, recording, zone.to_device(clip.from), zone, times);
        let mut reader = tokio::select! {
            r = open => r?,
            () = stopped(&mut stop) => return Ok(Fetched::Stopped),
        };
        let mut sequence: Option<u32> = None;
        let result = 'recording: loop {
            let frames = tokio::select! {
                f = reader.next() => f,
                () = stopped(&mut stop) => break Ok(Fetched::Stopped),
            };
            let frames = match frames {
                Ok(Some(f)) => f,
                Ok(None) => {
                    let missing = reader.end.min(to) - reader.last;
                    if !reader.ended && missing > 3_000 {
                        break Err("The video was interrupted".into());
                    }
                    break Ok(Fetched::All);
                }
                Err(e) => break Err(e),
            };
            for (time, frame) in frames {
                if time >= to {
                    break 'recording Ok(Fetched::All);
                }
                let next = frame.sequence.wrapping_add(1);
                if times > 1 && sequence.is_some_and(|s| s != frame.sequence) {
                    break 'recording Ok(Fetched::Skipping);
                }
                sequence = Some(next);
                if writer.send(Message::Frame(time, frame)).await.is_err() {
                    // The writer has given up and will say why.
                    break 'recording Ok(Fetched::All);
                }
            }
            let now = ((reader.last - from) * 100 / (to - from).max(1)).clamp(0, 100);
            if now != percent {
                percent = now;
                sink(Event::Saving {
                    camera,
                    part: now as f32 / 100.0,
                });
            }
        };
        reader.stop().await;
        match result? {
            Fetched::All => {}
            other => return Ok(other),
        }
    }
    Ok(Fetched::All)
}

enum Message {
    Frame(i64, Frame),
    Complete,
    /// Keep what there is, marked as incomplete. The same happens if the
    /// channel closes without a last message.
    Incomplete,
    Discard,
}

/// Write frames to a file, or to several if the video format changes.
fn write(
    mut messages: mpsc::Receiver<Message>,
    folder: &Path,
    name: &str,
) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("Could not create the folder {}: {e}", folder.display()))?;
    let failed = |e: dh_media::mp4::WriteError| format!("Could not write the file: {e}");
    let mut files = Vec::new();
    let mut current: Option<ClipWriter> = None;
    let mut format: Option<(VideoCodec, (u16, u16))> = None;
    let end = loop {
        let (time, frame) = match messages.blocking_recv() {
            Some(Message::Frame(time, frame)) => (time, frame),
            Some(end) => break end,
            None => break Message::Incomplete,
        };
        let key = frame.kind == FrameKind::VideoKey;
        if frame.extensions.encrypted {
            if let Some(w) = current.take() {
                w.discard();
            }
            return Err("The video is encrypted, which is not supported".into());
        }
        if let (true, Some(codec)) = (key, frame.extensions.video_codec) {
            let new = (codec, frame.extensions.size.unwrap_or_default());
            if format != Some(new) {
                if let Some(w) = current.take() {
                    files.push(w.finish().map_err(failed)?);
                }
                let path = free_name(folder, name, "mp4");
                current = Some(ClipWriter::new(&path, codec, &frame.payload).map_err(failed)?);
                format = Some(new);
            }
        }
        // Nothing can be shown before the first key frame.
        if let Some(w) = &mut current {
            if let Err(e) = w.write(time, key, &frame.payload) {
                if let Some(w) = current.take() {
                    w.discard();
                }
                return Err(failed(e));
            }
        }
    };
    match end {
        Message::Discard => {
            if let Some(w) = current {
                w.discard();
            }
            for file in files {
                let _ = std::fs::remove_file(file);
            }
            return Ok(Vec::new());
        }
        _ => {
            if let Some(w) = current {
                files.push(w.finish().map_err(failed)?);
            }
        }
    }
    if files.is_empty() {
        return Err("The device sent no usable video".into());
    }
    if !matches!(end, Message::Complete) {
        for file in &mut files {
            let new = free_name(folder, &format!("{name} (incomplete)"), "mp4");
            if std::fs::rename(&*file, &new).is_ok() {
                *file = new;
            }
        }
    }
    Ok(files)
}

/// A file name that is not in use.
pub fn free_name(folder: &Path, name: &str, extension: &str) -> PathBuf {
    let numbered = (2..).map(|n| folder.join(format!("{name} ({n}).{extension}")));
    std::iter::once(folder.join(format!("{name}.{extension}")))
        .chain(numbered)
        .find(|p| !p.exists())
        .expect("the numbers do not run out")
}

/// Read a time of day: `12:30` or `12:30:15`. Returns seconds.
pub fn parse_time(text: &str) -> Option<i64> {
    let parts: Option<Vec<i64>> = text
        .trim()
        .split([':', '.'])
        .map(|p| p.parse::<u8>().ok().map(i64::from))
        .collect();
    let (h, m, s) = match parts?[..] {
        [h, m] => (h, m, 0),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    let valid = (h < 24 && m < 60 && s < 60) || (h, m, s) == (24, 0, 0);
    valid.then_some(h * 3600 + m * 60 + s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_names() {
        assert_eq!(parse_time("12:30"), Some(45_000));
        assert_eq!(parse_time(" 7:05:09 "), Some(25_509));
        assert_eq!(parse_time("24:00"), Some(86_400));
        for bad in ["", "12", "25:00", "12:60", "24:00:01", "-1:00", "1:2:3:4"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
        assert_eq!(
            file_name("../Home: garden", 2, Time::new(2026, 12, 21, 29_100)),
            "-Home- garden Camera 3 2026-12-21 08.05.00"
        );
    }
}
