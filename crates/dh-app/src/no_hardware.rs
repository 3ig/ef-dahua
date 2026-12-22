//! Computers decode video with FFmpeg alone. This stands in for `hardware.rs`.

use std::sync::Arc;

use dh_media::dhav::VideoCodec;

use crate::engine::Sink;

pub enum Decoder {}
pub struct Failed;

pub fn given_back() -> u32 {
    0
}

impl Decoder {
    pub fn new(
        _camera: usize,
        _kind: VideoCodec,
        _size: Option<(u16, u16)>,
        _shape: Option<(u32, u32)>,
        _sink: &Arc<dyn Sink>,
    ) -> Option<Self> {
        None
    }

    pub fn codec(&self) -> VideoCodec {
        match *self {}
    }

    pub fn decode(&mut self, _data: &[u8], _show: bool, _full: bool) -> Result<bool, Failed> {
        match *self {}
    }
}
