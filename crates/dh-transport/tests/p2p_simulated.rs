//! The whole P2P flow against a simulated cloud, relay and device.
//!
//! The simulation is built from the same spec as the client, so it checks that
//! the client is consistent with the spec, not that the spec is right.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::BytesMut;
use dh_proto::p2p::cloud::{self, DeviceAuth, Response};
use dh_proto::p2p::mux::{Message, MuxCodec};
use dh_proto::p2p::probe::Probe;
use dh_proto::p2p::ptcp::Ptcp;
use dh_proto::{Decoder, Encoder};
use dh_transport::p2p::{Config, Path, RelayReason, Tunnel};
use dh_transport::{ConnectError, Credentials};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};

const SIGN: [u8; 4] = [9, 8, 7, 6];
const DEVICE_ID: [u8; 8] = [0x0a, 2, 3, 4, 5, 6, 7, 8];
const OPEN_PORT: u16 = 40000;
const CLOSED_PORT: u16 = 1;

/// How the device takes part in probing.
#[derive(Clone, Copy, PartialEq)]
enum Direct {
    /// Its router lets nothing through.
    Blocked,
    /// It answers the client's requests, and needs five confirmations.
    Answers,
    /// Its own request arrives first; it never sees the client's.
    Asks,
    /// It answers probes, but then not the link.
    Deaf,
}

const DEVICE_TRANSACTION: [u8; 12] = [0x5A; 12];

#[derive(Clone, Copy)]
struct Sim {
    salt: Option<&'static str>,
    direct: Direct,
    /// For unsalted devices: whether the address text is authenticated.
    address_in_auth: bool,
    /// Drop one in this many link packets, in each direction.
    drop_one_in: Option<usize>,
}

const MODERN: Sim = Sim {
    salt: Some("salt1"),
    direct: Direct::Answers,
    address_in_auth: true,
    drop_one_in: None,
};
const OLD: Sim = Sim {
    salt: None,
    direct: Direct::Blocked,
    address_in_auth: false,
    drop_one_in: None,
};

struct Running {
    config: Config,
    refusals: Arc<AtomicUsize>,
}

async fn udp() -> (Arc<UdpSocket>, SocketAddr) {
    let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let a = s.local_addr().unwrap();
    (Arc::new(s), a)
}

/// Serves pseudo-TCP links: echoes channel data, and plays relay and device.
async fn serve_links(socket: Arc<UdpSocket>, sim: Sim, direct: Option<Direct>) {
    let start = Instant::now();
    // Confirmations received from each client; five open the direct path.
    let mut confirmed: HashMap<SocketAddr, usize> = HashMap::new();
    let mut links: HashMap<SocketAddr, (Ptcp, BytesMut)> = HashMap::new();
    // Relay links that asked for a sign value. They carry no channel data, so
    // that the client is held to what the vendor's application does.
    let mut signed: HashSet<SocketAddr> = HashSet::new();
    let mut buf = vec![0u8; 65536];
    let mut count = 0usize;
    let mut dropped = move || {
        count += 1;
        sim.drop_one_in.is_some_and(|n| count % n == 0)
    };
    loop {
        let got = tokio::time::timeout(Duration::from_millis(5), socket.recv_from(&mut buf)).await;
        let now = start.elapsed().as_millis() as u64;
        if let Ok(Ok((n, from))) = got {
            let data = &buf[..n];
            if data.starts_with(b"PTCP") {
                if direct == Some(Direct::Deaf)
                    || direct.is_some() && confirmed.get(&from).copied().unwrap_or(0) < 5
                {
                    continue; // the device is not ready for this client
                }
                let (ptcp, stream) = links.entry(from).or_default();
                if !dropped() {
                    ptcp.handle(now, data);
                }
                stream.unsplit(ptcp.read());
                while let Some(m) = MuxCodec.decode(stream).unwrap() {
                    let reply = match m {
                        Message::SignRequest => {
                            signed.insert(from);
                            Message::Sign(SIGN)
                        }
                        Message::Data { .. } if signed.contains(&from) => continue,
                        Message::SignPresent(s) => {
                            assert_eq!(s, SIGN);
                            Message::SignAccepted([0; 4])
                        }
                        Message::Bind {
                            realm,
                            port: OPEN_PORT,
                        } => Message::Connected { realm },
                        Message::Bind { realm, .. } => Message::Disconnected { realm },
                        Message::Data { realm, data } if &data[..] == b"bye" => {
                            Message::Disconnected { realm }
                        }
                        Message::Data { .. } => m,
                        _ => continue,
                    };
                    let mut out = BytesMut::new();
                    MuxCodec.encode(&reply, &mut out);
                    ptcp.write(&out);
                }
            } else if let Some(p) = Probe::decode(data) {
                let response = |address| Probe {
                    is_response: true,
                    transaction: p.transaction,
                    identify: Some(DEVICE_ID),
                    address,
                };
                match direct {
                    Some(Direct::Answers | Direct::Deaf) if !p.is_response => {
                        let answer = response(Some("10.9.9.9:9".parse().unwrap()));
                        socket.send_to(&answer.encode(), from).await.unwrap();
                    }
                    Some(Direct::Answers) => {
                        assert_eq!(data.len(), 32);
                        *confirmed.entry(from).or_default() += 1;
                    }
                    Some(Direct::Asks) if p.is_response => {
                        assert_eq!((data.len(), p.transaction), (44, DEVICE_TRANSACTION));
                        for _ in 0..5 {
                            let confirm = response(None).encode();
                            socket.send_to(&confirm, from).await.unwrap();
                        }
                        confirmed.insert(from, 5);
                    }
                    _ => {}
                }
            } else if data.starts_with(b"DHPOST /relay/start/tok ") {
                socket.send_to(&reply(data, 200, ""), from).await.unwrap();
            }
        }
        for (to, (ptcp, _)) in &mut links {
            for p in ptcp.poll(now) {
                if !dropped() {
                    socket.send_to(&p, to).await.unwrap();
                }
            }
        }
    }
}

fn reply(request: &[u8], status: u16, body: &str) -> Vec<u8> {
    let text = String::from_utf8_lossy(request);
    let cseq = text.lines().find_map(|l| l.strip_prefix("CSeq: ")).unwrap();
    format!("HTTP/1.1 {status} X\r\nCSeq: {cseq}\r\n\r\n<body>{body}</body>").into_bytes()
}

async fn start(sim: Sim) -> Running {
    let (cloud, cloud_addr) = udp().await;
    let (relay, relay_addr) = udp().await;
    let (device, device_addr) = udp().await;
    tokio::spawn(serve_links(relay.clone(), sim, None));
    tokio::spawn(serve_links(device.clone(), sim, Some(sim.direct)));

    let lookup = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        cloud: cloud_addr.to_string(),
        port_lookup: lookup.local_addr().unwrap().to_string(),
    };
    tokio::spawn(async move {
        let (mut s, _) = lookup.accept().await.unwrap();
        let mut b = vec![0; 4096];
        let n = s.read(&mut b).await.unwrap();
        assert!(String::from_utf8_lossy(&b[..n]).contains("<devSequence>SN1</devSequence>"));
        s.write_all(b"HTTP/1.1 200 OK\r\n\r\n<return>{&quot;port&quot;:40000}</return>")
            .await
            .unwrap();
    });

    let refusals = Arc::new(AtomicUsize::new(0));
    let counter = refusals.clone();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 65536];
        let mut first = true;
        loop {
            let (n, from) = cloud.recv_from(&mut buf).await.unwrap();
            let data = buf[..n].to_vec();
            if std::mem::take(&mut first) {
                continue; // the client must resend
            }
            let text = String::from_utf8(data.clone()).unwrap();
            let request = Response {
                status: 0,
                reason: String::new(),
                cseq: None,
                body: text.clone(),
            };
            let element = |n| request.element(n).unwrap_or_default();
            let authorised = |payload: &str| {
                let auth = DeviceAuth {
                    user: "admin",
                    password: "secret",
                    salt: sim.salt,
                    nonce: element("Nonce").parse().unwrap(),
                    unix: element("CreateDate").parse().unwrap(),
                };
                let ok = auth.elements(payload)[1].1 == element("DevAuth");
                if !ok {
                    counter.fetch_add(1, SeqCst);
                }
                ok.then_some(auth.nonce)
            };
            let answer = match text.split(' ').nth(1).unwrap() {
                "/online/p2psrv/SN1" => reply(&data, 200, &format!("<US>{cloud_addr}</US>")),
                "/online/p2psrv/GONE" => reply(&data, 404, ""),
                "/probe/device/SN1" => reply(&data, 200, ""),
                "/info/device/SN1" => {
                    let info = sim.salt.map(|s| {
                        cloud::encode_device_info(&format!(
                            r#"{{"privport":40000,"httpport":80,"randsalt":"{s}"}}"#
                        ))
                    });
                    reply(
                        &data,
                        200,
                        &format!("<Info>{}</Info>", info.unwrap_or_default()),
                    )
                }
                "/online/relay" => reply(&data, 200, &format!("<Address>{cloud_addr}</Address>")),
                "/relay/agent" => {
                    let body = format!("<Agent>{relay_addr}</Agent><Token>tok</Token>");
                    reply(&data, 200, &body)
                }
                "/device/SN1/p2p-channel" => {
                    let covered = if sim.salt.is_some() || sim.address_in_auth {
                        element("LocalAddr")
                    } else {
                        String::new()
                    };
                    match authorised(&covered) {
                        None => reply(&data, 403, ""),
                        Some(nonce) => {
                            cloud.send_to(&reply(&data, 100, ""), from).await.unwrap();
                            let auth = DeviceAuth {
                                user: "admin",
                                password: "secret",
                                salt: sim.salt,
                                nonce,
                                unix: 0,
                            };
                            let mode = auth.address_mode();
                            let local = auth.hide_address(&device_addr.to_string());
                            let id = cloud::format_identify(&DEVICE_ID);
                            if sim.direct == Direct::Asks {
                                let device = device.clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(Duration::from_millis(100)).await;
                                    let ask = Probe {
                                        is_response: false,
                                        transaction: DEVICE_TRANSACTION,
                                        identify: Some(DEVICE_ID),
                                        address: None,
                                    };
                                    device.send_to(&ask.encode(), from).await.unwrap();
                                });
                            }
                            reply(
                                &data,
                                200,
                                &format!(
                                    "<Identify>{id}</Identify><{mode}>true</{mode}>\
                                     <LocalAddr>{local}</LocalAddr><PubAddr>127.0.0.1:9</PubAddr>"
                                ),
                            )
                        }
                    }
                }
                "/device/SN1/relay-channel" => {
                    assert_eq!(element("agentAddr"), relay_addr.to_string());
                    if authorised("").is_some() {
                        let ok = b"HTTP/1.1 200 Server Nat Info!\r\n\r\n";
                        relay.send_to(ok, from).await.unwrap();
                        continue;
                    }
                    reply(&data, 403, "")
                }
                other => panic!("unexpected request {other}"),
            };
            cloud.send_to(&answer, from).await.unwrap();
        }
    });
    Running { config, refusals }
}

async fn connect(run: &Running, serial: &str, password: &str) -> Result<Tunnel, ConnectError> {
    let credentials = Credentials {
        user: "admin".into(),
        password: password.into(),
    };
    Tunnel::connect(&run.config, serial, None, &credentials).await
}

async fn echo(tunnel: &Tunnel, size: usize) {
    let stream = tunnel.open(OPEN_PORT).await.unwrap();
    let (mut read, mut write) = tokio::io::split(stream);
    let want: Vec<u8> = (0..size).map(|i| (i * 31 + i / 256) as u8).collect();
    let sent = want.clone();
    let writer = tokio::spawn(async move {
        write.write_all(&sent).await.unwrap();
        write
    });
    let mut got = vec![0; size];
    tokio::time::timeout(Duration::from_secs(60), read.read_exact(&mut got))
        .await
        .expect("echo stalled")
        .unwrap();
    assert!(got == want);
    drop(writer.await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_path_carries_parallel_channels() {
    let run = start(MODERN).await;
    let tunnel = connect(&run, "SN1", "secret").await.unwrap();
    assert_eq!(tunnel.path(), Path::Direct);
    assert_eq!(tunnel.ports().service, OPEN_PORT);
    tokio::join!(
        echo(&tunnel, 500_000),
        echo(&tunnel, 300_000),
        echo(&tunnel, 1)
    );
    assert_eq!(run.refusals.load(SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_path_when_the_device_asks_first() {
    let run = start(Sim {
        direct: Direct::Asks,
        ..MODERN
    })
    .await;
    let tunnel = connect(&run, "SN1", "secret").await.unwrap();
    assert_eq!(tunnel.path(), Path::Direct);
    echo(&tunnel, 10_000).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn old_firmware_uses_port_lookup_second_auth_form_and_relay() {
    let run = start(OLD).await;
    let tunnel = connect(&run, "SN1", "secret").await.unwrap();
    assert_eq!(tunnel.path(), Path::Relay);
    assert!(matches!(
        tunnel.relay_reason(),
        Some(RelayReason::NoProbeAnswer {
            candidates: 2,
            heard: 0,
            ..
        })
    ));
    assert_eq!(tunnel.ports().service, OPEN_PORT);
    assert_eq!(run.refusals.load(SeqCst), 1);
    echo(&tunnel, 100_000).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn uses_a_fresh_relay_when_the_direct_link_fails() {
    let run = start(Sim {
        direct: Direct::Deaf,
        ..MODERN
    })
    .await;
    let tunnel = connect(&run, "SN1", "secret").await.unwrap();
    assert_eq!(tunnel.relay_reason(), Some(RelayReason::LinkRefused));
    echo(&tunnel, 10_000).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_packet_loss() {
    let run = start(Sim {
        drop_one_in: Some(23),
        ..MODERN
    })
    .await;
    let tunnel = connect(&run, "SN1", "secret").await.unwrap();
    echo(&tunnel, 200_000).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_is_tried_at_most_twice() {
    for (sim, attempts) in [(MODERN, 1), (OLD, 2)] {
        let run = start(sim).await;
        let result = connect(&run, "SN1", "wrong").await;
        assert!(matches!(result, Err(ConnectError::Refused)));
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(run.refusals.load(SeqCst), attempts);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn channel_close_and_refusal() {
    let run = start(MODERN).await;
    let tunnel = connect(&run, "SN1", "secret").await.unwrap();
    assert!(matches!(
        tunnel.open(CLOSED_PORT).await,
        Err(ConnectError::PortRefused(CLOSED_PORT))
    ));
    let mut s = tunnel.open(OPEN_PORT).await.unwrap();
    s.write_all(b"bye").await.unwrap();
    let mut rest = Vec::new();
    s.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty());
    // Channels outlive the tunnel handle, and other channels are unaffected.
    let mut s = tunnel.open(OPEN_PORT).await.unwrap();
    drop(tunnel);
    s.write_all(b"still here").await.unwrap();
    let mut b = [0; 10];
    s.read_exact(&mut b).await.unwrap();
    assert_eq!(&b, b"still here");
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_and_invalid_serials() {
    let run = start(MODERN).await;
    assert!(matches!(
        connect(&run, "GONE", "x").await,
        Err(ConnectError::DeviceOffline)
    ));
    assert!(matches!(
        connect(&run, "../x", "x").await,
        Err(ConnectError::BadSerial(_))
    ));
}
