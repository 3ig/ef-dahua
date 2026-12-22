//! Video decoding with FFmpeg, into pictures ready for display.

use ffmpeg_next as ffmpeg;

use ffmpeg::codec::{context::Context, decoder, threading, Id};
use ffmpeg::format::Pixel;
use ffmpeg::software::scaling::{Context as Scaler, Flags};
use ffmpeg::util::frame::Video;

use crate::dhav::VideoCodec;

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("video format {0:?} is not supported")]
    Unsupported(VideoCodec),
    #[error("video decoder: {0}")]
    Ffmpeg(#[from] ffmpeg::Error),
}

/// A decoded picture: 8-bit RGBA, rows without padding.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes one video stream.
pub struct VideoDecoder {
    codec: VideoCodec,
    decoder: decoder::Video,
    scalers: Vec<Scaler>,
    shape: Option<(u32, u32)>,
    /// Rather quick than smooth.
    quick: bool,
}

impl VideoDecoder {
    pub fn new(codec: VideoCodec) -> Result<Self, DecodeError> {
        ffmpeg::init()?;
        // Damaged frames are expected on a live stream, not worth a log line.
        ffmpeg::log::set_level(ffmpeg::log::Level::Quiet);
        let id = match codec {
            VideoCodec::H264 => Id::H264,
            VideoCodec::H265 => Id::HEVC,
            VideoCodec::Mpeg4 => Id::MPEG4,
            VideoCodec::Mjpeg => Id::MJPEG,
            VideoCodec::Unknown(_) => return Err(DecodeError::Unsupported(codec)),
        };
        let found = decoder::find(id).ok_or(DecodeError::Unsupported(codec))?;
        let mut context = Context::new_with_codec(found);
        // Every further thread delays the picture by one frame.
        context.set_threading(threading::Config {
            kind: threading::Type::Frame,
            count: 3,
        });
        let decoder = context.decoder().open_as(found)?.video()?;
        Ok(Self {
            codec,
            decoder,
            scalers: Vec::new(),
            shape: None,
            // Phones and TVs are much slower than computers.
            // Not for other processors: see the test of the quick way.
            quick: cfg!(all(
                target_os = "android",
                any(target_arch = "aarch64", target_arch = "arm")
            )),
        })
    }

    /// Make pictures in the shape of this size, not in that of the video, which
    /// may be squeezed.
    pub fn set_shape(&mut self, shape: Option<(u32, u32)>) {
        self.shape = shape.filter(|s| s.0 > 0 && s.1 > 0);
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    /// Decode one frame's data. `picture` is false to skip making a picture,
    /// which saves work when it would not be shown.
    ///
    /// The picture fits `max_size`, keeps its shape and is never enlarged. An
    /// error concerns this frame or a recent one; decoding can go on.
    pub fn decode(
        &mut self,
        data: &[u8],
        max_size: (u32, u32),
        picture: bool,
    ) -> Result<Option<Picture>, DecodeError> {
        // An error here can belong to an earlier frame, as several are decoded
        // at once, so pictures that are ready are taken all the same.
        let sent = self.decoder.send_packet(&ffmpeg::Packet::copy(data));
        match self.newest(max_size, picture)? {
            Some(p) => Ok(Some(p)),
            None => Ok(sent.map(|()| None)?),
        }
    }

    /// The last pictures still inside the decoder, at the end of a stream.
    pub fn finish(&mut self, max_size: (u32, u32)) -> Result<Option<Picture>, DecodeError> {
        self.decoder.send_eof()?;
        self.newest(max_size, true)
    }

    fn newest(&mut self, max: (u32, u32), picture: bool) -> Result<Option<Picture>, DecodeError> {
        let mut newest = None;
        let mut frame = Video::empty();
        while self.decoder.receive_frame(&mut frame).is_ok() {
            newest = Some(std::mem::replace(&mut frame, Video::empty()));
        }
        match newest {
            Some(f) if picture => self.convert(&f, max).map(Some),
            _ => Ok(None),
        }
    }

    fn convert(&mut self, frame: &Video, max: (u32, u32)) -> Result<Picture, DecodeError> {
        let size = (frame.width(), frame.height());
        let (mut width, mut height) = shown_size(size, self.shape, max);
        if self.quick {
            // The quick way to change the colours leaves out an odd last column.
            (width, height) = ((width & !1).max(2), (height & !1).max(2));
        }
        let from = (frame.format(), frame.width(), frame.height());
        let ends = self.scalers.first().zip(self.scalers.last());
        let current = ends.is_some_and(|(first, last)| {
            let (i, o) = (first.input(), last.output());
            (i.format, i.width, i.height) == from && (o.width, o.height) == (width, height)
        });
        if !current {
            self.scalers = scalers(from, (width, height), self.quick)?;
        }
        let mut out = Video::empty();
        for (i, scaler) in self.scalers.iter_mut().enumerate() {
            let mut next = Video::empty();
            scaler.run(if i == 0 { frame } else { &out }, &mut next)?;
            out = next;
        }
        let row = width as usize * 4;
        let mut rgba = Vec::with_capacity(row * height as usize);
        for line in out.data(0).chunks(out.stride(0)).take(height as usize) {
            rgba.extend_from_slice(&line[..row]);
        }
        Ok(Picture {
            width,
            height,
            rgba,
        })
    }
}

/// What changes the size and the colours of pictures. FFmpeg can do both in one step,
/// but on ARM processors one after the other takes less than half the time.
fn scalers(
    (format, w, h): (Pixel, u32, u32),
    (width, height): (u32, u32),
    quick: bool,
) -> Result<Vec<Scaler>, DecodeError> {
    let scaler = |w, h, to, flags| Scaler::get(format, w, h, to, width, height, flags);
    if !quick {
        return Ok(vec![scaler(w, h, Pixel::RGBA, Flags::BILINEAR)?]);
    }
    let mut steps = Vec::new();
    if (w, h) != (width, height) {
        steps.push(scaler(w, h, format, Flags::FAST_BILINEAR)?);
    }
    steps.push(scaler(width, height, Pixel::RGBA, Flags::FAST_BILINEAR)?);
    Ok(steps)
}

/// The picture of the last of some frames, of which the first is a key frame.
pub fn still<'a>(
    codec: VideoCodec,
    frames: impl IntoIterator<Item = &'a [u8]>,
    max_size: (u32, u32),
) -> Result<Option<Picture>, DecodeError> {
    let mut decoder = VideoDecoder::new(codec)?;
    let mut frames = frames.into_iter().peekable();
    let mut last = None;
    while let Some(frame) = frames.next() {
        let picture = frames.peek().is_none();
        // Damage may concern another frame than the wanted one.
        last = decoder.decode(frame, max_size, picture).ok().flatten();
    }
    Ok(decoder.finish(max_size)?.or(last))
}

/// The size of a picture after stretching it to a shape, without losing detail.
fn stretch(size: (u32, u32), shape: (u32, u32)) -> (u32, u32) {
    let [w, h, sw, sh] = [size.0, size.1, shape.0, shape.1].map(u64::from);
    let whole = |a: u64, b: u64| u32::try_from((a + b / 2) / b).unwrap_or(u32::MAX);
    if w * sh < h * sw {
        (whole(h * sw, sh), size.1)
    } else {
        (size.0, whole(w * sh, sw))
    }
}

/// The size of a picture that is shown within `max`, for a video that may have been
/// squeezed from another shape.
pub fn shown_size(video: (u32, u32), shape: Option<(u32, u32)>, max: (u32, u32)) -> (u32, u32) {
    fit(shape.map_or(video, |s| stretch(video, s)), max)
}

/// Largest size of the same shape as `size` within `max`, without enlarging.
fn fit(size: (u32, u32), max: (u32, u32)) -> (u32, u32) {
    let (w, h) = (u64::from(size.0.max(1)), u64::from(size.1.max(1)));
    let (mw, mh) = (u64::from(max.0.max(2)), u64::from(max.1.max(2)));
    if w <= mw && h <= mh {
        return (w as u32, h as u32);
    }
    let (fw, fh) = if w * mh > h * mw {
        (mw, h * mw / w)
    } else {
        (w * mh / h, mh)
    };
    (fw.max(1) as u32, fh.max(1) as u32)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(fit((2560, 1440), (1280, 1280)), (1280, 720));
        assert_eq!(fit((1440, 2560), (1280, 1280)), (720, 1280));
        assert_eq!(fit((320, 240), (1280, 720)), (320, 240));
        assert_eq!(fit((0, 0), (0, 0)), (1, 1));
        assert_eq!(stretch((704, 576), (2560, 1440)), (1024, 576));
        assert_eq!(stretch((640, 360), (1920, 1080)), (640, 360));
        assert_eq!(stretch((640, 480), (1440, 2560)), (640, 1138));
    }

    /// Cut an Annex B stream into pieces that each hold one picture. The
    /// synthetic streams have one slice per picture.
    pub(crate) fn pictures(data: &[u8], is_slice: impl Fn(u8) -> bool) -> Vec<&[u8]> {
        let mut starts: Vec<usize> = data
            .windows(3)
            .enumerate()
            .filter(|(_, w)| *w == [0, 0, 1])
            .map(|(i, _)| i)
            .collect();
        starts.push(data.len());
        let (mut out, mut from) = (Vec::new(), 0);
        for unit in starts.windows(2) {
            if is_slice(data[unit[0] + 3]) {
                out.push(&data[from..unit[1]]);
                from = unit[1];
            }
        }
        out
    }

    fn check(codec: VideoCodec, data: &[u8], is_slice: impl Fn(u8) -> bool) {
        let mut d = VideoDecoder::new(codec).unwrap();
        let parts = pictures(data, &is_slice);
        assert_eq!(parts.len(), 12);
        let mut shown = 0;
        // Garbage must not stop later frames from decoding.
        let _ = d.decode(&[1, 2, 3, 4, 5], (160, 160), true);
        for p in parts {
            if let Ok(Some(p)) = d.decode(p, (160, 160), true) {
                assert_eq!((p.width, p.height), (160, 120));
                assert_eq!(p.rgba.len(), 160 * 120 * 4);
                shown += 1;
            }
        }
        assert!(shown >= 9, "{shown}");
        let frames = pictures(data, &is_slice);
        let still_4 = still(codec, frames[..4].iter().copied(), (320, 240))
            .unwrap()
            .unwrap();
        let still_12 = still(codec, frames.iter().copied(), (320, 240))
            .unwrap()
            .unwrap();
        assert!(still_4 != still_12);
        let last = d.finish((320, 240)).unwrap().unwrap();
        assert_eq!((last.width, last.height), (320, 240));
        assert!(last == still_12);
        // The test pattern is colourful, and opaque.
        assert!(last.rgba.chunks(4).all(|p| p[3] == 255));
        assert!(last
            .rgba
            .chunks(4)
            .any(|p| p[0] > 200 && p[1] < 60 && p[2] < 60));
    }

    #[test]
    fn decodes_h264() {
        let data = include_bytes!("../tests/data/synthetic.h264");
        check(VideoCodec::H264, data, |b| matches!(b & 0x1F, 1 | 5));
    }

    #[test]
    fn decodes_h265() {
        let data = include_bytes!("../tests/data/synthetic.h265");
        check(VideoCodec::H265, data, |b| (b >> 1) & 0x3F < 32);
    }

    /// The mean difference of areas of 8 by 8 pixels. Single pixels differ more, because
    /// the quick way does not mix them, and each FFmpeg takes others.
    fn difference(a: &Picture, b: &Picture) -> f32 {
        let areas = |p: &Picture| {
            let across = p.width as usize / 8;
            let mut sums = vec![0u32; across * (p.height as usize / 8) * 3];
            for (i, pixel) in p.rgba.chunks(4).enumerate() {
                let (x, y) = (i % p.width as usize / 8, i / p.width as usize / 8);
                for (c, value) in pixel[..3].iter().enumerate() {
                    if let Some(sum) = sums.get_mut((y * across + x) * 3 + c) {
                        *sum += u32::from(*value);
                    }
                }
            }
            sums
        };
        let (a, b) = (areas(a), areas(b));
        let off: u32 = a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b)).sum();
        off as f32 / 64.0 / a.len() as f32
    }

    /// Only the Android app uses the quick way, on ARM processors. The FFmpeg that is
    /// built for Macs with Intel processors makes wrong pictures with it.
    #[test]
    #[cfg_attr(
        not(any(target_arch = "aarch64", target_arch = "arm")),
        ignore = "only used on ARM"
    )]
    fn the_quick_way_looks_the_same() {
        let data = include_bytes!("../tests/data/synthetic.h264");
        let last = |quick: bool, size: (u32, u32)| {
            let mut d = VideoDecoder::new(VideoCodec::H264).unwrap();
            d.quick = quick;
            for p in pictures(data, |b| matches!(b & 0x1F, 1 | 5)) {
                let _ = d.decode(p, size, true);
            }
            d.finish(size).unwrap().unwrap()
        };
        for size in [(320, 240), (200, 150), (160, 120)] {
            let (smooth, quick) = (last(false, size), last(true, size));
            assert_eq!((smooth.width, smooth.height), (quick.width, quick.height));
            assert!(quick.rgba.chunks(4).all(|p| p[3] == 255));
            let off = difference(&smooth, &quick);
            assert!(off < 10.0, "{size:?}: {off}");
            // It would notice wrong colours, and a picture in the wrong place.
            let mut wrong = quick.clone();
            wrong.rgba.chunks_mut(4).for_each(|p| p.swap(0, 2));
            assert!(difference(&smooth, &wrong) > 30.0);
            let mut wrong = quick.clone();
            wrong.rgba.rotate_right(4 * 16);
            assert!(difference(&smooth, &wrong) > 30.0);
        }
        let odd = last(true, (101, 75));
        assert_eq!((odd.width, odd.height), (100, 74));
    }

    #[test]
    fn unknown_codec_is_an_error() {
        assert!(VideoDecoder::new(VideoCodec::Unknown(9)).is_err());
    }
}
