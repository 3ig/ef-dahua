//! Login, calls and live video against a simulated device.
//!
//! The simulation follows the same spec as the client: it checks consistency
//! with the spec, not that the spec is right.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use dh_client::{
    Cause, Credentials, Device, Endpoint, Error, Mark, Motion, Preset, Time, TimeForm, Way,
};
use dh_proto::dvrip::{self, Challenge, Frame, FrameDecoder, LoginForm, Text};
use dh_proto::Decoder;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

const SESSION: u32 = 4242;
const CONNECTION: u32 = 17;

#[derive(Default)]
struct State {
    logins: AtomicUsize,
    start: Notify,
    stopped: AtomicUsize,
    /// Ignores the first form of the login, as some devices may.
    only_form_x: AtomicBool,
    /// Offers searches in UTC.
    utc: AtomicBool,
    /// Finders created, minus finders destroyed.
    finders: AtomicUsize,
    pages: AtomicUsize,
    /// Commands for moving cameras.
    moves: std::sync::Mutex<Vec<String>>,
}

fn frame(kind: u8, set: &[(usize, u8)], data: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; 32];
    f[0] = kind;
    f[3] = 0x58; // non-zero in real replies, to be ignored
    f[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
    set.iter().for_each(|(i, v)| f[*i] = *v);
    f.extend(data);
    f
}

async fn next(s: &mut TcpStream, buf: &mut BytesMut) -> Option<Frame> {
    loop {
        if let Some(f) = FrameDecoder.decode(buf).unwrap() {
            return Some(f);
        }
        if s.read_buf(buf).await.ok()? == 0 {
            return None;
        }
    }
}

/// Plays the part of the recording search. There are 32 main recordings of an
/// hour each, one page exactly, and one of another stream.
fn recordings(v: &Value, state: &State) -> Option<Value> {
    let utc = state.utc.load(SeqCst);
    let (start, end) = if utc {
        ("StartTimeRealUTC", "EndTimeRealUTC")
    } else {
        ("StartTime", "EndTime")
    };
    let method = v["method"].as_str()?;
    if method.starts_with("mediaFileFind.") && !method.ends_with("create") {
        assert_eq!(v["object"], 3_000_000_000u32);
    }
    let id = &v["id"];
    Some(match method {
        "magicBox.getProductDefinition" if utc => json!({"id": id, "result": true, "params":
            {"definition": {"UnifiedUTC": {"SupportlUtcFind": true, "SupportlUtcPlay": true}}}}),
        "magicBox.getProductDefinition" => json!({"id": id, "result": true, "params": {}}),
        "global.getCurrentTime" => {
            json!({"id": id, "result": true, "params": {"time": "2026-01-02 03:04:05"}})
        }
        "mediaFileFind.factory.create" => {
            state.finders.fetch_add(1, SeqCst);
            json!({"id": id, "result": 3_000_000_000u32})
        }
        "mediaFileFind.findFile" => {
            let c = &v["params"]["condition"];
            let from = Time::parse(c[start].as_str().unwrap()).unwrap();
            assert_eq!(c[start].as_str().unwrap().ends_with('Z'), utc);
            assert_eq!(c["Channel"], 2);
            // Nothing before 2026.
            json!({"id": id, "result": from >= Time::new(2026, 1, 1, 0)})
        }
        "mediaFileFind.findNextFile" => {
            let page = state.pages.fetch_add(1, SeqCst);
            let day = Time::new(2026, 1, 1, 0).0;
            let text = |t: i64| match utc {
                true => Time(t).utc_text(),
                false => Time(t).local_text(),
            };
            let infos: Vec<Value> = (0..32)
                .rev()
                .map(|n| {
                    let stream = if n == 31 { "Extra1" } else { "Main" };
                    json!({"Channel": 2, start: text(day + n * 3600), end: text(day + n * 3600 + 3599),
                        "VideoStream": stream, "Disk": 3, "Partition": 4, "Cluster": 100 + n})
                })
                .collect();
            if page == 0 {
                json!({"id": id, "result": true, "params": {"found": 32, "infos": infos}})
            } else {
                json!({"id": id, "result": true, "params": {"found": 0, "infos": null}})
            }
        }
        "mediaFileFind.close" => json!({"id": id, "result": true}),
        "mediaFileFind.destroy" => {
            state.finders.fetch_sub(1, SeqCst);
            json!({"id": id, "result": true})
        }
        _ => return None,
    })
}

/// Camera 1 can be moved, camera 0 not. Camera 2 only claims to.
fn movement(v: &Value, state: &State) -> Option<Value> {
    let (id, p) = (&v["id"], &v["params"]);
    let method = v["method"].as_str()?.strip_prefix("ptz.")?;
    if method != "factory.instance" {
        assert!(v["object"].as_u64().unwrap() >= 700);
    }
    Some(match method {
        "factory.instance" => json!({"id": id, "result": 700 + p["channel"].as_u64().unwrap()}),
        "getStatus" if v["object"] == 701 => {
            json!({"id": id, "result": true, "params": {"status": {"MoveStatus": "Idle"}}})
        }
        "getStatus" => json!({"id": id, "result": null}),
        "getCurrentProtocolCaps" if v["object"] != 700 => json!({"id": id, "result": true,
            "params": {"caps": {"Pan": true, "Tile": true, "Zoom": true, "Focus": false}}}),
        "getCurrentProtocolCaps" => {
            json!({"id": id, "result": true, "params": {"caps": {"Pan": false}}})
        }
        "getPresets" => json!({"id": id, "result": true,
            "params": {"presets": [{"Index": 3, "Name": "Gate "}, {"Name": "broken"}]}}),
        "start" | "stop" => {
            let text = format!(
                "{method} {} {} {} {}",
                p["channel"], p["code"], p["arg1"], p["arg2"]
            );
            state.moves.lock().unwrap().push(text);
            json!({"id": id, "result": true})
        }
        "destroy" => {
            state
                .moves
                .lock()
                .unwrap()
                .push(format!("destroy {}", v["object"]));
            json!({"id": id, "result": true})
        }
        _ => return None,
    })
}

/// Two pages of detections, and a log with one movement on camera 1 whose end
/// is on the next page.
fn events(v: &Value) -> Option<Value> {
    let (id, p) = (&v["id"], &v["params"]);
    let found = |params: Value| json!({"id": id, "result": true, "params": params});
    let offset = p.get("Offset").or(p.get("offset"));
    let first = offset == Some(&json!(0));
    Some(match v["method"].as_str()? {
        "SmdDataFinder.startFind" => {
            assert_eq!(p["Condition"]["StartTime"], "2026-01-01 00:00:00");
            found(json!({"Token": 5, "Count": 2}))
        }
        "SmdDataFinder.doFind" if first => {
            found(json!({"SmdInfo": [{"Channel": 0, "Type": "smdTypeHuman",
            "StartTime": "2026-01-01 01:00:00", "EndTime": "2026-01-01 01:00:09"}]}))
        }
        "SmdDataFinder.doFind" => {
            found(json!({"SmdInfo": [{"Channel": 1, "Type": "smdTypeVehicle",
            "StartTime": "2026-01-01 02:00:00"}]}))
        }
        "log.startFind" => found(json!({"token": 6})),
        "log.getCount" => found(json!({"count": 3})),
        "log.doSeekFind" if first => found(json!({"found": 2, "items": [
            {"Time": "2026-01-01 03:00:00", "Code": "VideoMotion", "Type": "Event.VideoMotion.Start", "Channel": 0},
            {"Time": "2026-01-01 04:00:30", "Code": "VideoMotion", "Type": "Event.VideoMotion.Stop", "Channel": 1}]})),
        "log.doSeekFind" => found(json!({"found": 1, "items": [
            {"Time": "2026-01-01 04:00:10", "Code": "VideoMotion", "Type": "Event.VideoMotion.Start", "Channel": 1}]})),
        "SmdDataFinder.stopFind" | "log.stopFind" => found(json!({})),
        _ => return None,
    })
}

async fn serve(mut s: TcpStream, state: Arc<State>) {
    let mut buf = BytesMut::new();
    let challenge = Challenge {
        realm: "Login to X1".into(),
        random: "987".into(),
    };
    while let Some(f) = next(&mut s, &mut buf).await {
        let reply = match f.kind() {
            0xA0 if f.data.is_empty() && f.header[3] == 0 && state.only_form_x.load(SeqCst) => {
                continue
            }
            0xA0 if f.data.is_empty() => {
                frame(0xB0, &[(8, 1)], b"Realm:Login to X1\r\nRandom:987\r\n\r\n")
            }
            0xA0 => {
                state.logins.fetch_add(1, SeqCst);
                if f.data[..]
                    == dvrip::login_answer(LoginForm::X, "admin", "secret", &challenge)[32..]
                {
                    let id = SESSION.to_le_bytes();
                    frame(0xB0, &[(10, 4), (16, id[0]), (17, id[1])], &[])
                } else {
                    frame(0xB0, &[(8, 1), (9, 0), (29, 4)], &[])
                }
            }
            0xA1 => frame(0xB1, &[], &[]),
            0xF6 => {
                let text = f.data.strip_suffix(b"\n\0").unwrap();
                let v: Value = serde_json::from_slice(text).unwrap();
                assert_eq!(v["session"], SESSION);
                assert!(v.as_object().unwrap().contains_key("params"));
                let reply = if let Some(r) = recordings(&v, &state) {
                    r
                } else if let Some(r) = movement(&v, &state).or_else(|| events(&v)) {
                    r
                } else if v["method"] == "magicBox.getDeviceType" {
                    json!({"id": v["id"], "result": true, "params": {"type": "SIM"}})
                } else {
                    json!({"id": v["id"], "result": false, "error": {"code": 268894210, "message": ""}})
                };
                // A notification and an unknown frame come first.
                s.write_all(&frame(0x68, &[], b"??")).await.unwrap();
                let n = b"{\"method\":\"client.notifyEventStream\",\"id\":1,\"params\":{}}\n";
                s.write_all(&frame(0xF6, &[(16, n.len() as u8)], n))
                    .await
                    .unwrap();
                let mut data = format!("{reply}\n").into_bytes();
                match v["method"].as_str() {
                    Some("test.garbage") => data = b"{\"id\":".to_vec(),
                    // A name in a Cyrillic code page.
                    Some("test.oldText") => {
                        data = format!("{{\"id\":{},\"result\":true,\"params\":\"", v["id"]).into();
                        data.extend(b"\xca\xe0\xec\"}\n");
                    }
                    _ => {}
                }
                frame(0xF6, &[(16, data.len() as u8)], &data)
            }
            0xA5 => {
                assert!(f.data.is_empty());
                assert_eq!(f.header[8..12], [3, 0xEA, 0x07, 12]);
                assert_eq!(f.header[20], 1);
                let mut days = [0; 96];
                (days[0], days[30]) = (1, 1);
                frame(0xB6, &[], &days)
            }
            0xF4 => {
                let t = Text::parse(&f).unwrap();
                let id = t.number("TransactionID").unwrap();
                let ok = Text::new(id, "Response", t.get("ParameterName").unwrap())
                    .line("ConnectionID", CONNECTION)
                    .line("FaultCode", "OK");
                let name = t.get("ParameterName").unwrap().rsplit('.').next().unwrap();
                match (name, t.get("state")) {
                    ("AckSubChannel", _) => {
                        assert_eq!(t.number("SessionID"), Some(SESSION));
                        assert_eq!(t.number("ConnectionID"), Some(CONNECTION));
                        let inform = Text::new(0, "Inform", "Private");
                        s.write_all(&inform.to_frame()).await.unwrap();
                        s.write_all(&ok.to_frame()).await.unwrap();
                        state.start.notified().await;
                        // Both kinds: the client must take only what it asked for.
                        let _ = s.write_all(&frame(0xBB, &[(1, 0x11)], b"recorded")).await;
                        for part in [&b"DHAV-part-one"[..], b"-part-two"] {
                            let _ = s.write_all(&frame(0xBC, &[(8, 2)], part)).await;
                        }
                        continue;
                    }
                    ("General", _) if t.get("IsTime").is_some() => {
                        assert_eq!(t.number("channel"), Some(3), "counts from 1");
                        let (start, end) = match state.utc.load(SeqCst) {
                            true => ("StartTimeRealUTC", "EndTimeRealUTC"),
                            false => ("StartTime", "EndTime"),
                        };
                        assert_eq!(t.get(start), Some("2026&1&1&5&30&7"));
                        assert_eq!(t.get(end), Some("2026&1&1&5&59&59"));
                        let place = ["DriveNo", "ClusterNo", "Hint"].map(|n| t.number(n));
                        assert_eq!(place, [Some(3), Some(105), Some(4)]);
                        state.start.notify_one();
                    }
                    ("CtlSpeed", _) => assert_eq!(t.number("speed"), Some(4)),
                    ("Stop", _) => {
                        assert_eq!(t.number("channel"), Some(3));
                        state.stopped.fetch_add(1, SeqCst);
                    }
                    ("General", Some("1")) => {
                        assert_eq!(t.number("channel"), Some(2));
                        state.start.notify_one();
                    }
                    ("General", _) => {
                        state.stopped.fetch_add(1, SeqCst);
                    }
                    ("Passive", _) => {
                        if t.get("Method") == Some("DeleteObject") {
                            state.stopped.fetch_add(1, SeqCst);
                        }
                    }
                    other => panic!("{other:?}"),
                }
                ok.to_frame()
            }
            other => panic!("unexpected frame {other:x}"),
        };
        s.write_all(&reply).await.unwrap();
    }
}

async fn login(password: &str) -> (Result<Device, Error>, Arc<State>) {
    login_with(password, State::default()).await
}

async fn login_with(password: &str, state: State) -> (Result<Device, Error>, Arc<State>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(state);
    let shared = state.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve(s, shared.clone()));
        }
    });
    let endpoint = Endpoint::Direct {
        host: "127.0.0.1".into(),
        port,
    };
    let credentials = Credentials {
        user: "admin".into(),
        password: password.into(),
    };
    let session = dh_transport::connect(&endpoint, &credentials, Duration::from_secs(5))
        .await
        .unwrap();
    (Device::login(session, &credentials).await, state)
}

#[tokio::test]
async fn login_and_calls() {
    let (device, _) = login("secret").await;
    let device = device.unwrap();
    assert_eq!(device.channels(), 4);
    let v = device.get("magicBox.getDeviceType", None).await.unwrap();
    assert_eq!(v["type"], "SIM");
    let e = device.get("no.such", None).await.unwrap_err();
    assert!(matches!(e, Error::Command { .. }));
}

#[tokio::test]
async fn refused_login_is_not_repeated() {
    let (device, state) = login("wrong").await;
    let error = device.err().unwrap();
    assert!(error.is_refusal() && error.is_wrong_password());
    assert!(error.to_string().contains("4 more attempts"), "{error}");
    assert_eq!(state.logins.load(SeqCst), 1);
}

#[tokio::test]
async fn an_ignored_login_form_is_replaced_by_the_other() {
    let state = State {
        only_form_x: true.into(),
        ..State::default()
    };
    let (device, state) = login_with("secret", state).await;
    assert_eq!(device.unwrap().channels(), 4);
    assert_eq!(state.logins.load(SeqCst), 1);
}

#[tokio::test]
async fn live_video_starts_and_stops() {
    let (device, state) = login("secret").await;
    let device = device.unwrap();
    let mut live = device.live(2, 0).await.unwrap();
    assert_eq!(
        live.next().await,
        Some(Bytes::from_static(b"DHAV-part-one"))
    );
    assert_eq!(live.next().await, Some(Bytes::from_static(b"-part-two")));
    live.stop().await.unwrap();
    assert_eq!(state.stopped.load(SeqCst), 2);
}

#[tokio::test]
async fn recordings_are_found_and_played() {
    for (utc, form) in [(true, TimeForm::Utc), (false, TimeForm::Local)] {
        let state = State {
            utc: utc.into(),
            ..State::default()
        };
        let (device, state) = login_with("secret", state).await;
        let device = device.unwrap();
        assert_eq!(device.time_form().await.unwrap(), form);
        let clock = device.clock().await.unwrap();
        assert_eq!(clock, Some(Time::new(2026, 1, 2, 3 * 3600 + 4 * 60 + 5)));

        let day = Time::new(2026, 1, 1, 0);
        let search = |from: Time| device.recordings(2, from, Time(from.0 + 86_399), form);
        assert!(search(Time(day.0 - 1)).await.unwrap().is_empty());
        let found = search(day).await.unwrap();
        assert_eq!(found.len(), 31, "without the other stream");
        assert!(found.windows(2).all(|w| w[0].end < w[1].start));
        assert_eq!(state.pages.load(SeqCst), 2, "a full page has a successor");
        assert_eq!(state.finders.load(SeqCst), 0, "all are destroyed");

        let from = Time(day.0 + 5 * 3600 + 30 * 60 + 7);
        let mut stream = device.play(&found[5], from, form, 4).await.unwrap();
        assert_eq!(stream.next().await, Some(Bytes::from_static(b"recorded")));
        stream.stop().await.unwrap();
        assert_eq!(state.stopped.load(SeqCst), 2);
    }
}

#[tokio::test]
async fn unusual_answers_are_handled() {
    let (device, _) = login("secret").await;
    let device = device.unwrap();
    assert!(device.get("test.oldText", None).await.unwrap().is_string());
    // Not a long wait without an explanation.
    let garbage = device.call("test.garbage", None).await;
    assert!(matches!(garbage, Err(Error::Unreadable(m)) if m == "test.garbage"));
    assert_eq!(device.recorded_days(2, 2026, 12).await.unwrap(), [1, 31]);
}

#[tokio::test]
async fn cameras_are_moved_and_stopped() {
    let (device, state) = login("secret").await;
    let device = device.unwrap();
    assert_eq!(device.ptz(0).await.unwrap(), None);
    assert_eq!(device.ptz(2).await.unwrap(), None);
    let ptz = device.ptz(1).await.unwrap().unwrap();
    assert_eq!(
        (ptz.pan, ptz.tilt, ptz.zoom, ptz.focus),
        (true, true, true, false)
    );
    let presets = device.presets(&ptz).await.unwrap();
    let name = "Gate".into();
    assert_eq!(presets, [Preset { index: 3, name }]);
    device
        .start_moving(&ptz, Motion::Left, 4, Way::Second)
        .await
        .unwrap();
    device
        .stop_moving(&ptz, Motion::Left, 4, Way::Second)
        .await
        .unwrap();
    device
        .start_moving(&ptz, Motion::RightUp, 20, Way::Second)
        .await
        .unwrap();
    device
        .start_moving(&ptz, Motion::ZoomIn, 4, Way::Second)
        .await
        .unwrap();
    device.go_to_preset(&ptz, 3).await.unwrap();
    device.release_ptz(&ptz).await.unwrap();
    let moves = state.moves.lock().unwrap().join("; ");
    assert_eq!(
        moves,
        "destroy 700; destroy 702; start 1 \"Left\" 0 4; stop 1 \"Left\" 0 4; start 1 \"RightUp\" 8 8; \
         start 1 \"ZoomTele\" 0 1; start 1 \"GotoPreset\" 0 3; destroy 701"
    );
}

#[tokio::test]
async fn events_are_found() {
    let (device, _) = login("secret").await;
    let device = device.unwrap();
    let day = Time::new(2026, 1, 1, 0);
    let end = Time(day.0 + 86_399);
    let mark = |channel, start: i64, seconds, cause| Mark {
        channel,
        start: Time(day.0 + start),
        end: Time(day.0 + start + seconds),
        cause,
    };
    let found = device.detections(&[0, 1], day, end, || true).await.unwrap();
    let expected = [
        mark(0, 3600, 9, Cause::Person),
        mark(1, 7200, 1, Cause::Vehicle),
    ];
    assert_eq!(found, expected);
    let found = device.movement_log(day, end, 4, || true).await.unwrap();
    let expected = [
        mark(0, 3 * 3600, 1, Cause::Movement),
        mark(1, 4 * 3600 + 10, 20, Cause::Movement),
    ];
    assert_eq!(found, expected);
    // Stopped in between.
    let none = device.movement_log(day, end, 4, || false).await.unwrap();
    assert!(none.is_empty());
}
