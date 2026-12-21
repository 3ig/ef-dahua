//! Wire formats and authentication for the device protocols.
//!
//! This crate performs no I/O. Callers feed it bytes and take frames out, which
//! keeps every parser unit-testable and fuzzable. Each protocol module is
//! written from the matching document in `specs/` and nothing else.

#![forbid(unsafe_code)]

pub mod dhip;
pub mod dvrip;
pub mod p2p;
pub mod rpc;
pub mod time;

use bytes::BytesMut;

/// Errors raised while decoding bytes received from a device.
///
/// Device input is untrusted: decoders must return an error rather than panic
/// or allocate according to an unchecked length field.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DecodeError {
    #[error("bad magic or header")]
    BadHeader,
    #[error("declared length {declared} exceeds limit {limit}")]
    TooLarge { declared: usize, limit: usize },
    #[error("malformed payload: {0}")]
    Malformed(&'static str),
}

/// Incremental frame decoder.
///
/// `decode` consumes one complete frame from the front of `buf` if present.
/// It returns `Ok(None)` when more bytes are needed, leaving `buf` untouched.
pub trait Decoder {
    type Frame;
    fn decode(&mut self, buf: &mut BytesMut) -> Result<Option<Self::Frame>, DecodeError>;
}

/// Frame encoder, the inverse of [`Decoder`].
pub trait Encoder<F> {
    fn encode(&mut self, frame: &F, out: &mut BytesMut);
}
