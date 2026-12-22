//! One pseudo-TCP link and its channels, driven by a background task.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use dh_proto::p2p::mux::{Message, MuxCodec, MAX_DATA};
use dh_proto::p2p::probe::Probe;
use dh_proto::p2p::ptcp::Ptcp;
use dh_proto::{Decoder, Encoder};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::Identity;
use crate::ConnectError;

const HEARTBEAT: Duration = Duration::from_secs(5);
/// Both sides send heartbeats, so a longer silence means the peer is gone.
const DEAD_AFTER: Duration = Duration::from_secs(30);
const CHANNEL_BUFFER: usize = 64 * 1024;
/// Received data waiting for its readers. Beyond this the link stops reading,
/// which slows the device down. The protocol has no flow control per channel,
/// so a reader that stops reading eventually stalls its whole link.
const MAX_UNREAD: usize = 4 * 1024 * 1024;

type SignReply = oneshot::Sender<[u8; 4]>;
type OpenReply = oneshot::Sender<Result<DuplexStream, ConnectError>>;

enum Command {
    RequestSign(SignReply),
    PresentSign([u8; 4], oneshot::Sender<()>),
    Open(u16, OpenReply),
}

/// Handle to a link. The link ends once all handles and channels are gone.
#[derive(Clone)]
pub(super) struct Link {
    commands: mpsc::Sender<Command>,
    stray: Arc<AtomicUsize>,
}

impl Link {
    /// Start a link to `peer`. `identity` answers late probes from the peer,
    /// and `keep` is another link to hold open for as long as this one runs.
    pub fn start(
        socket: UdpSocket,
        peer: SocketAddr,
        identity: Option<Identity>,
        keep: Option<Link>,
    ) -> Self {
        let (commands, command_rx) = mpsc::channel(16);
        let (outgoing, outgoing_rx) = mpsc::channel(64);
        let stray = Arc::<AtomicUsize>::default();
        let driver = Driver {
            stray: stray.clone(),
            socket,
            peer,
            identity,
            _keep: keep,
            ptcp: Ptcp::new(),
            incoming: BytesMut::new(),
            channels: HashMap::new(),
            opening: HashMap::new(),
            sign_requested: None,
            sign_presented: None,
            outgoing,
            unread: Arc::default(),
            drained: Arc::default(),
            started: Instant::now(),
            last_heard: Instant::now(),
        };
        tokio::spawn(driver.run(command_rx, outgoing_rx));
        Self { commands, stray }
    }

    /// Bytes received for channels that are not open.
    pub fn stray_bytes(&self) -> usize {
        self.stray.load(Ordering::Relaxed)
    }

    /// Completes when the link has ended.
    pub async fn lost(&self) {
        self.commands.closed().await;
    }

    async fn call<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Result<T, ConnectError> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(make(tx))
            .await
            .map_err(|_| ConnectError::LinkLost)?;
        rx.await.map_err(|_| ConnectError::LinkLost)
    }

    pub async fn request_sign(&self) -> Result<[u8; 4], ConnectError> {
        self.call(Command::RequestSign).await
    }

    pub async fn present_sign(&self, sign: [u8; 4]) -> Result<(), ConnectError> {
        self.call(|tx| Command::PresentSign(sign, tx)).await
    }

    pub async fn open(&self, port: u16) -> Result<DuplexStream, ConnectError> {
        self.call(|tx| Command::Open(port, tx)).await?
    }
}

struct Channel {
    to_user: mpsc::UnboundedSender<Bytes>,
    reader: AbortHandle,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

struct Driver {
    stray: Arc<AtomicUsize>,
    socket: UdpSocket,
    peer: SocketAddr,
    identity: Option<Identity>,
    _keep: Option<Link>,
    ptcp: Ptcp,
    incoming: BytesMut,
    channels: HashMap<u32, Channel>,
    opening: HashMap<u32, (u16, OpenReply)>,
    sign_requested: Option<SignReply>,
    sign_presented: Option<oneshot::Sender<()>>,
    /// Data from channel users; `None` when a user closed the channel.
    outgoing: mpsc::Sender<(u32, Option<Bytes>)>,
    unread: Arc<AtomicUsize>,
    drained: Arc<Notify>,
    started: Instant,
    last_heard: Instant,
}

impl Driver {
    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Command>,
        mut outgoing: mpsc::Receiver<(u32, Option<Bytes>)>,
    ) {
        let drained = self.drained.clone();
        let mut buf = vec![0u8; 65536];
        let mut heartbeat = tokio::time::interval(HEARTBEAT);
        let mut handles_gone = false;
        loop {
            for packet in self.ptcp.poll(self.now()) {
                // A lost datagram is recovered like any other loss.
                let _ = self.socket.send_to(&packet, self.peer).await;
            }
            let dead = self.last_heard + DEAD_AFTER;
            let idle = handles_gone && self.channels.is_empty() && self.opening.is_empty();
            if self.ptcp.is_closed() || Instant::now() >= dead || idle {
                return;
            }
            let wake = match self.ptcp.next_timeout() {
                Some(ms) => dead.min(self.started + Duration::from_millis(ms)),
                None => dead,
            };
            tokio::select! {
                received = self.socket.recv_from(&mut buf) => {
                    // Errors here report an earlier send, e.g. "unreachable".
                    if let Ok((n, from)) = received {
                        self.datagram(&buf[..n], from).await;
                    }
                    // Take what else has arrived before acknowledging.
                    for _ in 0..32 {
                        let Ok((n, from)) = self.socket.try_recv_from(&mut buf) else { break };
                        self.datagram(&buf[..n], from).await;
                    }
                }
                command = commands.recv(), if !handles_gone => match command {
                    Some(c) => self.command(c),
                    None => handles_gone = true,
                },
                Some((realm, data)) = outgoing.recv(), if self.ptcp.can_write() => {
                    self.user_data(realm, data);
                }
                _ = heartbeat.tick() => self.send(&Message::Heartbeat),
                () = drained.notified() => {}
                () = tokio::time::sleep_until(wake) => {}
            }
            if !self.deliver() {
                return;
            }
        }
    }

    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn send(&mut self, message: &Message) {
        let mut out = BytesMut::new();
        MuxCodec.encode(message, &mut out);
        self.ptcp.write(&out);
    }

    async fn datagram(&mut self, data: &[u8], from: SocketAddr) {
        if from == self.peer && data.starts_with(b"PTCP") {
            self.last_heard = Instant::now();
            self.ptcp.handle(self.now(), data);
        } else if let (Some(id), Some(probe)) = (&self.identity, Probe::decode(data)) {
            if let Some(answer) = id.answer(&probe, from) {
                let _ = self.socket.send_to(&answer, from).await;
            }
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::RequestSign(reply) => {
                self.sign_requested = Some(reply);
                self.send(&Message::SignRequest);
            }
            Command::PresentSign(sign, reply) => {
                self.sign_presented = Some(reply);
                self.send(&Message::SignPresent(sign));
            }
            Command::Open(port, reply) => {
                let realm = loop {
                    let r = rand::random::<u32>();
                    if r != 0 && !self.channels.contains_key(&r) && !self.opening.contains_key(&r) {
                        break r;
                    }
                };
                self.opening.insert(realm, (port, reply));
                self.send(&Message::Bind { realm, port });
            }
        }
    }

    fn user_data(&mut self, realm: u32, data: Option<Bytes>) {
        if !self.channels.contains_key(&realm) {
            return;
        }
        match data {
            Some(data) => self.send(&Message::Data { realm, data }),
            None => {
                self.channels.remove(&realm);
                self.send(&Message::Disconnected { realm });
            }
        }
    }

    /// Process received messages. False if the stream cannot be followed.
    fn deliver(&mut self) -> bool {
        if self.unread.load(Ordering::Acquire) >= MAX_UNREAD {
            return true;
        }
        self.incoming.unsplit(self.ptcp.read());
        loop {
            match MuxCodec.decode(&mut self.incoming) {
                Ok(Some(m)) => self.message(m),
                Ok(None) => return true,
                Err(_) => return false,
            }
        }
    }

    fn message(&mut self, message: Message) {
        match message {
            Message::Data { realm, data } => {
                if let Some(c) = self.channels.get(&realm) {
                    let n = data.len();
                    self.unread.fetch_add(n, Ordering::AcqRel);
                    if c.to_user.send(data).is_err() {
                        self.unread.fetch_sub(n, Ordering::AcqRel);
                    }
                } else {
                    self.stray.fetch_add(data.len(), Ordering::Relaxed);
                }
            }
            Message::Connected { realm } => {
                if let Some((_, reply)) = self.opening.remove(&realm) {
                    let (user, ours) = tokio::io::duplex(CHANNEL_BUFFER);
                    let channel = self.start_channel(realm, ours);
                    // If the caller has given up, `user` is dropped here and
                    // the reader task then reports the channel as closed.
                    self.channels.insert(realm, channel);
                    let _ = reply.send(Ok(user));
                }
            }
            Message::Disconnected { realm } => {
                if let Some((port, reply)) = self.opening.remove(&realm) {
                    let _ = reply.send(Err(ConnectError::PortRefused(port)));
                } else if self.channels.remove(&realm).is_some() {
                    self.send(&Message::Disconnected { realm });
                }
            }
            Message::Sign(sign) => {
                if let Some(reply) = self.sign_requested.take() {
                    let _ = reply.send(sign);
                }
            }
            Message::SignAccepted(_) => {
                if let Some(reply) = self.sign_presented.take() {
                    self.send(&Message::SignConfirm);
                    let _ = reply.send(());
                }
            }
            Message::Heartbeat
            | Message::Bind { .. }
            | Message::SignRequest
            | Message::SignPresent(_)
            | Message::SignConfirm => {}
        }
    }

    fn start_channel(&self, realm: u32, stream: DuplexStream) -> Channel {
        let (mut read, mut write) = tokio::io::split(stream);
        let outgoing = self.outgoing.clone();
        let reader = tokio::spawn(async move {
            loop {
                let mut data = BytesMut::with_capacity(MAX_DATA);
                let end = matches!(read.read_buf(&mut data).await, Ok(0) | Err(_));
                let item = (!end).then(|| data.freeze());
                if outgoing.send((realm, item)).await.is_err() || end {
                    return;
                }
            }
        })
        .abort_handle();

        let (to_user, mut from_link) = mpsc::unbounded_channel::<Bytes>();
        let (unread, drained) = (self.unread.clone(), self.drained.clone());
        tokio::spawn(async move {
            let mut result: io::Result<()> = Ok(());
            while let Some(data) = from_link.recv().await {
                if result.is_ok() {
                    result = write.write_all(&data).await;
                }
                unread.fetch_sub(data.len(), Ordering::AcqRel);
                drained.notify_one();
            }
            let _ = write.shutdown().await;
        });
        Channel { to_user, reader }
    }
}
