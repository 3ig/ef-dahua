//! Messages inside the pseudo-TCP link, which carry one channel ("realm") per
//! TCP connection to a device port.

use bytes::{Buf, BufMut, Bytes, BytesMut};

use crate::{DecodeError, Decoder, Encoder};

const HEADER_LEN: usize = 12;

/// Most channel data to put in one message, so that a message fits a packet.
pub const MAX_DATA: usize = 1280;

/// Largest data message accepted. The spec saw 1280; this bound is our own.
const MAX_ACCEPTED: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Data {
        realm: u32,
        data: Bytes,
    },
    /// Open a channel to a TCP port on the device.
    Bind {
        realm: u32,
        port: u16,
    },
    Connected {
        realm: u32,
    },
    Disconnected {
        realm: u32,
    },
    Heartbeat,
    /// Ask the relay for a sign value.
    SignRequest,
    Sign([u8; 4]),
    /// Present the sign value to the device on the direct link.
    SignPresent([u8; 4]),
    SignAccepted([u8; 4]),
    SignConfirm,
}

#[derive(Debug, Default)]
pub struct MuxCodec;

impl Encoder<Message> for MuxCodec {
    /// # Panics
    /// If channel data does not fit the 24-bit length field.
    fn encode(&mut self, msg: &Message, out: &mut BytesMut) {
        let mut put = |kind: u8, len: usize, realm: u32, data: &[u8]| {
            assert!(len < 1 << 24, "message data fits 24 bits");
            out.put_u32((u32::from(kind) << 24) | len as u32);
            out.put_u32(realm);
            out.put_u32(0);
            out.put_slice(data);
        };
        match msg {
            Message::Data { realm, data } => put(0x10, data.len(), *realm, data),
            Message::Bind { realm, port } => {
                let p = port.to_be_bytes();
                put(0x11, 0, *realm, &[0, 0, p[0], p[1], 127, 0, 0, 1]);
            }
            Message::Connected { realm } => put(0x12, 0, *realm, b"CONN"),
            Message::Disconnected { realm } => put(0x12, 0, *realm, b"DISC"),
            Message::Heartbeat => put(0x13, 0, 0, &[]),
            Message::SignRequest => put(0x17, 0, 0, &[]),
            Message::Sign(v) => put(0x18, 0, 0, v),
            Message::SignPresent(v) => put(0x19, 0, 0, v),
            Message::SignAccepted(v) => put(0x1A, 0, 0, v),
            Message::SignConfirm => put(0x1B, 0, 0, &[]),
        }
    }
}

impl Decoder for MuxCodec {
    type Frame = Message;

    fn decode(&mut self, buf: &mut BytesMut) -> Result<Option<Message>, DecodeError> {
        if buf.len() < HEADER_LEN {
            return Ok(None);
        }
        let kind = buf[0];
        let len = match kind {
            0x10 => u32::from_be_bytes([0, buf[1], buf[2], buf[3]]) as usize,
            0x11 => 8,
            0x12 | 0x18 | 0x19 | 0x1A => 4,
            0x13 | 0x17 | 0x1B => 0,
            // The length of an unknown message is unknown, so the stream
            // cannot be followed past it.
            _ => return Err(DecodeError::Malformed("unknown link message")),
        };
        if len > MAX_ACCEPTED {
            return Err(DecodeError::TooLarge {
                declared: len,
                limit: MAX_ACCEPTED,
            });
        }
        if buf.len() < HEADER_LEN + len {
            return Ok(None);
        }
        let realm = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
        buf.advance(HEADER_LEN);
        let data = buf.split_to(len).freeze();
        let word = || [data[0], data[1], data[2], data[3]];
        Ok(Some(match kind {
            0x10 => Message::Data { realm, data },
            0x11 => Message::Bind {
                realm,
                port: u16::try_from(u32::from_be_bytes(word()))
                    .map_err(|_| DecodeError::Malformed("port out of range"))?,
            },
            0x12 => match &data[..] {
                b"CONN" => Message::Connected { realm },
                b"DISC" => Message::Disconnected { realm },
                _ => return Err(DecodeError::Malformed("unknown channel state")),
            },
            0x13 => Message::Heartbeat,
            0x17 => Message::SignRequest,
            0x18 => Message::Sign(word()),
            0x19 => Message::SignPresent(word()),
            0x1A => Message::SignAccepted(word()),
            _ => Message::SignConfirm,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_across_any_split() {
        let all = [
            Message::Bind {
                realm: 9,
                port: 37777,
            },
            Message::Connected { realm: 9 },
            Message::Data {
                realm: 9,
                data: Bytes::from_static(b"hello"),
            },
            Message::Disconnected { realm: 9 },
            Message::Heartbeat,
            Message::SignRequest,
            Message::Sign([1, 2, 3, 4]),
            Message::SignPresent([1, 2, 3, 4]),
            Message::SignAccepted([0; 4]),
            Message::SignConfirm,
        ];
        let mut wire = BytesMut::new();
        all.iter().for_each(|m| MuxCodec.encode(m, &mut wire));
        assert_eq!(
            wire[..20],
            [0x11, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0x93, 0x91, 127, 0, 0, 1]
        );
        let (mut buf, mut got) = (BytesMut::new(), Vec::new());
        for b in wire {
            buf.put_u8(b);
            got.extend(MuxCodec.decode(&mut buf).unwrap());
        }
        assert_eq!(got, all);
    }

    #[test]
    fn unknown_or_oversized_is_an_error() {
        let mut b = BytesMut::from(&[0x55u8; 12][..]);
        assert!(MuxCodec.decode(&mut b).is_err());
        let mut b = BytesMut::from(&[0x10u8, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0][..]);
        assert!(MuxCodec.decode(&mut b).is_err());
    }
}
