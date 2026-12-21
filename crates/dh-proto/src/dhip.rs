//! Framed TCP transport for the JSON control channel.
//!
//! Written from `specs/dhip-rpc.md`, section "Frame header, framed TCP".

use bytes::{Buf, BufMut, Bytes, BytesMut};

use crate::{DecodeError, Decoder, Encoder};

/// Size of the fixed header in front of every frame.
pub const HEADER_LEN: usize = 32;

/// Largest reassembled message accepted from a device.
///
/// The spec gives no maximum, so this is a defensive bound of our own.
pub const MAX_MESSAGE_LEN: usize = 16 * 1024 * 1024;

const PREFIX: [u8; 8] = [0x20, 0x00, 0x00, 0x00, b'D', b'H', b'I', b'P'];

/// One complete control-channel message, after reassembly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Session id from the header; 0 before login.
    pub session: u32,
    /// Request id from the header; matches the JSON `id`.
    pub request_id: u32,
    /// The JSON text. May end with a line feed when sent by a device.
    pub body: Bytes,
}

struct Partial {
    session: u32,
    request_id: u32,
    total: usize,
    data: BytesMut,
}

/// Encoder and incremental decoder for framed messages.
#[derive(Default)]
pub struct DhipCodec {
    partial: Option<Partial>,
}

impl DhipCodec {
    pub fn new() -> Self {
        Self::default()
    }
}

fn u32_at(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

impl Decoder for DhipCodec {
    type Frame = Message;

    fn decode(&mut self, buf: &mut BytesMut) -> Result<Option<Message>, DecodeError> {
        loop {
            // Devices append a line feed after the JSON. Whether the header
            // lengths count it is an open question, so accept it in either
            // place: inside the body, or here between frames.
            while buf.first() == Some(&b'\n') {
                buf.advance(1);
            }
            if buf.len() < HEADER_LEN {
                return Ok(None);
            }
            if buf[..8] != PREFIX {
                return Err(DecodeError::BadHeader);
            }
            let frame_len = u32_at(buf, 16) as usize;
            let total = u32_at(buf, 24) as usize;
            if total > MAX_MESSAGE_LEN {
                return Err(DecodeError::TooLarge {
                    declared: total,
                    limit: MAX_MESSAGE_LEN,
                });
            }
            if frame_len > total {
                return Err(DecodeError::Malformed("frame longer than its message"));
            }
            if buf.len() < HEADER_LEN + frame_len {
                return Ok(None);
            }

            let session = u32_at(buf, 8);
            let request_id = u32_at(buf, 12);
            buf.advance(HEADER_LEN);
            let data = buf.split_to(frame_len);

            let mut partial = match self.partial.take() {
                Some(p) => p,
                None => Partial {
                    session,
                    request_id,
                    total,
                    data: BytesMut::with_capacity(frame_len),
                },
            };
            if partial.data.len() + frame_len > partial.total {
                return Err(DecodeError::Malformed("frames exceed the message length"));
            }
            partial.data.extend_from_slice(&data);

            if partial.data.len() == partial.total {
                return Ok(Some(Message {
                    session: partial.session,
                    request_id: partial.request_id,
                    body: partial.data.freeze(),
                }));
            }
            if frame_len == 0 {
                return Err(DecodeError::Malformed("empty continuation frame"));
            }
            self.partial = Some(partial);
        }
    }
}

impl Encoder<Message> for DhipCodec {
    /// Writes the message as a single frame.
    ///
    /// # Panics
    /// If the body is longer than `u32::MAX` bytes.
    fn encode(&mut self, msg: &Message, out: &mut BytesMut) {
        let len = u32::try_from(msg.body.len()).expect("message body fits in u32");
        out.reserve(HEADER_LEN + msg.body.len());
        out.put_slice(&PREFIX);
        out.put_u32_le(msg.session);
        out.put_u32_le(msg.request_id);
        out.put_u32_le(len);
        out.put_u32_le(0);
        out.put_u32_le(len);
        out.put_u32_le(0);
        out.put_slice(&msg.body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(session: u32, id: u32, data: &[u8], total: u32) -> Vec<u8> {
        let mut v = PREFIX.to_vec();
        v.extend(session.to_le_bytes());
        v.extend(id.to_le_bytes());
        v.extend((data.len() as u32).to_le_bytes());
        v.extend(0u32.to_le_bytes());
        v.extend(total.to_le_bytes());
        v.extend(0u32.to_le_bytes());
        v.extend(data);
        v
    }

    #[test]
    fn encode_then_decode_round_trips() {
        let msg = Message {
            session: 7,
            request_id: 3,
            body: Bytes::from_static(b"{\"id\":3}"),
        };
        let mut buf = BytesMut::new();
        DhipCodec::new().encode(&msg, &mut buf);
        assert_eq!(buf.len(), HEADER_LEN + 8);
        let got = DhipCodec::new().decode(&mut buf).unwrap().unwrap();
        assert_eq!(got, msg);
        assert!(buf.is_empty());
    }

    #[test]
    fn waits_for_more_bytes_without_consuming() {
        let bytes = frame(1, 2, b"{}", 2);
        let mut codec = DhipCodec::new();
        for cut in [0, 10, HEADER_LEN, HEADER_LEN + 1] {
            let mut buf = BytesMut::from(&bytes[..cut]);
            assert_eq!(codec.decode(&mut buf).unwrap(), None);
            assert_eq!(buf.len(), cut);
        }
    }

    #[test]
    fn two_frames_in_one_read_and_line_feed_between() {
        let mut bytes = frame(1, 2, b"{}", 2);
        bytes.push(b'\n');
        bytes.extend(frame(1, 3, b"[]\n", 3));
        let mut buf = BytesMut::from(&bytes[..]);
        let mut codec = DhipCodec::new();
        assert_eq!(&codec.decode(&mut buf).unwrap().unwrap().body[..], b"{}");
        let second = codec.decode(&mut buf).unwrap().unwrap();
        assert_eq!(second.request_id, 3);
        assert_eq!(&second.body[..], b"[]\n");
        assert_eq!(codec.decode(&mut buf).unwrap(), None);
    }

    #[test]
    fn reassembles_a_message_split_over_frames() {
        let mut bytes = frame(9, 4, b"{\"a\":", 7);
        bytes.extend(frame(0, 0, b"1}", 7));
        let mut buf = BytesMut::from(&bytes[..]);
        let got = DhipCodec::new().decode(&mut buf).unwrap().unwrap();
        assert_eq!(&got.body[..], b"{\"a\":1}");
        assert_eq!((got.session, got.request_id), (9, 4));
    }

    #[test]
    fn rejects_bad_input() {
        let mut codec = DhipCodec::new();
        let mut buf = BytesMut::from(&[0u8; HEADER_LEN][..]);
        assert_eq!(codec.decode(&mut buf), Err(DecodeError::BadHeader));

        let mut buf = BytesMut::from(&frame(0, 0, b"", u32::MAX)[..]);
        assert!(matches!(
            DhipCodec::new().decode(&mut buf),
            Err(DecodeError::TooLarge { .. })
        ));

        let mut bytes = frame(0, 0, b"abc", 3);
        bytes[24] = 2; // total shorter than the frame
        let mut buf = BytesMut::from(&bytes[..]);
        assert!(matches!(
            DhipCodec::new().decode(&mut buf),
            Err(DecodeError::Malformed(_))
        ));

        let mut buf = BytesMut::from(&frame(0, 0, b"", 5)[..]);
        assert!(matches!(
            DhipCodec::new().decode(&mut buf),
            Err(DecodeError::Malformed(_))
        ));
    }
}
