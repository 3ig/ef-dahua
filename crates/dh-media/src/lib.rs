//! Stream demux and decode.

// One place in `mp4` needs it.
#![deny(unsafe_code)]

pub mod clock;
pub mod decode;
pub mod dhav;
pub mod mp4;
pub mod sound;
