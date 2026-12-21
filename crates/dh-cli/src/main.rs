//! Headless tool for exercising the protocol stack against a real device.

#![forbid(unsafe_code)]

mod features;

use std::cell::Cell;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context};
use bytes::BytesMut;
use clap::{Parser, Subcommand};
use dh_client::{Device, Recording, Time, TimeForm};
use dh_media::dhav::DhavReader;
use dh_proto::dvrip::{self, LoginForm};
use dh_store::{Address, Store};
use dh_transport::{Credentials, Endpoint, Session, DEFAULT_SERVICE_PORT};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Parser)]
#[command(name = "dh", version, about = "Command-line client for Dahua devices")]
struct Cli {
    /// Device serial number (P2P).
    #[arg(long, global = true, conflicts_with = "host")]
    serial: Option<String>,
    /// Device host name or IP address.
    #[arg(long, global = true)]
    host: Option<String>,
    /// Name of a device saved in the app, instead of its serial number or address.
    #[arg(long, global = true, conflicts_with_all = ["serial", "host"])]
    saved: Option<String>,
    /// Device service port. With --serial the default is what the device reports.
    #[arg(long, global = true)]
    port: Option<u16>,
    /// Device account. The password is asked for.
    #[arg(long, global = true, default_value = "admin")]
    user: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Reach the device, open a stream to its service port, and close it again.
    Connect,
    /// Find out why a login gets no answer, without logging in.
    Check,
    /// Log in and show the device model and firmware.
    Info,
    /// Log in and find out how the device handles recordings. Shows no names,
    /// serial numbers or pictures.
    Recordings {
        /// Camera number, counted from 1.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..))]
        channel: u8,
        /// How many days ago. That day should have recordings.
        #[arg(long, default_value_t = 1)]
        days_ago: i64,
    },
    /// Log in and find out how the device answers about moving cameras and about
    /// events. Moves nothing. Shows no names, serial numbers or pictures.
    Features {
        /// Leave out the questions about moving.
        #[arg(long)]
        events: bool,
    },
    /// Log in and move a camera a little in each known way, asking whether it did.
    Move {
        /// Camera number, counted from 1.
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..))]
        camera: u8,
        /// Zoom instead of turning.
        #[arg(long)]
        zoom: bool,
    },
    /// Log in and save live video to a file.
    Live {
        /// Camera number, counted from 1.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..))]
        channel: u8,
        /// How long to record.
        #[arg(long, default_value_t = 10)]
        seconds: u64,
        /// The stream that needs less bandwidth.
        #[arg(long)]
        substream: bool,
        /// New file to write, in the device's own format; ffmpeg can read it.
        #[arg(long, default_value = "live.dav")]
        out: PathBuf,
    },
}

/// Send something on a new stream, and tell what comes back. Text is only
/// counted, as it can identify the device.
async fn try_port(session: &Session, port: u16, what: &str, data: &[u8]) {
    let opened = Cell::new(false);
    let exchange = async {
        let mut stream = session.open(port).await?;
        opened.set(true);
        stream.write_all(data).await?;
        stream.flush().await?;
        let mut reply = vec![0; 4096];
        let n = stream.read(&mut reply).await?;
        reply.truncate(n);
        anyhow::Ok(reply)
    };
    let outcome = match tokio::time::timeout(Duration::from_secs(5), exchange).await {
        Err(_) if opened.get() => "opened, but no answer in 5 seconds".into(),
        Err(_) => "not opened in 5 seconds".into(),
        Ok(Err(e)) => format!("failed: {e:#}"),
        Ok(Ok(r)) if r.is_empty() => "the device closed the stream".into(),
        Ok(Ok(r)) => format!("{} bytes, starting {:02x?}", r.len(), &r[..r.len().min(16)]),
    };
    println!("port {port}, {what}: {outcome}");
}

async fn check(session: &Session) {
    if let Some(tunnel) = session.tunnel() {
        let ports = tunnel.ports();
        println!("service port found by: {:?}", ports.service_source);
        println!("passwords refused on the way: {}", tunnel.refusals());
        // Nothing listens on port 1. This shows how the device says so.
        try_port(session, 1, "unused port", b"x").await;
        let mut web = vec![80];
        web.extend(ports.http.filter(|p| *p != 80));
        for port in web {
            let get = b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
            try_port(session, port, "web page", get).await;
        }
    }
    let mut service = vec![DEFAULT_SERVICE_PORT];
    if session.service_port() != DEFAULT_SERVICE_PORT {
        service.push(session.service_port());
    }
    for port in service {
        for form in [LoginForm::X, LoginForm::Y] {
            let what = format!("login start {form:?}");
            try_port(session, port, &what, &dvrip::login_start(form)).await;
        }
    }
    if let Some(tunnel) = session.tunnel() {
        println!("bytes for unknown channels: {}", tunnel.stray_bytes());
    }
}

async fn record(
    device: &Device,
    channel: u8,
    seconds: u64,
    stream: u8,
    out: &PathBuf,
) -> anyhow::Result<()> {
    let mut file =
        File::create_new(out).with_context(|| format!("could not create {}", out.display()))?;
    let mut live = device.live(channel - 1, stream).await?;
    let (mut reader, mut buf) = (DhavReader::new(), BytesMut::new());
    let (mut bytes, mut frames, mut keys, mut encrypted) = (0, 0, 0, 0);
    let mut format = None;
    // The clock starts with the first data, but do not wait for that forever.
    let mut end = tokio::time::Instant::now() + Duration::from_secs(20);
    while let Ok(data) = tokio::time::timeout_at(end, live.next()).await {
        let data = data.context("the video connection was lost")?;
        if bytes == 0 {
            end = tokio::time::Instant::now() + Duration::from_secs(seconds);
        }
        file.write_all(&data)?;
        bytes += data.len();
        buf.extend_from_slice(&data);
        while let Some(f) = reader.read(&mut buf) {
            if f.kind.is_video() {
                frames += 1;
                keys += u32::from(f.kind == dh_media::dhav::FrameKind::VideoKey);
                encrypted += u32::from(f.extensions.encrypted);
                if let (Some(codec), Some(size)) = (f.extensions.video_codec, f.extensions.size) {
                    format = Some((codec, size, f.extensions.fps));
                }
            }
        }
    }
    live.stop().await.context("could not stop the video")?;
    if bytes == 0 {
        bail!("the device accepted the request but sent no video");
    }
    println!("saved {bytes} bytes to {}", out.display());
    println!("video frames: {frames}, key frames: {keys}, encrypted: {encrypted}");
    println!(
        "bytes that were not video frames: {}",
        reader.skipped_bytes()
    );
    if let Some((codec, (width, height), fps)) = format {
        println!(
            "format: {codec:?} {width}x{height}, {} fps",
            fps.unwrap_or(0)
        );
    }
    Ok(())
}

/// Member names of a value, without their contents.
fn names(v: &Value) -> String {
    match v {
        Value::Object(o) => o.keys().cloned().collect::<Vec<_>>().join(", "),
        Value::Null => "nothing".into(),
        _ => "no object".into(),
    }
}

/// Make a call and tell how it went.
async fn try_call(
    device: &Device,
    method: &str,
    object: Option<u64>,
    params: Option<Value>,
) -> Option<dh_proto::rpc::Reply> {
    match device.call_object(method, object, params).await {
        Ok(r) => {
            let error = r.error.as_ref().map(|e| format!(", error {}", e.code));
            let content = names(r.params.as_ref().unwrap_or(&Value::Null));
            println!(
                "{method}: {}{}, content: {content}",
                if r.succeeded() { "ok" } else { "failed" },
                error.unwrap_or_default()
            );
            Some(r)
        }
        Err(e) => {
            println!("{method}: {e}");
            None
        }
    }
}

async fn try_play(
    device: &Device,
    what: &str,
    r: &Recording,
    from: Time,
    form: TimeForm,
    speed: u8,
) {
    let mut stream = match device.play(r, from, form, speed).await {
        Ok(s) => s,
        Err(e) => return println!("play {what}: {e}"),
    };
    let (mut reader, mut buf) = (DhavReader::new(), BytesMut::new());
    let (mut frames, mut keys, mut first, mut last) = (0, 0, None, 0);
    let mut clock = dh_media::clock::FrameClock::default();
    let mut ended = false;
    let mut began = tokio::time::Instant::now();
    let end = began + Duration::from_secs(8);
    while let Ok(Some(data)) = tokio::time::timeout_at(end, stream.next()).await {
        if data.is_empty() {
            ended = true;
            break;
        }
        buf.extend_from_slice(&data);
        while let Some(f) = reader.read(&mut buf) {
            if f.kind.is_video() {
                frames += 1;
                keys += u32::from(f.kind == dh_media::dhav::FrameKind::VideoKey);
                last = clock.time(&f);
                if first.is_none() {
                    first = Some(last);
                    began = tokio::time::Instant::now();
                }
            }
        }
    }
    let video = first.map_or(0, |f| last - f) as f64 / 1000.0;
    let took = began.elapsed().as_secs_f64();
    println!(
        "play {what}, speed {speed}: {video:.1} s of video in {took:.1} s, {frames} frames, \
         {keys} key frames, end marked: {ended}"
    );
    if let Err(e) = stream.stop().await {
        println!("stop {what}: {e}");
    }
}

/// Play several cameras at the same time.
async fn try_together(device: &Device, cameras: &[Recording], form: TimeForm) {
    let mut streams = Vec::new();
    for r in cameras {
        match device.play(r, r.start, form, 1).await {
            Ok(s) => streams.push((r.channel, s, 0)),
            Err(e) => println!("camera {} together with others: {e}", r.channel + 1),
        }
    }
    let end = tokio::time::Instant::now() + Duration::from_secs(5);
    for (camera, mut stream, mut bytes) in streams {
        while let Ok(Some(data)) = tokio::time::timeout_at(end, stream.next()).await {
            bytes += data.len();
        }
        println!("camera {} together with others: {bytes} bytes", camera + 1);
        let _ = stream.stop().await;
    }
}

/// Try every step of finding and playing recordings.
async fn recordings(device: &Device, channel: u8, days_ago: i64) -> anyhow::Result<()> {
    let camera = channel - 1;
    let name_null = Some(json!({ "name": null }));
    try_call(device, "magicBox.getProductDefinition", None, name_null).await;
    // Known to work in the vendor application, so it tells whether calls
    // without parameters are answered at all.
    try_call(device, "magicBox.getDeviceType", None, None).await;
    try_call(device, "mediaFileFind.listMethod", None, None).await;
    let form = device.time_form().await?;
    println!("times: {form:?}");

    // UTC is close enough to pick a day.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let day = Time(i64::try_from(now.as_secs())? - days_ago * 86_400).day_start();
    let end = Time(day.0 + 86_399);
    let (year, month, _) = day.date();
    let (year, month) = (u16::try_from(year)?, u8::try_from(month)?);
    match device.recorded_days(camera, year, month).await {
        Ok(days) => println!("days of this month with recordings: {days:?}"),
        Err(e) => println!("days: {e}"),
    }

    // Search by hand, so that the names of the results can be shown.
    let create = "mediaFileFind.factory.create";
    let finder = try_call(device, create, None, None).await;
    if let Some(finder) = finder.and_then(|r| r.object_id()) {
        let (s, e, from, to) = match form {
            TimeForm::Utc => (
                "StartTimeRealUTC",
                "EndTimeRealUTC",
                day.utc_text(),
                end.utc_text(),
            ),
            TimeForm::Local => ("StartTime", "EndTime", day.local_text(), end.local_text()),
        };
        let condition = json!({"Channel": camera, "Types": ["dav"], s: from, e: to});
        let params = Some(json!({ "condition": condition }));
        try_call(device, "mediaFileFind.findFile", Some(finder), params).await;
        let params = Some(json!({ "count": 32 }));
        let next = "mediaFileFind.findNextFile";
        if let Some(r) = try_call(device, next, Some(finder), params).await {
            let params = r.params.unwrap_or_default();
            println!(
                "found: {}, first result: {}",
                params["found"],
                names(&params["infos"][0])
            );
        }
        try_call(device, "mediaFileFind.close", Some(finder), None).await;
        try_call(device, "mediaFileFind.destroy", Some(finder), None).await;
    }

    let mut together = Vec::new();
    for camera in 0..device.channels().min(4) {
        match device.recordings(camera, day, end, form).await {
            Ok(found) => {
                println!("camera {}: {} recordings", camera + 1, found.len());
                let length = |r: &Recording| r.end.0 - r.start.0;
                together.extend(found.iter().copied().max_by_key(length));
            }
            Err(e) => println!("camera {}: {e}", camera + 1),
        }
    }
    if let Some(r) = together.iter().find(|r| r.channel == camera) {
        for speed in [1, 2, 4, 8] {
            try_play(device, "the longest recording", r, r.start, form, speed).await;
        }
        let near_end = Time(r.end.0 - 4);
        try_play(device, "the end of a recording", r, near_end, form, 1).await;
    }
    try_together(device, &together, form).await;
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut cli = Cli::parse();
    if let Some(name) = &cli.saved {
        let (store, _) = Store::open()?;
        let found = store.profiles().iter().find(|p| &p.name == name);
        let profile = found.with_context(|| format!("the app has no device called {name}"))?;
        match &profile.address {
            Address::Serial(serial) => cli.serial = Some(serial.clone()),
            Address::Host(host) => cli.host = Some(host.clone()),
        }
        cli.port = cli.port.or(profile.port);
        cli.user.clone_from(&profile.user);
    }
    let endpoint = match (cli.serial, cli.host) {
        (Some(serial), None) => Endpoint::P2p {
            serial,
            port: cli.port,
        },
        (None, Some(host)) => Endpoint::Direct {
            host,
            port: cli.port.unwrap_or(DEFAULT_SERVICE_PORT),
        },
        _ => bail!("give --saved, --serial or --host"),
    };
    let direct = matches!(endpoint, Endpoint::Direct { .. });
    let password = if direct && matches!(cli.command, Command::Connect | Command::Check) {
        String::new() // nothing to log in to
    } else {
        rpassword::prompt_password(format!("Password for {} on the device: ", cli.user))
            .context("could not read the password")?
    };
    let credentials = Credentials {
        user: cli.user,
        password,
    };
    let session = dh_transport::connect(&endpoint, &credentials, Duration::from_secs(40))
        .await
        .context("could not reach the device")?;
    if let Some(tunnel) = session.tunnel() {
        println!("tunnel open, path: {:?}", tunnel.path());
        if let Some(reason) = tunnel.relay_reason() {
            println!("no direct path: {reason:?}");
        }
    }
    if let Command::Check = cli.command {
        check(&session).await;
        return Ok(());
    }
    if let Command::Connect = cli.command {
        session
            .open(session.service_port())
            .await
            .context("could not open the service port")?;
        println!("stream to port {} opened", session.service_port());
        return Ok(());
    }

    let device = Device::login(session, &credentials)
        .await
        .context("could not log in")?;
    println!("logged in, {} channels", device.channels());
    match cli.command {
        Command::Connect | Command::Check => {}
        Command::Info => {
            for method in ["magicBox.getDeviceType", "magicBox.getSoftwareVersion"] {
                match device.get(method, None).await {
                    Ok(v) => println!("{method}: {v}"),
                    Err(e) => println!("{e}"),
                }
            }
        }
        Command::Features { events } => features::run(&device, events).await?,
        Command::Move { camera, zoom } => features::moves(&device, camera, zoom).await,
        Command::Recordings { channel, days_ago } => {
            recordings(&device, channel, days_ago).await?;
        }
        Command::Live {
            channel,
            seconds,
            substream,
            out,
        } => record(&device, channel, seconds, u8::from(substream), &out).await?,
    }
    Ok(())
}
