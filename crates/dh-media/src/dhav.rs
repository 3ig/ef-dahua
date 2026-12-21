//! Reader for the frame container used by live streams and recorded files.
//!
//! Written from `specs/media-dhav.md`.

use bytes::{Buf, Bytes, BytesMut};

const HEADER_LEN: usize = 24;
const TRAILER_LEN: usize = 8;

/// Largest frame accepted. The spec gives no maximum; this is our own bound,
/// well above any real key frame, so a corrupt length cannot stall the reader.
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

const MAGICS: [(&[u8; 4], &[u8; 4]); 2] = [(b"DHAV", b"dhav"), (b"ZLAV", b"zlav")];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    VideoKey,
    VideoDelta,
    Audio,
    /// Neither audio nor video; content not specified.
    Auxiliary,
    Other(u8),
}

impl FrameKind {
    fn from_byte(b: u8) -> Self {
        match b {
            0xFD => Self::VideoKey,
            0xFC => Self::VideoDelta,
            0xF0 => Self::Audio,
            0xF1 => Self::Auxiliary,
            other => Self::Other(other),
        }
    }

    pub fn is_sound(self) -> bool {
        self == Self::Audio
    }

    pub fn is_video(self) -> bool {
        matches!(self, Self::VideoKey | Self::VideoDelta)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    Mpeg4,
    H264,
    Mjpeg,
    H265,
    Unknown(u8),
}

impl VideoCodec {
    fn from_id(id: u8) -> Self {
        match id {
            0x01 => Self::Mpeg4,
            0x02 | 0x04 | 0x08 => Self::H264,
            0x03 => Self::Mjpeg,
            0x0C => Self::H265,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    PcmS8,
    PcmS16Le,
    MuLaw,
    ALaw,
    AdpcmMs,
    Aac,
    Mp2,
    Mp3,
    Unknown(u8),
}

impl AudioCodec {
    fn from_id(id: u8) -> Self {
        match id {
            0x07 => Self::PcmS8,
            0x0A | 0x16 => Self::MuLaw,
            0x0C | 0x10 => Self::PcmS16Le,
            0x0D => Self::AdpcmMs,
            0x0E => Self::ALaw,
            0x1A => Self::Aac,
            0x1F => Self::Mp2,
            0x21 => Self::Mp3,
            other => Self::Unknown(other),
        }
    }
}

fn sample_rate(index: u8) -> u32 {
    const RATES: [u32; 13] = [
        8000, 4000, 8000, 11025, 16000, 20000, 22050, 32000, 44100, 48000, 96000, 192000, 64000,
    ];
    RATES.get(index as usize).copied().unwrap_or(8000)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub channels: u8,
    pub codec: AudioCodec,
    pub sample_rate: u32,
}

/// Wall-clock time carried by a frame, to one second. Time zone unspecified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameDate {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl FrameDate {
    fn unpack(v: u32) -> Self {
        Self {
            second: (v & 0x3F) as u8,
            minute: ((v >> 6) & 0x3F) as u8,
            hour: ((v >> 12) & 0x1F) as u8,
            day: ((v >> 17) & 0x1F) as u8,
            month: ((v >> 22) & 0x0F) as u8,
            year: 2000 + ((v >> 26) & 0x3F) as u16,
        }
    }
}

/// Stream parameters found in a frame's extension records.
///
/// Records need not be on every frame; callers keep the most recent values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extensions {
    /// Image size in pixels.
    pub size: Option<(u16, u16)>,
    pub video_codec: Option<VideoCodec>,
    pub fps: Option<u8>,
    pub audio: Option<AudioFormat>,
    /// The payload is at least partly encrypted and cannot be decoded.
    pub encrypted: bool,
    /// False when an unrecognised record stopped parsing early.
    pub complete: bool,
}

impl Extensions {
    fn parse(mut ext: &[u8]) -> Self {
        let mut out = Self::default();
        while let Some(&tag) = ext.first() {
            let len = match tag {
                0x80 | 0x81 | 0x83 | 0x84 | 0x85 | 0x8B | 0x94 | 0x96 | 0xA0 | 0xB2 | 0xB4 => 4,
                0x82 | 0x8C | 0x9B | 0x88 | 0x91 | 0x92 | 0x93 | 0x95 | 0x9A | 0xB3 => 8,
                0xB5 => {
                    // Record length is not specified, so parsing stops here.
                    out.encrypted = true;
                    return out;
                }
                _ => return out,
            };
            if ext.len() < len {
                return out;
            }
            let r = &ext[..len];
            match tag {
                0x80 => out.size = Some((r[2] as u16 * 8, r[3] as u16 * 8)),
                0x81 => {
                    out.video_codec = Some(VideoCodec::from_id(r[2]));
                    out.fps = Some(r[3]);
                }
                0x82 => {
                    out.size = Some((
                        u16::from_le_bytes([r[4], r[5]]),
                        u16::from_le_bytes([r[6], r[7]]),
                    ))
                }
                0x83 => {
                    out.audio = Some(AudioFormat {
                        channels: r[1],
                        codec: AudioCodec::from_id(r[2]),
                        sample_rate: sample_rate(r[3]),
                    })
                }
                0x8C => {
                    out.audio = Some(AudioFormat {
                        channels: r[2],
                        codec: AudioCodec::from_id(r[3]),
                        sample_rate: sample_rate(r[4]),
                    })
                }
                _ => {}
            }
            ext = &ext[len..];
        }
        out.complete = true;
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub channel: u8,
    pub sequence: u32,
    pub date: FrameDate,
    /// 16-bit millisecond counter; wraps.
    pub millis: u16,
    pub extensions: Extensions,
    pub payload: Bytes,
}

/// Incremental frame reader.
///
/// Input is untrusted and may contain padding or garbage between frames, so
/// the reader never fails: it searches forward for the next frame whose header
/// and trailer agree, and counts what it had to discard.
#[derive(Debug, Default)]
pub struct DhavReader {
    skipped: u64,
}

impl DhavReader {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes discarded so far while looking for frames.
    pub fn skipped_bytes(&self) -> u64 {
        self.skipped
    }

    fn skip(&mut self, buf: &mut BytesMut, n: usize) {
        buf.advance(n);
        self.skipped += n as u64;
    }

    /// Take the next frame from the front of `buf`, or `None` if more bytes
    /// are needed.
    pub fn read(&mut self, buf: &mut BytesMut) -> Option<Frame> {
        loop {
            let found = buf
                .windows(4)
                .enumerate()
                .find_map(|(i, w)| MAGICS.iter().find(|(m, _)| w == *m).map(|m| (i, m.1)));
            let Some((start, trailer_magic)) = found else {
                // Keep a possible partial magic at the end.
                let keep = buf.len().min(3);
                self.skip(buf, buf.len() - keep);
                return None;
            };
            self.skip(buf, start);
            if buf.len() < HEADER_LEN {
                return None;
            }

            let total = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
            let ext_len = buf[22] as usize;
            if total < HEADER_LEN + ext_len + TRAILER_LEN || total > MAX_FRAME_LEN {
                self.skip(buf, 4);
                continue;
            }
            if buf.len() < total {
                return None;
            }
            let trailer = &buf[total - TRAILER_LEN..total];
            if &trailer[..4] != trailer_magic || trailer[4..] != buf[12..16] {
                self.skip(buf, 4);
                continue;
            }

            let mut frame = buf.split_to(total).freeze();
            let kind = FrameKind::from_byte(frame[4]);
            let channel = frame[6];
            let sequence = u32::from_le_bytes([frame[8], frame[9], frame[10], frame[11]]);
            let date = FrameDate::unpack(u32::from_le_bytes([
                frame[16], frame[17], frame[18], frame[19],
            ]));
            let millis = u16::from_le_bytes([frame[20], frame[21]]);
            let extensions = Extensions::parse(&frame[HEADER_LEN..HEADER_LEN + ext_len]);
            frame.advance(HEADER_LEN + ext_len);
            frame.truncate(frame.len() - TRAILER_LEN);
            return Some(Frame {
                kind,
                channel,
                sequence,
                date,
                millis,
                extensions,
                payload: frame,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(magic: &[u8; 4], kind: u8, seq: u32, ext: &[u8], payload: &[u8]) -> Vec<u8> {
        let total = (HEADER_LEN + ext.len() + payload.len() + TRAILER_LEN) as u32;
        // 2026-12-21 16:50:07
        let date: u32 = (26 << 26) | (12 << 22) | (21 << 17) | (16 << 12) | (50 << 6) | 7;
        let mut v = magic.to_vec();
        v.extend([kind, 0, 3, 0]);
        v.extend(seq.to_le_bytes());
        v.extend(total.to_le_bytes());
        v.extend(date.to_le_bytes());
        v.extend(500u16.to_le_bytes());
        v.push(ext.len() as u8);
        v.push(0);
        v.extend(ext);
        v.extend(payload);
        v.extend(magic.to_ascii_lowercase());
        v.extend(total.to_le_bytes());
        v
    }

    #[test]
    fn reads_a_video_frame_with_extensions() {
        let ext = [
            0x81, 0, 0x0C, 25, // H.265, 25 fps
            0x82, 0, 0, 0, 0x00, 0x0A, 0xA0, 0x05, // 2560 x 1440
            0x88, 1, 2, 3, 4, 5, 6, 7, // skipped
        ];
        let mut buf = BytesMut::from(&build(b"DHAV", 0xFD, 42, &ext, b"payload")[..]);
        let mut r = DhavReader::new();
        let f = r.read(&mut buf).unwrap();
        assert_eq!(f.kind, FrameKind::VideoKey);
        assert_eq!((f.channel, f.sequence, f.millis), (3, 42, 500));
        assert_eq!(
            f.date,
            FrameDate {
                year: 2026,
                month: 12,
                day: 21,
                hour: 16,
                minute: 50,
                second: 7
            }
        );
        assert_eq!(f.extensions.video_codec, Some(VideoCodec::H265));
        assert_eq!(f.extensions.fps, Some(25));
        assert_eq!(f.extensions.size, Some((2560, 1440)));
        assert!(f.extensions.complete && !f.extensions.encrypted);
        assert_eq!(&f.payload[..], b"payload");
        assert!(buf.is_empty());
        assert_eq!(r.skipped_bytes(), 0);
    }

    #[test]
    fn audio_records_and_rate_table() {
        let short = [0x83, 1, 0x0E, 4];
        let f = DhavReader::new()
            .read(&mut BytesMut::from(
                &build(b"DHAV", 0xF0, 1, &short, b"a")[..],
            ))
            .unwrap();
        assert_eq!(
            f.extensions.audio,
            Some(AudioFormat {
                channels: 1,
                codec: AudioCodec::ALaw,
                sample_rate: 16000
            })
        );
        let long = [0x8C, 0, 2, 0x1A, 9, 0, 0, 0];
        let f = DhavReader::new()
            .read(&mut BytesMut::from(
                &build(b"DHAV", 0xF0, 1, &long, b"a")[..],
            ))
            .unwrap();
        assert_eq!(
            f.extensions.audio,
            Some(AudioFormat {
                channels: 2,
                codec: AudioCodec::Aac,
                sample_rate: 48000
            })
        );
        assert_eq!(sample_rate(200), 8000);
    }

    #[test]
    fn unknown_and_encrypted_records_keep_the_payload_intact() {
        let ext = [0x81, 0, 0x02, 15, 0x7E, 9, 9, 9];
        let f = DhavReader::new()
            .read(&mut BytesMut::from(
                &build(b"DHAV", 0xFC, 1, &ext, b"xyz")[..],
            ))
            .unwrap();
        assert_eq!(f.extensions.video_codec, Some(VideoCodec::H264));
        assert!(!f.extensions.complete);
        assert_eq!(&f.payload[..], b"xyz");

        let ext = [0xB5, 0, 0, 0, 0, 0, 0, 0];
        let f = DhavReader::new()
            .read(&mut BytesMut::from(
                &build(b"DHAV", 0xFD, 1, &ext, b"xyz")[..],
            ))
            .unwrap();
        assert!(f.extensions.encrypted);
        assert_eq!(&f.payload[..], b"xyz");
    }

    #[test]
    fn skips_padding_and_false_magics_and_handles_split_input() {
        let mut bytes = vec![0xFF; 10];
        bytes.extend(b"DHAVjunk-that-is-not-a-frame-at-all!!");
        bytes.extend(build(b"DHAV", 0xFD, 1, &[], b"one"));
        bytes.extend([0xFF; 5]);
        bytes.extend(build(b"ZLAV", 0xFC, 2, &[], b"two"));

        // Feed one byte at a time: the reader must cope with any read boundary.
        let mut r = DhavReader::new();
        let mut buf = BytesMut::new();
        let mut got = Vec::new();
        for b in &bytes {
            buf.extend_from_slice(&[*b]);
            while let Some(f) = r.read(&mut buf) {
                got.push((f.sequence, f.payload));
            }
        }
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].0, &got[0].1[..]), (1, &b"one"[..]));
        assert_eq!((got[1].0, &got[1].1[..]), (2, &b"two"[..]));
        assert!(r.skipped_bytes() >= 15);
    }

    #[test]
    fn hostile_lengths_do_not_stall_or_panic() {
        let mut bad = build(b"DHAV", 0xFD, 1, &[], b"x");
        bad[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        bad.extend(build(b"DHAV", 0xFD, 2, &[], b"ok"));
        let mut buf = BytesMut::from(&bad[..]);
        let mut r = DhavReader::new();
        assert_eq!(r.read(&mut buf).unwrap().sequence, 2);

        let mut tiny = build(b"DHAV", 0xFD, 1, &[], b"");
        tiny[12..16].copy_from_slice(&5u32.to_le_bytes());
        let mut buf = BytesMut::from(&tiny[..]);
        assert!(DhavReader::new().read(&mut buf).is_none());
    }
}
