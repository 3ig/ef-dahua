//! High-level device API: login, calls and live video.
//!
//! One control connection carries the login, keepalives and all commands;
//! each video stream has a further connection of its own.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use dh_proto::dvrip::{self, Frame, FrameDecoder, JsonAssembler, LoginForm, LoginResult, Text};
use dh_proto::rpc::{self, Incoming, Reply, Request};
use dh_proto::Decoder;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{interval, sleep_until, timeout, Instant};

mod marks;
mod ptz;
mod recordings;
mod shape;

pub use dh_proto::time::Time;
pub use marks::{Cause, Mark};
pub use ptz::{Motion, Position, Preset, Ptz, Way};
pub use recordings::{Recording, TimeForm};

pub use dh_transport::{ConnectError, Credentials, Endpoint, Session, Stream};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
/// For each form of the first login frame.
const CHALLENGE_TIMEOUT: Duration = Duration::from_secs(6);
const KEEPALIVE: Duration = Duration::from_secs(10);
/// The device answers keepalives, so a longer silence means it is gone.
const DEAD_AFTER: Duration = Duration::from_secs(35);

impl Error {
    /// The user name or password is wrong, as opposed to other refusals.
    pub fn is_wrong_password(&self) -> bool {
        matches!(
            self,
            Self::LoginRefused {
                code: [1, 0 | 1],
                ..
            } | Self::Connect(ConnectError::Refused)
        )
    }

    /// The device refused the login, for whatever reason. Trying again
    /// without the user can lock the account.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::LoginRefused { .. } | Self::Connect(ConnectError::Refused)
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error("connection failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("the connection to the device was lost")]
    Lost,
    #[error("timed out while {0}")]
    Timeout(&'static str),
    #[error("the device did not answer {0}")]
    NoAnswer(String),
    #[error("the device's answer to {0} could not be read")]
    Unreadable(String),
    /// Never retry automatically: devices lock accounts after a few refusals.
    #[error("{}", refusal(*.code, *.attempts_left))]
    LoginRefused { code: [u8; 2], attempts_left: u16 },
    #[error("unexpected answer while {0}")]
    Protocol(&'static str),
    #[error("the device refused {command}: {reason}")]
    Command { command: String, reason: String },
}

/// A connection cut into frames.
struct Framed {
    read: ReadHalf<Box<dyn Stream>>,
    write: WriteHalf<Box<dyn Stream>>,
    buf: BytesMut,
}

impl Framed {
    fn new(stream: Box<dyn Stream>) -> Self {
        let (read, write) = tokio::io::split(stream);
        Self {
            read,
            write,
            buf: BytesMut::new(),
        }
    }

    /// Next frame. Cancelling this loses no data.
    async fn next(&mut self) -> Result<Frame, Error> {
        loop {
            match FrameDecoder.decode(&mut self.buf) {
                Ok(Some(f)) => return Ok(f),
                Ok(None) => {}
                Err(_) => return Err(Error::Protocol("reading a frame")),
            }
            if self.read.read_buf(&mut self.buf).await? == 0 {
                return Err(Error::Lost);
            }
        }
    }

    async fn send(&mut self, frame: &[u8]) -> Result<(), Error> {
        self.write.write_all(frame).await?;
        self.write.flush().await?;
        Ok(())
    }

    /// Read frames until `pick` accepts one.
    async fn expect<T>(
        &mut self,
        step: &'static str,
        pick: impl Fn(&Frame) -> Option<T>,
    ) -> Result<T, Error> {
        self.expect_within(ANSWER_TIMEOUT, step, pick).await
    }

    async fn expect_within<T>(
        &mut self,
        limit: Duration,
        step: &'static str,
        pick: impl Fn(&Frame) -> Option<T>,
    ) -> Result<T, Error> {
        let search = async {
            loop {
                if let Some(v) = pick(&self.next().await?) {
                    return Ok(v);
                }
            }
        };
        timeout(limit, search)
            .await
            .map_err(|_| Error::Timeout(step))?
    }
}

enum Command {
    /// The answer is `None` if it could not be read.
    Json(u32, Vec<u8>, oneshot::Sender<Option<Reply>>),
    Days(Vec<u8>, oneshot::Sender<Bytes>),
    Text(u32, Vec<u8>, oneshot::Sender<Text>),
    /// Not answered.
    Plain(Vec<u8>),
}

/// A logged-in device.
pub struct Device {
    session: Session,
    login: u32,
    channels: u8,
    next_id: AtomicU32,
    /// Holding this permits one outstanding request at a time.
    commands: tokio::sync::Mutex<mpsc::Sender<Command>>,
    /// The same channel, to notice when the connection ends.
    alive: mpsc::Sender<Command>,
}

impl Device {
    /// Log in. A refused login is one failed attempt, and is not repeated.
    pub async fn login(session: Session, credentials: &Credentials) -> Result<Self, Error> {
        let step = "asking the device for a login challenge";
        // Some devices ignore one form. No password is involved until one of
        // them is answered.
        let (form, mut control, reply) = match ask_challenge(&session, LoginForm::Y, step).await {
            Err(Error::Timeout(_)) => ask_challenge(&session, LoginForm::X, step).await?,
            other => other?,
        };
        let challenge = dvrip::parse_challenge(&reply).ok_or(Error::Protocol(step))?;

        let Credentials { user, password } = credentials;
        let answer = dvrip::login_answer(form, user, password, &challenge);
        control.send(&answer).await?;
        let result = control
            .expect("logging in", dvrip::parse_login_result)
            .await?;
        let (login, channels) = match result {
            LoginResult::Accepted { session, channels } => (session, channels),
            LoginResult::Refused {
                code,
                attempts_left,
            } => {
                return Err(Error::LoginRefused {
                    code,
                    attempts_left,
                })
            }
        };
        let (commands, rx) = mpsc::channel(1);
        tokio::spawn(run_control(control, rx));
        Ok(Self {
            session,
            login,
            channels,
            next_id: AtomicU32::new(1),
            alive: commands.clone(),
            commands: tokio::sync::Mutex::new(commands),
        })
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Number of video channels, as far as the login reply tells.
    pub fn channels(&self) -> u8 {
        self.channels
    }

    /// Wait until the connection to the device is lost.
    pub async fn closed(&self) {
        self.alive.closed().await;
    }

    fn id(&self) -> u32 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn ask<T>(
        &self,
        what: &str,
        make: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Result<T, Error> {
        let commands = self.commands.lock().await;
        let (tx, rx) = oneshot::channel();
        commands.send(make(tx)).await.map_err(|_| Error::Lost)?;
        timeout(ANSWER_TIMEOUT, rx)
            .await
            .map_err(|_| Error::NoAnswer(what.to_owned()))?
            .map_err(|_| Error::Lost)
    }

    /// Make a JSON call. An unsuccessful reply is returned, not an error.
    pub async fn call(&self, method: &str, params: Option<Value>) -> Result<Reply, Error> {
        self.call_object(method, None, params).await
    }

    /// Make a JSON call on an object that the device created earlier.
    pub async fn call_object(
        &self,
        method: &str,
        object: Option<u64>,
        params: Option<Value>,
    ) -> Result<Reply, Error> {
        let id = self.id();
        let mut request = Request::new(method, id).session(self.login.into());
        // Sent as null rather than left out, as the vendor application does.
        request.params = Some(params.unwrap_or(Value::Null));
        request.object = object;
        let frame = dvrip::json(self.login, id, &request.to_json());
        self.ask(method, |tx| Command::Json(id, frame, tx))
            .await?
            .ok_or_else(|| Error::Unreadable(method.to_owned()))
    }

    /// Make a JSON call that must succeed, and return its `params`.
    pub async fn get(&self, method: &str, params: Option<Value>) -> Result<Value, Error> {
        let reply = self.call(method, params).await?;
        if reply.succeeded() {
            return Ok(reply.params.unwrap_or_default());
        }
        Err(failed(method, reply))
    }

    async fn text(&self, id: u32, command: Text) -> Result<Text, Error> {
        let reply = self
            .ask(command.get("ParameterName").unwrap_or_default(), |tx| {
                Command::Text(id, command.to_frame(), tx)
            })
            .await?;
        check(reply, &command)
    }

    /// Open a media connection for frames of type `kind`, and have the device
    /// send the media that `start` asks for.
    async fn media(
        &self,
        kind: u8,
        start: impl FnOnce(u32, u32) -> Text,
        stop: impl FnOnce(u32, u32) -> Text,
    ) -> Result<MediaStream<'_>, Error> {
        let id = self.id();
        let reserved = self.text(id, dvrip::media::reserve(id)).await?;
        let connection = reserved
            .number("ConnectionID")
            .ok_or(Error::Protocol("reserving a media connection"))?;

        let mut media = Framed::new(self.session.open(self.session.service_port()).await?);
        let attach = dvrip::media::attach(self.login, connection);
        media.send(&attach.to_frame()).await?;
        let is_reply = |f: &Frame| Text::parse(f).filter(|t| t.succeeded().is_some());
        let reply = media
            .expect("attaching the media connection", is_reply)
            .await?;
        check(reply, &attach)?;

        let (tx, data) = mpsc::channel(64);
        let seen = Seen::default();
        tokio::spawn(run_media(media, kind, tx, seen.clone()));
        let id = self.id();
        if let Err(e) = self.text(id, start(id, connection)).await {
            let id = self.id();
            let _ = self.text(id, dvrip::media::release(id, connection)).await;
            return Err(e);
        }
        let stop_id = self.id();
        Ok(MediaStream {
            device: self,
            connection,
            stop: (stop_id, stop(stop_id, connection)),
            data,
            seen,
        })
    }

    /// Start live video. `channel` counts from 0; stream 0 is the main stream.
    pub async fn live(&self, channel: u8, stream: u8) -> Result<MediaStream<'_>, Error> {
        use dvrip::media::live;
        self.media(
            dvrip::LIVE_MEDIA,
            |id, c| live(id, c, channel, stream, true),
            |id, c| live(id, c, channel, stream, false),
        )
        .await
    }
}

/// What a refused login means.
fn refusal(code: [u8; 2], attempts_left: u16) -> String {
    match code {
        [1, 0] if attempts_left > 0 => {
            format!("the password is wrong; the device allows {attempts_left} more attempts")
        }
        [1, 0] => "the password is wrong".into(),
        [1, 1] => "the device does not know this user name".into(),
        [1, 4] => "the account is locked; wait at least 30 minutes before trying again".into(),
        [1, 5] => "the device has blocked this computer".into(),
        [1, 0x0A] => "the device has too many connections".into(),
        [1, 0x0D] => "the device does not allow this computer's address".into(),
        [1, 0x11 | 0x12] => "the device has not been set up yet".into(),
        [3, 3] => "the user is already logged in elsewhere".into(),
        [a, b] => format!("the device refused the login (code {a:02x} {b:02x})"),
    }
}

async fn ask_challenge(
    session: &Session,
    form: LoginForm,
    step: &'static str,
) -> Result<(LoginForm, Framed, Frame), Error> {
    let mut control = Framed::new(session.open(session.service_port()).await?);
    control.send(&dvrip::login_start(form)).await?;
    let reply = control.expect_within(CHALLENGE_TIMEOUT, step, login_reply);
    let reply = reply.await?;
    Ok((form, control, reply))
}

fn login_reply(frame: &Frame) -> Option<Frame> {
    (frame.kind() == dvrip::LOGIN_REPLY).then(|| frame.clone())
}

/// The error for a JSON call that did not succeed.
fn failed(method: &str, reply: Reply) -> Error {
    Error::Command {
        command: method.to_owned(),
        reason: reply
            .error
            .map_or_else(|| "no reason given".into(), |e| e.to_string()),
    }
}

fn check(reply: Text, command: &Text) -> Result<Text, Error> {
    if reply.succeeded() == Some(true) {
        return Ok(reply);
    }
    Err(Error::Command {
        command: command.get("ParameterName").unwrap_or_default().to_owned(),
        reason: reply
            .get("FaultCode")
            .unwrap_or("no reason given")
            .to_owned(),
    })
}

/// Live or recorded video. Dropping it closes its connection;
/// [`MediaStream::stop`] also tells the device.
pub struct MediaStream<'a> {
    device: &'a Device,
    connection: u32,
    stop: (u32, Text),
    data: mpsc::Receiver<Bytes>,
    seen: Seen,
}

/// How many frames of each type have arrived.
type Seen = Arc<Mutex<BTreeMap<u8, u32>>>;

impl MediaStream<'_> {
    fn connection(&self) -> u32 {
        self.connection
    }

    /// Next piece of the DHAV stream, or `None` once the connection is lost.
    /// Pieces are not aligned to DHAV frames.
    pub async fn next(&mut self) -> Option<Bytes> {
        self.data.recv().await
    }

    /// How many frames of each type have arrived, for finding faults.
    pub fn frames_seen(&self) -> BTreeMap<u8, u32> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub async fn stop(self) -> Result<(), Error> {
        let (d, c) = (self.device, self.connection);
        // The device may still be sending; keep it from blocking.
        drop(self.data);
        let stopped = d.text(self.stop.0, self.stop.1).await;
        let id = d.id();
        d.text(id, dvrip::media::release(id, c)).await?;
        stopped.map(drop)
    }
}

async fn run_media(mut media: Framed, kind: u8, data: mpsc::Sender<Bytes>, seen: Seen) {
    let mut keepalive = interval(KEEPALIVE);
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            frame = media.next() => {
                let Ok(frame) = frame else { return };
                heard = Instant::now();
                if let Ok(mut seen) = seen.lock() {
                    *seen.entry(frame.kind()).or_default() += 1;
                }
                if frame.kind() == kind && data.send(frame.data).await.is_err() {
                    return;
                }
            }
            _ = keepalive.tick() => {
                if media.send(&dvrip::keepalive()).await.is_err() {
                    return;
                }
            }
            () = data.closed() => return,
            () = sleep_until(heard + DEAD_AFTER) => return,
        }
    }
}

async fn run_control(mut control: Framed, mut commands: mpsc::Receiver<Command>) {
    let mut json = JsonAssembler::default();
    let mut calls: HashMap<u64, oneshot::Sender<Option<Reply>>> = HashMap::new();
    let mut texts: HashMap<u32, oneshot::Sender<Text>> = HashMap::new();
    let mut days: Option<oneshot::Sender<Bytes>> = None;
    let mut keepalive = interval(KEEPALIVE);
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            frame = control.next() => {
                let Ok(frame) = frame else { return };
                heard = Instant::now();
                match frame.kind() {
                    dvrip::JSON => {
                        let Ok(message) = json.push(&frame) else { return };
                        // Notifications are ignored until events are built.
                        match message.map(|m| rpc::parse_incoming(&m)) {
                            Some(Ok(Incoming::Reply(r))) => {
                                if let Some(tx) = calls.remove(&r.id) {
                                    let _ = tx.send(Some(r));
                                }
                            }
                            // Requests go out one at a time, so this is the
                            // answer to the only one.
                            Some(Err(_)) => {
                                for (_, tx) in calls.drain() {
                                    let _ = tx.send(None);
                                }
                            }
                            _ => {}
                        }
                    }
                    dvrip::TEXT => {
                        let reply = Text::parse(&frame).filter(|t| t.succeeded().is_some());
                        let id = reply.as_ref().and_then(|t| t.number("TransactionID"));
                        if let (Some(reply), Some(tx)) = (reply, id.and_then(|id| texts.remove(&id))) {
                            let _ = tx.send(reply);
                        }
                    }
                    dvrip::RECORDED_DAYS => {
                        if let Some(tx) = days.take() {
                            let _ = tx.send(frame.data);
                        }
                    }
                    _ => {}
                }
            }
            command = commands.recv() => {
                // Forget requests whose callers have given up.
                calls.retain(|_, tx| !tx.is_closed());
                texts.retain(|_, tx| !tx.is_closed());
                let frame = match command {
                    None => return,
                    Some(Command::Json(id, frame, tx)) => {
                        calls.insert(id.into(), tx);
                        frame
                    }
                    Some(Command::Days(frame, tx)) => {
                        days = Some(tx);
                        frame
                    }
                    Some(Command::Plain(frame)) => frame,
                    Some(Command::Text(id, frame, tx)) => {
                        texts.insert(id, tx);
                        frame
                    }
                };
                if control.send(&frame).await.is_err() {
                    return;
                }
            }
            _ = keepalive.tick() => {
                if control.send(&dvrip::keepalive()).await.is_err() {
                    return;
                }
            }
            () = sleep_until(heard + DEAD_AFTER) => return,
        }
    }
}
