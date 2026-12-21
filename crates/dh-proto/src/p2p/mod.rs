//! Reaching a device by serial number. Written from `specs/p2p-easy4ip.md`.
//!
//! - [`cloud`]: requests to the cloud service, signing, device authentication
//! - [`probe`]: hole-punching probes
//! - [`ptcp`]: the reliable stream over UDP
//! - [`mux`]: messages and channels inside that stream

pub mod cloud;
pub mod mux;
pub mod probe;
pub mod ptcp;
