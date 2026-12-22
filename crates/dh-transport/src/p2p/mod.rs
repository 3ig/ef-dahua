//! Reaching a device by serial number. Follows `specs/p2p-easy4ip.md`.

mod link;

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dh_proto::p2p::cloud::{self, DeviceAuth, DeviceInfo, Response};
use dh_proto::p2p::probe::Probe;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::oneshot;
use tokio::time::{sleep_until, timeout, Instant};

use crate::{ConnectError, Credentials, DEFAULT_SERVICE_PORT};
use link::Link;

/// How long to wait for one answer from the cloud or the relay.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// How long to try for a direct path before settling for the relay.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const PROBE_GAP: Duration = Duration::from_millis(40);
const PROBE_ROUND: Duration = Duration::from_millis(700);
/// How many ports on each side of the device's public one to try as well.
const NEIGHBOUR_PORTS: u16 = 6;
/// How often the end of an exchange of probes is confirmed.
const CONFIRMATIONS: usize = 5;
const LINK_TIMEOUT: Duration = Duration::from_secs(8);

/// Services used to find a device, as `host:port`.
#[derive(Debug, Clone)]
pub struct Config {
    pub cloud: String,
    pub port_lookup: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cloud: cloud::CLOUD_HOST.into(),
            port_lookup: cloud::PORT_LOOKUP_HOST.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    /// Packets go straight to the device.
    Direct,
    /// Packets pass through the vendor's relay.
    Relay,
}

/// Why a tunnel uses the relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayReason {
    /// The device never answered the request for a direct channel.
    NoChannelReply,
    /// No probe was answered in time.
    NoProbeAnswer {
        candidates: usize,
        /// Probes this computer could not even send. On macOS this happens for
        /// LAN addresses when the app lacks the Local Network permission.
        send_errors: usize,
        /// Probes received from the device.
        heard: usize,
        /// Probes received that carried another identity.
        foreign: usize,
    },
    /// Probing worked, but the device did not accept the direct link.
    LinkRefused,
}

/// Where the service port comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortSource {
    /// Given by the user.
    User,
    /// Reported by the device.
    Device,
    /// Found by the lookup service for old firmware.
    Lookup,
    /// Nobody knew it, so this is the usual one.
    Default,
}

/// TCP ports the device listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ports {
    pub service: u16,
    pub service_source: PortSource,
    pub http: Option<u16>,
    pub rtsp: Option<u16>,
}

/// An established tunnel to a device.
///
/// The tunnel is reliable but **not encrypted**: whatever runs inside it is
/// visible to the network, and to the relay operator.
pub struct Tunnel {
    link: Link,
    path: Path,
    ports: Ports,
    relay_reason: Option<RelayReason>,
    refusals: usize,
}

impl Tunnel {
    /// How many times the device refused the password before accepting it.
    pub fn refusals(&self) -> usize {
        self.refusals
    }

    /// Why there is no direct path, if there is none.
    pub fn relay_reason(&self) -> Option<RelayReason> {
        self.relay_reason
    }

    pub fn path(&self) -> Path {
        self.path
    }

    pub fn ports(&self) -> Ports {
        self.ports
    }

    /// Bytes received for channels that are not open, such as closed ones.
    pub fn stray_bytes(&self) -> usize {
        self.link.stray_bytes()
    }

    /// Completes when the link is lost.
    pub async fn lost(&self) {
        self.link.lost().await;
    }

    /// Open a channel to a TCP port of the device.
    pub async fn open(&self, port: u16) -> Result<DuplexStream, ConnectError> {
        self.link.open(port).await
    }

    /// Find the device and connect to it.
    ///
    /// A wrong password costs at most two refused attempts on the device.
    /// `service_port` overrides the port the device reports.
    pub async fn connect(
        config: &Config,
        serial: &str,
        service_port: Option<u16>,
        credentials: &Credentials,
    ) -> Result<Self, ConnectError> {
        // The serial becomes part of request paths.
        if serial.is_empty() || !serial.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(ConnectError::BadSerial(serial.into()));
        }
        // One address for the whole session: the name has many.
        let cloud = resolve(&config.cloud).await?;
        let direct = Exchange::new(cloud).await?;
        let mut info = find_device(&direct, cloud, serial).await?;
        let mut service_source = match (service_port, info.service_port) {
            (Some(_), _) => PortSource::User,
            (None, Some(_)) => PortSource::Device,
            (None, None) => PortSource::Default,
        };
        if service_source == PortSource::Default {
            // Old firmware. Without an answer the default port is a fair guess.
            if let Some(found) = look_up_ports(&config.port_lookup, serial).await {
                info = found;
                service_source = PortSource::Lookup;
            }
        }
        let ports = Ports {
            service: service_port
                .or(info.service_port)
                .unwrap_or(DEFAULT_SERVICE_PORT),
            service_source,
            http: info.http_port,
            rtsp: info.rtsp_port,
        };
        let device = Device {
            cloud,
            serial,
            salt: info.salt.as_deref(),
            credentials,
            refusals: AtomicUsize::new(0),
        };

        // The first password check happens alone. Only once it has passed is
        // the password used again, for the relay. Probing starts at once, as
        // the device does not wait either.
        let (checked, password_checked) = oneshot::channel();
        let probed = async {
            let offer = device.request_direct(&direct).await?;
            let _ = checked.send(());
            let peer = match &offer {
                Some(offer) => probe(&direct.socket, offer).await,
                None => Err(RelayReason::NoChannelReply),
            };
            Ok::<_, ConnectError>((peer, offer))
        };
        let relayed = async {
            let reserved = Relay::reserve(cloud).await?;
            if password_checked.await.is_err() {
                // The other branch has failed, and reports why.
                return std::future::pending().await;
            }
            reserved.join(&device).await
        };
        let ((peer, offer), mut relay_link) = tokio::try_join!(probed, relayed)?;

        let relay_reason = match (peer, offer) {
            (Ok(peer), Some(offer)) => {
                // Ask the relay for a sign value only now: a relay link that
                // carries channels itself must not have asked for one.
                let start = async {
                    let sign = relay_link.request_sign().await?;
                    let keep = Some(relay_link.clone());
                    let link = Link::start(direct.socket, peer, Some(offer.identity), keep);
                    link.present_sign(sign).await?;
                    Ok::<_, ConnectError>(link)
                };
                if let Ok(Ok(link)) = timeout(LINK_TIMEOUT, start).await {
                    return Ok(Self {
                        link,
                        path: Path::Direct,
                        ports,
                        relay_reason: None,
                        refusals: device.refusals.into_inner(),
                    });
                }
                relay_link = Relay::reserve(cloud).await?.join(&device).await?;
                RelayReason::LinkRefused
            }
            (Err(reason), _) => reason,
            (Ok(_), None) => RelayReason::NoChannelReply,
        };
        Ok(Self {
            link: relay_link,
            path: Path::Relay,
            ports,
            relay_reason: Some(relay_reason),
            refusals: device.refusals.into_inner(),
        })
    }
}

fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

async fn resolve(host: &str) -> Result<SocketAddrV4, ConnectError> {
    tokio::net::lookup_host(host)
        .await?
        .find_map(|a| match a {
            SocketAddr::V4(a) => Some(a),
            SocketAddr::V6(_) => None,
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no IPv4 address").into())
}

/// Address of this computer on the network that leads to `target`.
async fn local_ip(target: SocketAddrV4) -> io::Result<Ipv4Addr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    s.connect(target).await?;
    match s.local_addr()?.ip() {
        std::net::IpAddr::V4(ip) => Ok(ip),
        std::net::IpAddr::V6(_) => Err(io::ErrorKind::Unsupported.into()),
    }
}

/// A socket used for request and reply exchanges.
struct Exchange {
    socket: UdpSocket,
    local: SocketAddrV4,
}

impl Exchange {
    async fn new(cloud: SocketAddrV4) -> Result<Self, ConnectError> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        let local = SocketAddrV4::new(local_ip(cloud).await?, socket.local_addr()?.port());
        Ok(Self { socket, local })
    }

    /// Send a request, resending it unchanged until an answer arrives.
    ///
    /// `accept` sees each reply, its sender, and whether it echoes the
    /// request's sequence number; it returns true for the final answer.
    async fn ask(
        &self,
        to: SocketAddrV4,
        path: &str,
        body: Option<&str>,
        step: &'static str,
        accept: impl Fn(&Response, SocketAddr, bool) -> bool,
    ) -> Result<Response, ConnectError> {
        let cseq = rand::random::<i32>();
        let request = cloud::request(path, body, cseq, rand::random(), unix_time());
        let start = Instant::now();
        let mut resend_after = [500, 1500, 3000].into_iter();
        let mut buf = vec![0u8; 65536];
        self.socket.send_to(&request, to).await?;
        let mut resend = resend_after.next();
        loop {
            let resend_at = resend.map(|ms| start + Duration::from_millis(ms));
            tokio::select! {
                received = self.socket.recv_from(&mut buf) => {
                    let Ok((n, from)) = received else { continue };
                    let Ok(reply) = Response::parse(&buf[..n]) else { continue };
                    let ours = reply.cseq == Some(cseq);
                    if ours && reply.status < 200 {
                        resend = None; // "100 Trying": it has arrived
                    } else if accept(&reply, from, ours) {
                        return Ok(reply);
                    }
                }
                () = sleep_until(resend_at.unwrap_or(start)), if resend_at.is_some() => {
                    self.socket.send_to(&request, to).await?;
                    resend = resend_after.next();
                }
                () = sleep_until(start + ANSWER_TIMEOUT) => {
                    return Err(ConnectError::Timeout(step));
                }
            }
        }
    }

    /// An exchange whose answer must be a plain success.
    async fn ask_ok(
        &self,
        to: SocketAddrV4,
        path: &str,
        body: Option<&str>,
        step: &'static str,
    ) -> Result<Response, ConnectError> {
        let reply = self.ask(to, path, body, step, |_, _, ours| ours).await?;
        match reply.status {
            200 => Ok(reply),
            status => Err(ConnectError::Service { step, status }),
        }
    }
}

fn required(reply: &Response, name: &str, step: &'static str) -> Result<String, ConnectError> {
    reply.element(name).ok_or(ConnectError::Protocol(step))
}

async fn find_device(
    ex: &Exchange,
    cloud: SocketAddrV4,
    serial: &str,
) -> Result<DeviceInfo, ConnectError> {
    let step = "looking up the serial number";
    let offline = |e| match e {
        ConnectError::Service { status: 404, .. } => ConnectError::DeviceOffline,
        e => e,
    };
    let path = format!("/online/p2psrv/{serial}");
    let reply = ex.ask_ok(cloud, &path, None, step).await.map_err(offline)?;
    let server = reply.element("US").ok_or(ConnectError::DeviceOffline)?;
    let server = resolve(&server).await?;

    let path = format!("/probe/device/{serial}");
    ex.ask_ok(server, &path, None, "checking that the device is online")
        .await
        .map_err(offline)?;

    let step = "reading the device information";
    let path = format!("/info/device/{serial}");
    let reply = ex.ask_ok(server, &path, None, step).await?;
    match reply.element("Info") {
        Some(info) => cloud::decode_device_info(&info).map_err(|_| ConnectError::Protocol(step)),
        None => Ok(DeviceInfo::default()),
    }
}

/// Ask the separate web service for the ports of a device with old firmware.
/// This is plain HTTP, so it is used only when the device reports none.
async fn look_up_ports(host: &str, serial: &str) -> Option<DeviceInfo> {
    let exchange = async {
        let mut stream = TcpStream::connect(host).await?;
        stream
            .write_all(&cloud::port_lookup_request(serial))
            .await?;
        let mut reply = Vec::new();
        stream.take(64 * 1024).read_to_end(&mut reply).await?;
        io::Result::Ok(reply)
    };
    let reply = timeout(ANSWER_TIMEOUT, exchange).await.ok()?.ok()?;
    cloud::parse_port_lookup(&String::from_utf8_lossy(&reply))
}

/// A relay reserved for one link.
struct Relay {
    exchange: Exchange,
    agent: SocketAddrV4,
}

impl Relay {
    async fn reserve(cloud: SocketAddrV4) -> Result<Self, ConnectError> {
        let exchange = Exchange::new(cloud).await?;
        let agent = reserve_relay(&exchange, cloud).await?;
        Ok(Self { exchange, agent })
    }

    /// Have the device join, and start the link to it.
    async fn join(self, device: &Device<'_>) -> Result<Link, ConnectError> {
        device.request_relay(&self.exchange, self.agent).await?;
        let socket = self.exchange.socket;
        Ok(Link::start(socket, self.agent.into(), None, None))
    }
}

/// Reserve a relay, and return its address.
async fn reserve_relay(
    relay: &Exchange,
    cloud: SocketAddrV4,
) -> Result<SocketAddrV4, ConnectError> {
    let step = "reserving a relay";
    let reply = relay.ask_ok(cloud, "/online/relay", None, step).await?;
    let directory = resolve(&required(&reply, "Address", step)?).await?;
    let reply = relay.ask_ok(directory, "/relay/agent", None, step).await?;
    let agent = resolve(&required(&reply, "Agent", step)?).await?;
    let token = required(&reply, "Token", step)?;
    let body = cloud::body(&[("Client", ":0".into())]);
    let path = format!("/relay/start/{token}");
    relay.ask_ok(agent, &path, Some(&body), step).await?;
    Ok(agent)
}

/// What is needed to answer the device's probes.
#[derive(Debug, Clone)]
struct Identity {
    ours: [u8; 8],
    device: Option<[u8; 8]>,
    device_local: Option<SocketAddrV4>,
}

impl Identity {
    fn is_device(&self, probe: &Probe) -> bool {
        self.device.is_none() || probe.identify == self.device
    }

    /// The response to a probe, if it is a request from the device.
    fn answer(&self, probe: &Probe, from: SocketAddr) -> Option<Vec<u8>> {
        if probe.is_response || !self.is_device(probe) {
            return None;
        }
        let address = self.device_local.or(match from {
            SocketAddr::V4(a) => Some(a),
            SocketAddr::V6(_) => None,
        });
        let answer = Probe {
            is_response: true,
            transaction: probe.transaction,
            identify: Some(self.ours),
            address,
        };
        Some(answer.encode())
    }

    /// The short response that confirms the device's response.
    fn confirmation(&self, response: &Probe) -> Vec<u8> {
        let confirm = Probe {
            is_response: true,
            transaction: response.transaction,
            identify: Some(self.ours),
            address: None,
        };
        confirm.encode()
    }
}

/// The device's side of a direct channel.
struct Offer {
    identity: Identity,
    candidates: Vec<SocketAddrV4>,
    public: Option<SocketAddrV4>,
}

struct Device<'a> {
    cloud: SocketAddrV4,
    serial: &'a str,
    salt: Option<&'a str>,
    credentials: &'a Credentials,
    refusals: AtomicUsize,
}

impl Device<'_> {
    fn auth(&self) -> DeviceAuth<'_> {
        DeviceAuth {
            user: &self.credentials.user,
            password: &self.credentials.password,
            salt: self.salt,
            nonce: rand::random::<u32>() >> 1,
            unix: unix_time(),
        }
    }

    /// Ask the device for a direct channel. This is also the password check.
    ///
    /// `None` means the device gave no answer; the relay may still work.
    async fn request_direct(&self, ex: &Exchange) -> Result<Option<Offer>, ConnectError> {
        let step = "asking the device for a channel";
        // For devices without a salt the spec leaves open whether the address
        // is part of the authenticated text, so both forms are tried. Never
        // more than two: refusals can lock the account.
        let forms: &[bool] = if self.salt.is_some() {
            &[true]
        } else {
            &[true, false]
        };
        for with_address in forms {
            let auth = self.auth();
            let ours = rand::random::<[u8; 8]>();
            let hidden = auth.hide_address(&ex.local.to_string());
            let mut elements = auth.elements(if *with_address { &hidden } else { "" });
            elements.extend([
                ("Identify", cloud::format_identify(&ours)),
                (auth.address_mode(), "true".into()),
                ("LocalAddr", hidden),
                ("version", cloud::CLIENT_VERSION.into()),
            ]);
            let path = format!("/device/{}/p2p-channel", self.serial);
            let body = cloud::body(&elements);
            let accept = |_: &Response, _, ours| ours;
            let reply = match ex.ask(self.cloud, &path, Some(&body), step, accept).await {
                Ok(r) => r,
                Err(ConnectError::Timeout(_)) => return Ok(None),
                Err(e) => return Err(e),
            };
            match reply.status {
                200 => {}
                401 | 403 => {
                    self.refusals.fetch_add(1, Relaxed);
                    continue;
                }
                404 => return Err(ConnectError::DeviceOffline),
                status => return Err(ConnectError::Service { step, status }),
            }
            let parse = |text: Option<String>| cloud::parse_addresses(&text.unwrap_or_default());
            let local = parse(auth.reveal_address(&reply));
            let public = parse(reply.element("PubAddr")).first().copied();
            let mut candidates = local.clone();
            candidates.extend(parse(reply.element("PortMapAddr")));
            candidates.extend(public);
            return Ok(Some(Offer {
                identity: Identity {
                    ours,
                    device: reply
                        .element("Identify")
                        .and_then(|t| cloud::parse_identify(&t)),
                    device_local: local.first().copied(),
                },
                candidates,
                public,
            }));
        }
        Err(ConnectError::Refused)
    }

    /// Tell the device to join the relay, and wait until it has.
    async fn request_relay(&self, ex: &Exchange, agent: SocketAddrV4) -> Result<(), ConnectError> {
        let step = "waiting for the device to join the relay";
        let mut elements = self.auth().elements("");
        elements.push(("agentAddr", agent.to_string()));
        let path = format!("/device/{}/relay-channel", self.serial);
        let body = cloud::body(&elements);
        // Success is reported by the relay, errors by the cloud.
        let accept = |r: &Response, from, ours| {
            (from == SocketAddr::V4(agent) && r.status == 200) || (ours && r.status >= 300)
        };
        let reply = ex.ask(self.cloud, &path, Some(&body), step, accept).await?;
        match reply.status {
            200 => Ok(()),
            401 | 403 => Err(ConnectError::Refused),
            status => Err(ConnectError::Service { step, status }),
        }
    }
}

/// Look for a direct path. Returns the address the device answers from.
///
/// Both sides send requests at once, and whichever arrives first decides who
/// answers and who confirms.
async fn probe(socket: &UdpSocket, offer: &Offer) -> Result<SocketAddr, RelayReason> {
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut buf = vec![0u8; 2048];
    let mut sent = Vec::new();
    let mut answered = Vec::new();
    let (mut send_errors, mut requests, mut foreign) = (0, 0, 0);
    // Addresses the device was heard from, though not yet as an answer.
    let mut heard: Vec<SocketAddrV4> = Vec::new();
    let mut queue: Vec<SocketAddrV4> = Vec::new();
    let mut next_round = Instant::now();
    let mut next_send = Instant::now();
    loop {
        if queue.is_empty() && Instant::now() >= next_round {
            queue = heard.clone();
            queue.extend(&offer.candidates);
            // Some routers give each peer another port, often a nearby one.
            if let Some(public) = offer.public {
                let port = public.port();
                queue.extend(
                    (1..=NEIGHBOUR_PORTS)
                        .flat_map(|n| [port.checked_add(n), port.checked_sub(n)])
                        .flatten()
                        .filter(|p| *p != 0)
                        .map(|p| SocketAddrV4::new(*public.ip(), p)),
                );
            }
            queue.reverse(); // taken from the end
            next_round = Instant::now() + PROBE_ROUND;
        }
        let wake = if queue.is_empty() {
            next_round
        } else {
            next_send
        };
        tokio::select! {
            received = socket.recv_from(&mut buf) => {
                let Ok((n, from)) = received else { continue };
                let Some(probe) = Probe::decode(&buf[..n]) else { continue };
                if !offer.identity.is_device(&probe) {
                    foreign += 1;
                    continue;
                }
                if probe.is_response {
                    if sent.contains(&probe.transaction) {
                        // The device answered us, and waits for confirmation.
                        let confirm = offer.identity.confirmation(&probe);
                        for _ in 0..CONFIRMATIONS {
                            let _ = socket.send_to(&confirm, from).await;
                        }
                        return Ok(from);
                    }
                    if answered.contains(&probe.transaction) {
                        // We answered the device, and this is its confirmation.
                        return Ok(from);
                    }
                } else if let Some(answer) = offer.identity.answer(&probe, from) {
                    requests += 1;
                    if !answered.contains(&probe.transaction) && answered.len() < 256 {
                        answered.push(probe.transaction);
                    }
                    let _ = socket.send_to(&answer, from).await;
                    if let SocketAddr::V4(from) = from {
                        if !heard.contains(&from) && heard.len() < 8 {
                            heard.push(from);
                            queue.push(from);
                        }
                    }
                }
            }
            () = sleep_until(wake) => {
                if let Some(to) = queue.pop() {
                    let transaction = rand::random();
                    sent.push(transaction);
                    let request = Probe {
                        is_response: false,
                        transaction,
                        identify: Some(offer.identity.ours),
                        address: Some(to),
                    };
                    // Unreachable candidates are expected.
                    if socket.send_to(&request.encode(), to).await.is_err() {
                        send_errors += 1;
                    }
                    next_send = Instant::now() + PROBE_GAP;
                }
            }
            () = sleep_until(deadline) => {
                return Err(RelayReason::NoProbeAnswer {
                    candidates: offer.candidates.len(),
                    send_errors,
                    heard: requests,
                    foreign,
                });
            }
        }
    }
}
