//! Byte-stream transports to a device.
//!
//! Everything above this crate sees one reliable, ordered byte stream and does
//! not care whether it is a direct TCP connection or a P2P tunnel.

#![forbid(unsafe_code)]

use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

/// How to reach a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// Reachable by address, on the LAN or through a forwarded port.
    Direct { host: String, port: u16 },
    /// Reachable only through the vendor P2P service, by serial number.
    P2p { serial: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("connection failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("timed out after {0:?}")]
    Timeout(Duration),
    #[error("{0} transport is not implemented yet")]
    Unsupported(&'static str),
}

/// A connected, bidirectional byte stream.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Open a byte stream to `endpoint`, giving up after `timeout`.
pub async fn connect(
    endpoint: &Endpoint,
    timeout: Duration,
) -> Result<Box<dyn Stream>, ConnectError> {
    match endpoint {
        Endpoint::Direct { host, port } => {
            let fut = TcpStream::connect((host.as_str(), *port));
            let stream = tokio::time::timeout(timeout, fut)
                .await
                .map_err(|_| ConnectError::Timeout(timeout))??;
            stream.set_nodelay(true)?;
            Ok(Box::new(stream))
        }
        // Blocked on specs/p2p-easy4ip.md.
        Endpoint::P2p { .. } => Err(ConnectError::Unsupported("P2P")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
        let mut s = connect(&ep, Duration::from_secs(2)).await.unwrap();
        s.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        s.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
    }

    #[tokio::test]
    async fn p2p_reports_unsupported() {
        let ep = Endpoint::P2p {
            serial: "TEST".into(),
        };
        let err = connect(&ep, Duration::from_secs(1)).await.err().unwrap();
        assert!(matches!(err, ConnectError::Unsupported(_)));
    }
}
