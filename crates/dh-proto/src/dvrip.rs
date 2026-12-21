//! Binary protocol on the device's main service port: frames, login,
//! keepalive, text commands and the frames that carry JSON messages.
//!
//! Written from `specs/dvrip-37777.md` and the section "Main service port
//! variant" of `specs/dhip-rpc.md`.

use bytes::{Buf, BufMut, Bytes, BytesMut};
use md5::{Digest, Md5};

use crate::rpc::{default_digest, md5_upper_hex};
use crate::{DecodeError, Decoder};

pub const HEADER_LEN: usize = 32;
/// Largest frame accepted; a bound of our own.
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

pub const LOGIN_REPLY: u8 = 0xB0;
pub const KEEPALIVE_REPLY: u8 = 0xB1;
pub const JSON: u8 = 0xF6;
pub const TEXT: u8 = 0xF4;
pub const LIVE_MEDIA: u8 = 0xBC;
pub const PLAYBACK_MEDIA: u8 = 0xBB;
pub const RECORDED_DAYS: u8 = 0xB6;

/// One frame of any type. Unknown types can be skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub header: [u8; HEADER_LEN],
    pub data: Bytes,
}

impl Frame {
    pub fn kind(&self) -> u8 {
        self.header[0]
    }

    fn u32_at(&self, i: usize) -> u32 {
        let h = &self.header;
        u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]])
    }
}

#[derive(Debug, Default)]
pub struct FrameDecoder;

impl Decoder for FrameDecoder {
    type Frame = Frame;

    fn decode(&mut self, buf: &mut BytesMut) -> Result<Option<Frame>, DecodeError> {
        let Some(header) = buf.first_chunk::<HEADER_LEN>().copied() else {
            return Ok(None);
        };
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if len > MAX_FRAME_LEN {
            return Err(DecodeError::TooLarge {
                declared: len,
                limit: MAX_FRAME_LEN,
            });
        }
        if buf.len() < HEADER_LEN + len {
            return Ok(None);
        }
        buf.advance(HEADER_LEN);
        let data = buf.split_to(len).freeze();
        Ok(Some(Frame { header, data }))
    }
}

/// Build a frame; `fields` are little-endian words at the given offsets.
fn frame(start: [u8; 4], fields: &[(usize, u32)], data: &[u8]) -> Vec<u8> {
    let len = u32::try_from(data.len()).expect("frame data fits in u32");
    let mut out = vec![0; HEADER_LEN];
    out[..4].copy_from_slice(&start);
    out[4..8].copy_from_slice(&len.to_le_bytes());
    for (offset, value) in fields {
        out[*offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    out.put_slice(data);
    out
}

/// The two published forms of the login. Not every device answers both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginForm {
    /// Form Y of the spec.
    Y,
    /// Form X of the spec, closest to what the vendor's application sends.
    X,
}

/// First login frame. It carries neither user name nor password.
pub fn login_start(form: LoginForm) -> Vec<u8> {
    let (kind, tail) = match form {
        LoginForm::Y => ([0xA0, 1, 0, 0], [5, 2, 1, 1, 0, 0, 0xA1, 0xAA]),
        LoginForm::X => ([0xA0, 5, 0, 0x60], [4, 2, 0, 1, 0, 0, 0xA1, 0xAA]),
    };
    let mut f = frame(kind, &[], &[]);
    f[24..].copy_from_slice(&tail);
    f
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub realm: String,
    pub random: String,
}

/// Read the device's answer to [`login_start`].
pub fn parse_challenge(frame: &Frame) -> Option<Challenge> {
    let text = String::from_utf8_lossy(&frame.data);
    let line = |name: &str| {
        text.split("\r\n")
            .find_map(|l| l.strip_prefix(name))
            .map(|v| v.trim_end_matches('\0').to_owned())
    };
    (frame.kind() == LOGIN_REPLY).then_some(())?;
    Some(Challenge {
        realm: line("Realm:")?,
        random: line("Random:")?.trim().to_owned(),
    })
}

/// The device family's older, 8-character password hash.
fn old_hash(password: &str) -> String {
    const CHARS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    Md5::digest(password.as_bytes())
        .chunks(2)
        .map(|p| CHARS[(usize::from(p[0]) + usize::from(p[1])) % 62] as char)
        .collect()
}

/// Second login frame, answering the challenge.
pub fn login_answer(form: LoginForm, user: &str, password: &str, challenge: &Challenge) -> Vec<u8> {
    let Challenge { realm, random } = challenge;
    let (kind, tail) = match form {
        LoginForm::Y => ([0xA0, 5, 0, 0], [5, 2, 0, 8, 0, 0, 0xA1, 0xAA]),
        LoginForm::X => ([0xA0, 5, 0, 0x60], [4, 2, 0, 8, 0, 0, 0xA1, 0xAA]),
    };
    let new = default_digest(user, password, realm, random);
    let old = md5_upper_hex(&format!("{user}:{random}:{}", old_hash(password)));
    let mut f = frame(kind, &[], format!("{user}&&{new}{old}").as_bytes());
    f[24..32].copy_from_slice(&tail);
    f
}

/// Outcome of the second login frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginResult {
    Accepted {
        session: u32,
        /// Probably the number of video channels.
        channels: u8,
    },
    Refused {
        code: [u8; 2],
        /// For a wrong password: how many more tries the device allows.
        attempts_left: u16,
    },
}

pub fn parse_login_result(frame: &Frame) -> Option<LoginResult> {
    let h = &frame.header;
    (frame.kind() == LOGIN_REPLY).then(|| match h[8] {
        0 => LoginResult::Accepted {
            session: frame.u32_at(16),
            channels: h[10],
        },
        _ => LoginResult::Refused {
            code: [h[8], h[9]],
            attempts_left: u16::from_be_bytes([h[28], h[29]]),
        },
    })
}

pub fn keepalive() -> Vec<u8> {
    frame([0xA1, 0, 0, 0], &[], &[])
}

/// Wrap a JSON message.
pub fn json(session: u32, request_id: u32, body: &[u8]) -> Vec<u8> {
    let mut data = body.to_vec();
    data.extend(b"\n\0"); // as the vendor application ends its messages
    let total = data.len() as u32;
    let fields = [(8, request_id), (16, total), (24, session)];
    frame([JSON, 0, 0, 0], &fields, &data)
}

/// Joins JSON messages that span several frames.
#[derive(Debug, Default)]
pub struct JsonAssembler {
    partial: BytesMut,
}

impl JsonAssembler {
    /// Add a [`JSON`] frame. Returns the message once it is complete.
    pub fn push(&mut self, frame: &Frame) -> Result<Option<Bytes>, DecodeError> {
        let total = frame.u32_at(16) as usize;
        if total > MAX_FRAME_LEN {
            return Err(DecodeError::TooLarge {
                declared: total,
                limit: MAX_FRAME_LEN,
            });
        }
        self.partial.extend_from_slice(&frame.data);
        if self.partial.len() < total && !frame.data.is_empty() {
            return Ok(None);
        }
        let message = std::mem::take(&mut self.partial).freeze();
        let end = message
            .iter()
            .rposition(|b| *b != 0)
            .map_or(0, |last| last + 1);
        Ok(Some(message.slice(..end)))
    }
}

/// Ask on which days of a month a camera has recordings. `channel` counts from
/// 0. The [`RECORDED_DAYS`] reply does not say what it answers, so ask one at a
/// time.
pub fn recorded_days(channel: u8, year: u16, month: u8) -> Vec<u8> {
    let [low, high] = year.to_le_bytes();
    let mut out = frame([0xA5, 0, 0, 0], &[], &[]);
    out[8..12].copy_from_slice(&[channel + 1, low, high, month]);
    out[20] = 1;
    out
}

/// Move a camera, or stop it, without a JSON call. There is no answer. `channel`
/// counts from 0. `action` must be one of those in `specs/ptz.md`: others may do
/// harm.
pub fn move_camera(channel: u8, action: u8, speed: Option<u8>) -> Vec<u8> {
    let mut out = frame([0x12, 0, 0, 0], &[], &[]);
    let diagonal = action >= 0x20;
    let across = speed.filter(|_| diagonal).unwrap_or(0);
    let stop = u8::from(speed.is_none());
    out[8..13].copy_from_slice(&[stop, channel, action, across, speed.unwrap_or(0)]);
    out
}

/// A text command, or the reply to one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    lines: Vec<(String, String)>,
}

impl Text {
    pub fn new(transaction: u32, method: &str, parameter: &str) -> Self {
        Self { lines: Vec::new() }
            .line("TransactionID", transaction)
            .line("Method", method)
            .line("ParameterName", parameter)
    }

    pub fn line(mut self, name: &str, value: impl ToString) -> Self {
        self.lines.push((name.to_owned(), value.to_string()));
        self
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.lines
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn number(&self, name: &str) -> Option<u32> {
        self.get(name)?.parse().ok()
    }

    /// `None` for messages that are not replies.
    pub fn succeeded(&self) -> Option<bool> {
        self.get("FaultCode").map(|c| c == "OK")
    }

    pub fn to_frame(&self) -> Vec<u8> {
        let mut data: String = self
            .lines
            .iter()
            .map(|(n, v)| format!("{n}:{v}\r\n"))
            .collect();
        data += "\r\n";
        frame([TEXT, 0, 0, 0], &[], data.as_bytes())
    }

    pub fn parse(frame: &Frame) -> Option<Self> {
        (frame.kind() == TEXT).then(|| Self {
            lines: String::from_utf8_lossy(&frame.data)
                .split("\r\n")
                .filter_map(|l| l.split_once(':'))
                .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
                .collect(),
        })
    }
}

/// The text commands of a media connection.
pub mod media {
    use super::Text;
    use crate::time::Time;

    const PASSIVE: &str = "Dahua.Device.Network.ControlConnection.Passive";

    /// On the control connection: reserve a media connection. The reply holds
    /// `ConnectionID`.
    pub fn reserve(transaction: u32) -> Text {
        Text::new(transaction, "AddObject", PASSIVE).line("ConnectProtocol", 0)
    }

    pub fn release(transaction: u32, connection: u32) -> Text {
        Text::new(transaction, "DeleteObject", PASSIVE).line("ConnectionID", connection)
    }

    /// On the new connection: tie it to the login session.
    pub fn attach(session: u32, connection: u32) -> Text {
        let name = "Dahua.Device.Network.ControlConnection.AckSubChannel";
        Text::new(0, "GetParameterNames", name)
            .line("SessionID", session)
            .line("ConnectionID", connection)
            .line("Encrypt", 0)
    }

    /// On the control connection: start or stop live video. `channel` counts
    /// from 0; stream 0 is the main stream.
    pub fn live(transaction: u32, connection: u32, channel: u8, stream: u8, start: bool) -> Text {
        let name = "Dahua.Device.Network.Monitor.General";
        Text::new(transaction, "GetParameterNames", name)
            .line("channel", channel)
            .line("state", u8::from(start))
            .line("ConnectionID", connection)
            .line("stream", stream)
            .line("specifictype", 0)
    }

    fn playback(transaction: u32, name: &str, connection: u32, channel: u8) -> Text {
        let name = format!("Dahua.Device.Network.PlayBack.{name}");
        // Unlike everywhere else, channels count from 1 here.
        Text::new(transaction, "GetParameterNames", &name)
            .line("channel", u16::from(channel) + 1)
            .line("ConnectionID", connection)
    }

    /// What to play. Times are UTC or local, as `utc` says.
    #[derive(Debug, Clone, Copy)]
    pub struct Playback {
        /// Counts from 0.
        pub channel: u8,
        pub utc: bool,
        pub start: Time,
        pub end: Time,
        pub disk: u32,
        pub partition: u32,
        pub cluster: u32,
    }

    /// On the control connection: start playing part of one recording.
    pub fn play(transaction: u32, connection: u32, p: &Playback) -> Text {
        let (start, end) = if p.utc {
            ("StartTimeRealUTC", "EndTimeRealUTC")
        } else {
            ("StartTime", "EndTime")
        };
        playback(transaction, "General", connection, p.channel)
            .line(start, p.start.command_text())
            .line(end, p.end.command_text())
            .line("DriveNo", p.disk)
            .line("ClusterNo", p.cluster)
            .line("Hint", p.partition)
            .line("Type", 0)
            .line("IFrames", 0)
            .line("IsTime", 1)
            .line("OffLength", 0)
            .line("Direction", 0)
            .line("RecordStream", 0)
    }

    /// Set how many times faster than normal the device sends.
    pub fn speed(transaction: u32, connection: u32, channel: u8, times: u8) -> Text {
        playback(transaction, "CtlSpeed", connection, channel)
            .line("speed", times)
            .line("speedMode", 0)
            .line("position", 0)
    }

    pub fn stop_playback(transaction: u32, connection: u32, channel: u8) -> Text {
        playback(transaction, "Stop", connection, channel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Frame {
        let mut buf = BytesMut::from(bytes);
        let f = FrameDecoder.decode(&mut buf).unwrap().unwrap();
        assert!(buf.is_empty());
        f
    }

    #[test]
    fn login_frames() {
        let start = login_start(LoginForm::Y);
        assert_eq!(start.len(), 32);
        assert_eq!(start[..4], [0xA0, 1, 0, 0]);
        assert_eq!(start[24..], [5, 2, 1, 1, 0, 0, 0xA1, 0xAA]);

        let mut reply = frame(
            [0xB0, 0, 0, 0x68],
            &[],
            b"Realm:Login to ABC\r\nRandom:12345\r\n\r\n",
        );
        reply[8] = 1;
        let c = parse_challenge(&decode(&reply)).unwrap();
        assert_eq!((&c.realm[..], &c.random[..]), ("Login to ABC", "12345"));

        // Expected values computed from the spec with Python's hashlib.
        assert_eq!(old_hash("secret"), "awAU3E4X");
        let answer = decode(&login_answer(LoginForm::Y, "admin", "secret", &c));
        assert_eq!(
            &answer.data[..],
            b"admin&&0CA37497B40B60AF3068BBDD8E2CF901FEDF448A725FFE87378F568119A564F4"
        );
        assert_eq!(answer.header[24..], [5, 2, 0, 8, 0, 0, 0xA1, 0xAA]);
    }

    #[test]
    fn login_results() {
        let mut f = frame([0xB0, 0, 0, 0], &[(16, 77)], &[]);
        f[10] = 4;
        let accepted = LoginResult::Accepted {
            session: 77,
            channels: 4,
        };
        assert_eq!(parse_login_result(&decode(&f)), Some(accepted));
        f[8..10].copy_from_slice(&[1, 5]);
        assert_eq!(
            parse_login_result(&decode(&f)),
            Some(LoginResult::Refused {
                code: [1, 5],
                attempts_left: 0
            })
        );
        assert_eq!(parse_login_result(&decode(&keepalive())), None);
    }

    #[test]
    fn json_frames() {
        let f = decode(&json(7, 3, b"{}"));
        assert_eq!((f.u32_at(8), f.u32_at(16), f.u32_at(24)), (3, 4, 7));
        assert_eq!(&f.data[..], b"{}\n\0");
        let mut a = JsonAssembler::default();
        assert_eq!(a.push(&f).unwrap().unwrap(), "{}\n");

        let part = |d: &[u8]| decode(&frame([JSON, 0, 0, 0], &[(16, 7)], d));
        assert_eq!(a.push(&part(b"{\"a\"")).unwrap(), None);
        assert_eq!(a.push(&part(b":1}")).unwrap().unwrap(), "{\"a\":1}");
    }

    #[test]
    fn text_commands() {
        let t = media::live(5, 9, 2, 0, true);
        let f = decode(&t.to_frame());
        assert_eq!(
            &f.data[..],
            b"TransactionID:5\r\nMethod:GetParameterNames\r\n\
              ParameterName:Dahua.Device.Network.Monitor.General\r\n\
              channel:2\r\nstate:1\r\nConnectionID:9\r\nstream:0\r\nspecifictype:0\r\n\r\n"
        );
        let back = Text::parse(&f).unwrap();
        assert_eq!(back, t);
        assert_eq!(back.number("ConnectionID"), Some(9));
        assert_eq!(back.succeeded(), None);
        assert_eq!(t.line("FaultCode", "OK").succeeded(), Some(true));
    }

    #[test]
    fn oversized_frame_is_an_error() {
        let mut buf = BytesMut::from(&frame([0xBC, 0, 0, 0], &[(4, u32::MAX)], &[])[..]);
        assert!(FrameDecoder.decode(&mut buf).is_err());
    }

    #[test]
    fn camera_movement() {
        let start = move_camera(2, 3, Some(5));
        assert_eq!((start.len(), start[0]), (32, 0x12));
        assert_eq!(start[8..14], [0, 2, 3, 0, 5, 0]);
        assert_eq!(move_camera(2, 0x21, Some(5))[8..14], [0, 2, 0x21, 5, 5, 0]);
        assert_eq!(move_camera(2, 0x21, None)[8..14], [1, 2, 0x21, 0, 0, 0]);
    }
}
