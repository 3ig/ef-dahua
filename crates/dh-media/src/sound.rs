//! Sound decoding, into one channel of samples from -1 to 1.

use ffmpeg_next as ffmpeg;

use ffmpeg::codec::{context::Context, decoder, Id};
use ffmpeg::format::sample::{Sample, Type};
use ffmpeg::util::frame::Audio;

use crate::dhav::{AudioCodec, AudioFormat};

#[derive(Debug, thiserror::Error)]
pub enum SoundError {
    #[error("sound format {0:?} is not supported")]
    Unsupported(AudioCodec),
    #[error("sound decoder: {0}")]
    Ffmpeg(#[from] ffmpeg::Error),
}

enum How {
    /// Every sample stands for itself.
    Bytes(fn(u8) -> i16),
    Words,
    Decoder(decoder::Audio),
}

/// Decodes one sound stream.
pub struct SoundDecoder {
    format: AudioFormat,
    how: How,
}

impl SoundDecoder {
    pub fn new(format: AudioFormat) -> Result<Self, SoundError> {
        let id = match format.codec {
            AudioCodec::PcmS8 => {
                return Ok(Self::plain(format, How::Bytes(|b| i16::from(b as i8) << 8)))
            }
            AudioCodec::ALaw => return Ok(Self::plain(format, How::Bytes(a_law))),
            AudioCodec::MuLaw => return Ok(Self::plain(format, How::Bytes(mu_law))),
            AudioCodec::PcmS16Le => return Ok(Self::plain(format, How::Words)),
            AudioCodec::Aac => Id::AAC,
            AudioCodec::Mp2 => Id::MP2,
            AudioCodec::Mp3 => Id::MP3,
            other => return Err(SoundError::Unsupported(other)),
        };
        ffmpeg::init()?;
        ffmpeg::log::set_level(ffmpeg::log::Level::Quiet);
        let found = decoder::find(id).ok_or(SoundError::Unsupported(format.codec))?;
        let decoder = Context::new_with_codec(found).decoder().open_as(found)?;
        Ok(Self::plain(format, How::Decoder(decoder.audio()?)))
    }

    fn plain(format: AudioFormat, how: How) -> Self {
        Self { format, how }
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// Decode one frame's data. Returns the samples and how many make a second.
    pub fn decode(&mut self, data: &[u8]) -> (Vec<f32>, u32) {
        let scale = |s: i16| f32::from(s) / 32_768.0;
        let samples: Vec<f32> = match &mut self.how {
            How::Bytes(f) => data.iter().map(|b| scale(f(*b))).collect(),
            How::Words => data
                .chunks_exact(2)
                .map(|w| scale(i16::from_le_bytes([w[0], w[1]])))
                .collect(),
            How::Decoder(d) => return decode(d, data, self.format.sample_rate),
        };
        let channels = usize::from(self.format.channels.max(1));
        let mixed = samples.chunks(channels).map(average).collect();
        (mixed, self.format.sample_rate)
    }
}

fn average(samples: &[f32]) -> f32 {
    samples.iter().sum::<f32>() / samples.len() as f32
}

/// Damaged data gives fewer samples, or none.
fn decode(decoder: &mut decoder::Audio, data: &[u8], rate: u32) -> (Vec<f32>, u32) {
    let (mut out, mut rate) = (Vec::new(), rate);
    let _ = decoder.send_packet(&ffmpeg::Packet::copy(data));
    let mut frame = Audio::empty();
    while decoder.receive_frame(&mut frame).is_ok() {
        rate = frame.rate();
        // One channel is enough for a camera, and these formats keep them apart.
        match frame.format() {
            Sample::F32(Type::Planar) => out.extend_from_slice(frame.plane::<f32>(0)),
            Sample::I16(Type::Planar) => {
                let plane = frame.plane::<i16>(0);
                out.extend(plane.iter().map(|s| f32::from(*s) / 32_768.0));
            }
            _ => {}
        }
    }
    (out, rate)
}

/// ITU-T G.711.
fn a_law(byte: u8) -> i16 {
    let b = byte ^ 0x55;
    let (exponent, mantissa) = (i16::from(b >> 4 & 7), i16::from(b & 15));
    let size = match exponent {
        0 => (mantissa << 4) + 8,
        e => ((mantissa << 4) + 0x108) << (e - 1),
    };
    if b & 0x80 != 0 {
        size
    } else {
        -size
    }
}

/// ITU-T G.711.
fn mu_law(byte: u8) -> i16 {
    let b = !byte;
    let (exponent, mantissa) = (i16::from(b >> 4 & 7), i16::from(b & 15));
    let size = (((mantissa << 3) + 0x84) << exponent) - 0x84;
    if b & 0x80 != 0 {
        -size
    } else {
        size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(codec: AudioCodec, channels: u8) -> AudioFormat {
        AudioFormat {
            channels,
            codec,
            sample_rate: 8000,
        }
    }

    #[test]
    fn telephone_codes() {
        // Quietest and loudest values from the standard's tables.
        assert_eq!(
            [0xD5, 0x55, 0xAA, 0x2A].map(a_law),
            [8, -8, 32_256, -32_256]
        );
        assert_eq!(
            [0xFF, 0x7F, 0x80, 0x00].map(mu_law),
            [0, 0, 32_124, -32_124]
        );
    }

    #[test]
    fn plain_samples_are_mixed_to_one_channel() {
        let mut d = SoundDecoder::new(format(AudioCodec::PcmS16Le, 2)).unwrap();
        let (samples, rate) = d.decode(&[0, 0x40, 0, 0, 0, 0xC0, 0, 0xC0, 9]);
        assert_eq!((samples, rate), (vec![0.25, -0.5], 8000));
        let mut d = SoundDecoder::new(format(AudioCodec::PcmS8, 0)).unwrap();
        assert_eq!(d.decode(&[0x40]).0, [0.5]);
    }

    #[test]
    fn damaged_or_unknown_sound_is_harmless() {
        let mut d = SoundDecoder::new(format(AudioCodec::Aac, 1)).unwrap();
        assert!(d.decode(&[1, 2, 3]).0.is_empty());
        assert!(SoundDecoder::new(format(AudioCodec::AdpcmMs, 1)).is_err());
    }
}
