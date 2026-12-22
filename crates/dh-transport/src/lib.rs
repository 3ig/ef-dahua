//! Byte-stream transports to a device.
//!
//! Everything above this crate opens reliable, ordered byte streams to TCP
//! ports of the device, and does not care whether they are direct TCP
//! connections or channels of a P2P tunnel.

#![forbid(unsafe_code)]

pub mod forward;
pub mod p2p;

use std::fmt;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

/// Main service port of a device that was not configured otherwise.
pub const DEFAULT_SERVICE_PORT: u16 = 37777;

/// Port of the device's own web page, if it was not configured otherwise.
pub const DEFAULT_WEB_PORT: u16 = 80;

/// How to reach a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// Reachable by address, on the LAN or through a forwarded port.
    Direct { host: String, port: u16 },
    /// Reachable only through the vendor P2P service, by serial number.
    P2p {
        serial: String,
        /// Main service port, if the user set it by hand.
        port: Option<u16>,
    },
}

/// Device account. P2P needs it before any stream can be opened.
#[derive(Clone)]
pub struct Credentials {
    pub user: String,
    pub password: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("connection failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("timed out while {0}")]
    Timeout(&'static str),
    #[error("{0:?} is not a valid serial number")]
    BadSerial(String),
    #[error("the P2P service does not know this device, or it is offline")]
    DeviceOffline,
    /// Never retry automatically: devices lock accounts after a few refusals.
    #[error("the device refused the user name or password")]
    Refused,
    #[error("the P2P service answered {status} while {step}")]
    Service { step: &'static str, status: u16 },
    #[error("unexpected answer while {0}")]
    Protocol(&'static str),
    #[error("the device closed the channel to port {0}")]
    PortRefused(u16),
    #[error("the P2P link was lost")]
    LinkLost,
}

/// A connected, bidirectional byte stream.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

enum Route {
    Direct { host: String },
    P2p(p2p::Tunnel),
}

/// A reachable device, on which any number of streams can be opened.
pub struct Session {
    route: Route,
    service_port: u16,
    timeout: Duration,
}

impl Session {
    /// Main service port of the device.
    pub fn service_port(&self) -> u16 {
        self.service_port
    }

    /// The P2P tunnel, if the device is reached through one.
    pub fn tunnel(&self) -> Option<&p2p::Tunnel> {
        match &self.route {
            Route::P2p(t) => Some(t),
            Route::Direct { .. } => None,
        }
    }

    /// Port of the device's own web page.
    pub fn web_port(&self) -> u16 {
        let reported = self.tunnel().and_then(|t| t.ports().http);
        reported.unwrap_or(DEFAULT_WEB_PORT)
    }

    /// Completes when the P2P link is lost. Never does without one.
    pub async fn lost(&self) {
        match &self.route {
            Route::P2p(tunnel) => tunnel.lost().await,
            Route::Direct { .. } => std::future::pending().await,
        }
    }

    /// Open a stream to a TCP port of the device.
    ///
    /// Over P2P, shutting down the write side closes the whole channel, and
    /// losing the link shows up as end of stream.
    pub async fn open(&self, port: u16) -> Result<Box<dyn Stream>, ConnectError> {
        let fut = async {
            Ok::<Box<dyn Stream>, ConnectError>(match &self.route {
                Route::Direct { host } => {
                    let stream = TcpStream::connect((host.as_str(), port)).await?;
                    stream.set_nodelay(true)?;
                    Box::new(stream)
                }
                Route::P2p(tunnel) => Box::new(tunnel.open(port).await?),
            })
        };
        tokio::time::timeout(self.timeout, fut)
            .await
            .map_err(|_| ConnectError::Timeout("opening a stream to the device"))?
    }
}

/// Reach the device at `endpoint`.
///
/// For a direct endpoint nothing is sent until the first stream is opened.
/// `timeout` applies to this call and to each later [`Session::open`].
pub async fn connect(
    endpoint: &Endpoint,
    credentials: &Credentials,
    timeout: Duration,
) -> Result<Session, ConnectError> {
    let (route, service_port) = match endpoint {
        Endpoint::Direct { host, port } => (Route::Direct { host: host.clone() }, *port),
        Endpoint::P2p { serial, port } => {
            let config = p2p::Config::default();
            let fut = p2p::Tunnel::connect(&config, serial, *port, credentials);
            let tunnel = tokio::time::timeout(timeout, fut)
                .await
                .map_err(|_| ConnectError::Timeout("reaching the device over P2P"))??;
            let service = tunnel.ports().service;
            (Route::P2p(tunnel), service)
        }
    };
    Ok(Session {
        route,
        service_port,
        timeout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn credentials() -> Credentials {
        Credentials {
            user: "admin".into(),
            password: "secret".into(),
        }
    }

    #[tokio::test]
    async fn direct_connect_round_trips_bytes() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut b = [0u8; 4];
            s.read_exact(&mut b).await.unwrap();
            s.write_all(&b).await.unwrap();
        });
        let ep = Endpoint::Direct {
            host: "127.0.0.1".into(),
            port,
        };
        let session = connect(&ep, &credentials(), Duration::from_secs(2))
            .await
            .unwrap();
        let mut s = session.open(session.service_port()).await.unwrap();
        s.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        s.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
    }

    #[test]
    fn debug_output_hides_the_password() {
        assert!(!format!("{:?}", credentials()).contains("secret"));
    }
}
