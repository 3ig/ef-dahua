//! Lets other programs of this computer, such as a web browser, use a port of
//! the device.

use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio::time::sleep;

use crate::Session;

/// Why forwarding has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Nobody has used it for some time.
    Unused,
    /// The device can no longer be reached.
    Lost,
}

/// Pass every connection that `listener` gets on to a port of the device, until
/// there has been none for as long as `patience`.
///
/// All connections end with this future.
pub async fn forward(
    session: Arc<Session>,
    port: u16,
    listener: TcpListener,
    patience: Duration,
) -> End {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((mut here, _)) => {
                    let session = session.clone();
                    connections.spawn(async move {
                        // The other program sees a failure as a closed connection.
                        if let Ok(mut there) = session.open(port).await {
                            let _ = tokio::io::copy_bidirectional(&mut here, &mut there).await;
                        }
                    });
                }
                // Such as too many open files, which may pass.
                Err(_) => sleep(Duration::from_millis(200)).await,
            },
            Some(_) = connections.join_next() => {}
            () = session.lost() => return End::Lost,
            () = sleep(patience), if connections.is_empty() => return End::Unused,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, Credentials, Endpoint};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn passes_connections_on_until_unused() {
        let device = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = device.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = device.accept().await {
                tokio::spawn(async move {
                    let mut request = [0; 4];
                    s.read_exact(&mut request).await.unwrap();
                    s.write_all(b"page ").await.unwrap();
                    s.write_all(&request).await.unwrap();
                });
            }
        });
        let endpoint = Endpoint::Direct {
            host: "127.0.0.1".into(),
            port,
        };
        let credentials = Credentials {
            user: "admin".into(),
            password: "secret".into(),
        };
        let session = connect(&endpoint, &credentials, Duration::from_secs(2));
        let session = Arc::new(session.await.unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let here = listener.local_addr().unwrap();
        let patience = Duration::from_millis(300);
        let running = tokio::spawn(forward(session, port, listener, patience));
        let mut both = [
            TcpStream::connect(here).await.unwrap(),
            TcpStream::connect(here).await.unwrap(),
        ];
        // Open connections count as use, even when they are silent.
        sleep(patience * 2).await;
        assert!(!running.is_finished());
        for (s, name) in both.iter_mut().zip([b"one.", b"two."]) {
            s.write_all(name).await.unwrap();
            let mut answer = Vec::new();
            s.read_to_end(&mut answer).await.unwrap();
            assert_eq!(answer, [b"page ", &name[..]].concat());
        }
        drop(both);
        let end = tokio::time::timeout(Duration::from_secs(5), running).await;
        assert_eq!(end.unwrap().unwrap(), End::Unused);
    }
}
