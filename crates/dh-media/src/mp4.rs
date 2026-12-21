//! Writes video to MP4 files as it was recorded, without encoding it again.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use ffmpeg_next as ffmpeg;

use ffmpeg::codec::{packet::Flags, Id, Parameters};
use ffmpeg::format::context::Output;
use ffmpeg::{Packet, Rational};

use crate::dhav::VideoCodec;

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("video format {0:?} cannot be saved")]
    Unsupported(VideoCodec),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Ffmpeg(#[from] ffmpeg::Error),
}

const MILLIS: Rational = Rational(1, 1000);
/// A longer time between two frames is a gap in the recording, in milliseconds.
const GAP: i64 = 2_000;
/// Used where the recording does not tell how long a frame is shown.
const USUAL_STEP: i64 = 40;

/// One MP4 file with one video. It has a `.part` name until it is finished.
pub struct ClipWriter {
    path: PathBuf,
    part: PathBuf,
    out: Output,
    /// Time of the previous frame, as given and in the file.
    last: Option<(i64, i64)>,
    /// The time that is the start of the file, less the gaps left out.
    zero: i64,
}

impl ClipWriter {
    /// Start a file. `key` is the first frame, which must be a key frame.
    pub fn new(path: &Path, codec: VideoCodec, key: &[u8]) -> Result<Self, WriteError> {
        ffmpeg::init()?;
        ffmpeg::log::set_level(ffmpeg::log::Level::Quiet);
        let mut parameters = probe(codec, key)?;
        if codec == VideoCodec::H265 {
            set_tag(&mut parameters, *b"hvc1");
        }
        let mut part = path.as_os_str().to_owned();
        part.push(".part");
        let part = PathBuf::from(part);
        let mut out = ffmpeg::format::output_as(&part, "mp4")?;
        {
            let mut stream = out.add_stream(ffmpeg::encoder::find(Id::None))?;
            stream.set_parameters(parameters);
            stream.set_time_base(MILLIS);
        }
        let mut writer = Self {
            path: path.to_owned(),
            part,
            out,
            last: None,
            zero: 0,
        };
        if let Err(e) = writer.out.write_header() {
            writer.discard();
            return Err(e.into());
        }
        Ok(writer)
    }

    /// Add a frame with its time in milliseconds, on any scale. Gaps in the
    /// recording are left out.
    pub fn write(&mut self, time: i64, key: bool, data: &[u8]) -> Result<(), WriteError> {
        let position = match self.last {
            None => {
                self.zero = time;
                0
            }
            Some((last, position)) => {
                if time - last > GAP {
                    self.zero += time - last - USUAL_STEP;
                }
                (time - self.zero).max(position + 1)
            }
        };
        self.last = Some((time, position));
        let mut packet = Packet::copy(data);
        packet.set_stream(0);
        packet.set_flags(if key { Flags::KEY } else { Flags::empty() });
        packet.set_pts(Some(position));
        packet.set_dts(Some(position));
        // Counts only for the last frame, which would not be shown without.
        packet.set_duration(USUAL_STEP);
        let base = self.out.stream(0).map_or(MILLIS, |s| s.time_base());
        packet.rescale_ts(MILLIS, base);
        packet.write_interleaved(&mut self.out)?;
        Ok(())
    }

    /// Complete the file, and return its name.
    pub fn finish(mut self) -> Result<PathBuf, WriteError> {
        self.out.write_trailer()?;
        let Self {
            path, part, out, ..
        } = self;
        drop(out); // closes the file
        std::fs::rename(part, &path)?;
        Ok(path)
    }

    /// Delete what was written.
    pub fn discard(self) {
        let Self { part, out, .. } = self;
        drop(out);
        let _ = std::fs::remove_file(part);
    }
}

/// Have FFmpeg read the picture size and decoder settings from a key frame. It
/// does that only for files.
fn probe(codec: VideoCodec, key: &[u8]) -> Result<Parameters, WriteError> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let extension = match codec {
        VideoCodec::H264 => "h264",
        VideoCodec::H265 => "h265",
        _ => return Err(WriteError::Unsupported(codec)),
    };
    let name = format!(
        "ef-dahua-{}-{}.{extension}",
        std::process::id(),
        COUNT.fetch_add(1, Relaxed)
    );
    let file = std::env::temp_dir().join(name);
    std::fs::write(&file, key)?;
    let found = ffmpeg::format::input(&file).map(|i| i.stream(0).map(|s| s.parameters()));
    let _ = std::fs::remove_file(&file);
    found?.ok_or(WriteError::Unsupported(codec))
}

/// Set how the format is named in the file. Apple's players do not accept the
/// name that FFmpeg gives H.265 by default.
#[allow(unsafe_code)]
fn set_tag(parameters: &mut Parameters, tag: [u8; 4]) {
    // SAFETY: the pointer is valid for as long as `parameters`, which is
    // borrowed exclusively here, and the field is a plain number.
    unsafe {
        (*parameters.as_mut_ptr()).codec_tag = u32::from_le_bytes(tag);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::tests::pictures;

    fn check(codec: VideoCodec, data: &[u8], is_slice: impl Fn(u8) -> bool, tag: &[u8]) {
        let frames = pictures(data, is_slice);
        let folder = std::env::temp_dir().join(format!("ef-dahua-test-{codec:?}"));
        let _ = std::fs::remove_dir_all(&folder); // from an earlier failure
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("clip.mp4");
        let mut w = ClipWriter::new(&path, codec, frames[0]).unwrap();
        assert!(!path.exists(), "only once it is complete");
        // An hour is missing in the middle, and one time is repeated.
        let times = [0, 40, 80, 120, 120, 200, 3_600_000, 3_600_040, 3_600_080];
        for (i, time) in times.iter().enumerate() {
            w.write(1_000_000 + time, i == 0, frames[i]).unwrap();
        }
        assert_eq!(w.finish().unwrap(), path);

        let mut input = ffmpeg::format::input(&path).unwrap();
        let base = input.stream(0).unwrap().time_base();
        let times: Vec<i64> = input
            .packets()
            .map(|(_, p)| p.pts().unwrap() * 1000 * i64::from(base.0) / i64::from(base.1))
            .collect();
        assert_eq!(times, [0, 40, 80, 120, 121, 200, 240, 280, 320]);
        let length = input.duration() * 1000 / i64::from(ffmpeg::ffi::AV_TIME_BASE);
        assert_eq!(length, 360, "with the last frame");
        drop(input); // Windows does not delete open files
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.windows(4).any(|w| w == tag));

        let w = ClipWriter::new(&folder.join("other.mp4"), codec, frames[0]).unwrap();
        w.discard();
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn writes_h264() {
        let data = include_bytes!("../tests/data/synthetic.h264");
        check(
            VideoCodec::H264,
            data,
            |b| matches!(b & 0x1F, 1 | 5),
            b"avc1",
        );
    }

    #[test]
    fn writes_h265() {
        let data = include_bytes!("../tests/data/synthetic.h265");
        check(VideoCodec::H265, data, |b| (b >> 1) & 0x3F < 32, b"hvc1");
    }

    #[test]
    fn unusable_input_is_an_error() {
        let path = std::env::temp_dir().join("ef-dahua-never.mp4");
        assert!(ClipWriter::new(&path, VideoCodec::Mjpeg, b"x").is_err());
        assert!(ClipWriter::new(&path, VideoCodec::H264, b"not video").is_err());
        assert!(!path.exists());
    }
}
