//! High-level device API: login, live view, playback, configuration, events.
//!
//! Blocked on `specs/dhip-rpc.md`; only the shape of a device handle exists.

#![forbid(unsafe_code)]

pub use dh_transport::Endpoint;

/// A device the user has added, before any connection is made.
#[derive(Debug, Clone)]
pub struct DeviceAddress {
    pub endpoint: Endpoint,
    pub username: String,
}
