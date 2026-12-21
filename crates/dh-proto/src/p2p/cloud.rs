//! Cloud requests, their signature, and device-password authentication.

use std::net::{Ipv4Addr, SocketAddrV4};

use aes::Aes256;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use hmac::{Hmac, Mac};
use ofb::cipher::{KeyIvInit, StreamCipher};
use ofb::Ofb;
use serde_json::Value;
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::rpc::md5_upper_hex;
use crate::DecodeError;

/// Cloud host and UDP port.
pub const CLOUD_HOST: &str = "www.easy4ipcloud.com:8800";
/// Host and TCP port of the port lookup for old firmware.
pub const PORT_LOOKUP_HOST: &str = "www.easy4ip.com:80";
/// Protocol version announced in a direct-channel request.
pub const CLIENT_VERSION: &str = "5.0.0";

// These identify the client software to the cloud, not a user.
const CLIENT_NAME: &str = "cba1b29e32cb17aa46b8ff9e73c7f40b";
const CLIENT_KEY: &str = "996103384cdf19179e19243e959bbf8b";

// Shared by all devices, so this hides nothing.
const INFO_KEY: &[u8; 32] = b"kRjmsUB&ezmdGLL67H#$ojw@XflcaIaf";
const INFO_IV: &[u8; 16] = b"MydvJw*Iw1w&i^kk";
const ADDR_IV: &[u8; 16] = b"2z52*lk9o6HRyJrf";
const ADDR_ROUNDS: u32 = 20_000;

/// Format Unix seconds as ISO 8601 in UTC.
fn iso8601(unix: u64) -> String {
    let (days, secs) = ((unix / 86_400) as i64, unix % 86_400);
    // Days to civil date, on a calendar whose year starts on 1 March.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

fn signature(nonce: u32, created: &str) -> String {
    let text = format!("{nonce}{created}DHP2P:{CLIENT_NAME}:{CLIENT_KEY}");
    BASE64.encode(Sha1::digest(text.as_bytes()))
}

/// Build one signed request datagram. With a body the verb is `DHPOST`.
pub fn request(path: &str, body: Option<&str>, cseq: i32, nonce: u32, unix: u64) -> Vec<u8> {
    let verb = if body.is_some() { "DHPOST" } else { "DHGET" };
    let created = iso8601(unix);
    let digest = signature(nonce, &created);
    let mut out = format!(
        "{verb} {path} HTTP/1.1\r\n\
         CSeq: {cseq}\r\n\
         Authorization: WSSE profile=\"UsernameToken\"\r\n\
         X-WSSE: UsernameToken Username=\"{CLIENT_NAME}\", PasswordDigest=\"{digest}\", \
         Nonce=\"{nonce}\", Created=\"{created}\"\r\n"
    );
    if let Some(body) = body {
        out += &format!("Content-Type: \r\nContent-Length: {}\r\n", body.len());
    }
    out += "\r\n";
    out += body.unwrap_or_default();
    out.into_bytes()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub cseq: Option<i32>,
    pub body: String,
}

impl Response {
    pub fn parse(datagram: &[u8]) -> Result<Self, DecodeError> {
        let bad = DecodeError::Malformed("not a cloud response");
        let text = String::from_utf8_lossy(datagram);
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let mut lines = head.split("\r\n");
        let mut start = lines.next().unwrap_or_default().splitn(3, ' ');
        if !start.next().is_some_and(|v| v.starts_with("HTTP/")) {
            return Err(bad);
        }
        let status = start.next().and_then(|s| s.parse().ok()).ok_or(bad)?;
        let cseq = lines
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("cseq"))
            .and_then(|(_, v)| v.trim().parse().ok());
        Ok(Self {
            status,
            reason: start.next().unwrap_or_default().to_owned(),
            cseq,
            body: body.to_owned(),
        })
    }

    /// Text of a body element, if present and not empty.
    pub fn element(&self, name: &str) -> Option<String> {
        element(&self.body, name)
    }
}

/// Text of the first element called `name`, if present and not empty.
pub fn element(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}");
    let mut from = 0;
    loop {
        let after = from + xml[from..].find(&open)? + open.len();
        from = after;
        let rest = &xml[after..];
        if !rest.starts_with(['>', ' ', '\t', '\r', '\n']) {
            continue;
        }
        let tag_end = rest.find('>')?;
        if rest[..tag_end].ends_with('/') {
            return None;
        }
        let content = &rest[tag_end + 1..];
        let text = content[..content.find(&format!("</{name}>"))?].trim();
        return (!text.is_empty()).then(|| unescape(text));
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#34;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Build a request body from its elements.
pub fn body(elements: &[(&str, String)]) -> String {
    let inner: String = elements
        .iter()
        .map(|(k, v)| format!("<{k}>{}</{k}>", escape(v)))
        .collect();
    format!("<body>{inner}</body>")
}

fn aes_ofb(key: &[u8; 32], iv: &[u8; 16], data: &mut [u8]) {
    Ofb::<Aes256>::new(key.into(), iv.into()).apply_keystream(data);
}

/// TCP ports of the device, and the salt for password authentication.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Main service port.
    pub service_port: Option<u16>,
    pub http_port: Option<u16>,
    pub rtsp_port: Option<u16>,
    pub salt: Option<String>,
}

fn json_port(v: &Value, name: &str) -> Option<u16> {
    let v = v.get(name)?;
    let n = v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())?;
    u16::try_from(n).ok().filter(|p| *p != 0)
}

/// Decode the `Info` element of a device information reply.
pub fn decode_device_info(info: &str) -> Result<DeviceInfo, DecodeError> {
    let mut data = BASE64
        .decode(info.trim())
        .map_err(|_| DecodeError::Malformed("device info is not Base64"))?;
    aes_ofb(INFO_KEY, INFO_IV, &mut data);
    let end = data
        .iter()
        .rposition(|b| *b == b'}')
        .map_or(data.len(), |i| i + 1);
    let v: Value = serde_json::from_slice(&data[..end])
        .map_err(|_| DecodeError::Malformed("device info is not JSON"))?;
    Ok(DeviceInfo {
        service_port: json_port(&v, "privport"),
        http_port: json_port(&v, "httpport"),
        rtsp_port: json_port(&v, "rtspport"),
        salt: v
            .get("randsalt")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    })
}

/// Inverse of [`decode_device_info`], for simulated devices.
pub fn encode_device_info(json: &str) -> String {
    let mut data = json.as_bytes().to_vec();
    aes_ofb(INFO_KEY, INFO_IV, &mut data);
    BASE64.encode(data)
}

/// HTTP request asking the port-lookup service about old firmware.
pub fn port_lookup_request(serial: &str) -> Vec<u8> {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         xmlns:d=\"http://webservice.ddns.dahua.com/\"><soap:Body>\
         <d:getDeviceByDevSequence><devSequence>{}</devSequence></d:getDeviceByDevSequence>\
         </soap:Body></soap:Envelope>",
        escape(serial)
    );
    let host = PORT_LOOKUP_HOST.trim_end_matches(":80");
    format!(
        "POST /webservice/GetDeviceInterface?wsdl HTTP/1.1\r\nHost: {host}\r\n\
         Content-Type: text/xml; charset=UTF-8\r\nSOAPAction: \"\"\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Ports from the port-lookup service's reply. There is never a salt.
pub fn parse_port_lookup(reply: &str) -> Option<DeviceInfo> {
    let v: Value = serde_json::from_str(&element(reply, "return")?).ok()?;
    Some(DeviceInfo {
        service_port: Some(json_port(&v, "port")?),
        http_port: json_port(&v, "httpport"),
        rtsp_port: json_port(&v, "rtspport"),
        salt: None,
    })
}

/// Proves knowledge of the device password in channel requests.
///
/// `nonce` must be new for every request.
pub struct DeviceAuth<'a> {
    pub user: &'a str,
    pub password: &'a str,
    pub salt: Option<&'a str>,
    pub nonce: u32,
    pub unix: u64,
}

impl DeviceAuth<'_> {
    fn key(&self) -> String {
        let salt = self.salt.unwrap_or_default();
        md5_upper_hex(&format!("{}:Login to {salt}:{}", self.user, self.password))
    }

    /// The authentication elements, covering `payload`.
    pub fn elements(&self, payload: &str) -> Vec<(&'static str, String)> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.key().as_bytes())
            .expect("HMAC accepts keys of any length");
        mac.update(format!("{}{}{payload}", self.nonce, self.unix).as_bytes());
        let digest = BASE64.encode(mac.finalize().into_bytes());
        let mut out = vec![
            ("CreateDate", self.unix.to_string()),
            ("DevAuth", digest),
            ("Nonce", self.nonce.to_string()),
        ];
        if let Some(salt) = self.salt {
            out.push(("RandSalt", salt.to_owned()));
        }
        out.push(("UserName", self.user.to_owned()));
        out
    }

    /// Applies the address key stream; the same call hides and reveals.
    fn apply_address_cipher(&self, data: &mut [u8]) {
        let mut key = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<Sha256>(
            self.key().as_bytes(),
            self.nonce.to_string().as_bytes(),
            ADDR_ROUNDS,
            &mut key,
        );
        aes_ofb(&key, ADDR_IV, data);
    }

    /// Name of the element saying how addresses are hidden.
    pub fn address_mode(&self) -> &'static str {
        if self.salt.is_some() {
            "IpEncrptV2"
        } else {
            "IpEncrpt"
        }
    }

    pub fn hide_address(&self, addr: &str) -> String {
        if self.salt.is_some() {
            let mut data = addr.as_bytes().to_vec();
            self.apply_address_cipher(&mut data);
            BASE64.encode(data)
        } else {
            complement_octets(addr)
        }
    }

    /// Recover the device's `LocalAddr` from its channel reply.
    pub fn reveal_address(&self, reply: &Response) -> Option<String> {
        let text = reply.element("LocalAddr")?;
        let on = |name| reply.element(name).as_deref() == Some("true");
        if on("IpEncrptV2") {
            let mut data = BASE64.decode(text).ok()?;
            self.apply_address_cipher(&mut data);
            String::from_utf8(data).ok()
        } else if on("IpEncrpt") {
            Some(complement_octets(&text))
        } else {
            Some(text)
        }
    }
}

/// Replace every octet of every IPv4 address by 255 minus itself.
fn complement_octets(addr: &str) -> String {
    let (hosts, port) = match addr.rsplit_once(':') {
        Some((h, p)) => (h, format!(":{p}")),
        None => (addr, String::new()),
    };
    let hosts: Vec<String> = hosts
        .split(',')
        .map(|h| match h.trim().parse::<Ipv4Addr>() {
            Ok(ip) => Ipv4Addr::from(!u32::from(ip)).to_string(),
            Err(_) => h.to_owned(),
        })
        .collect();
    hosts.join(",") + &port
}

/// Parse `address[,address...]:port`.
pub fn parse_addresses(text: &str) -> Vec<SocketAddrV4> {
    let Some((hosts, port)) = text.trim().rsplit_once(':') else {
        return Vec::new();
    };
    let Some(port) = port.parse().ok().filter(|p| *p != 0) else {
        return Vec::new();
    };
    hosts
        .split(',')
        .filter_map(|h| h.trim().parse().ok())
        .map(|ip| SocketAddrV4::new(ip, port))
        .collect()
}

/// `Identify` as text: lower-case hexadecimal, spaces, no zero padding.
pub fn format_identify(id: &[u8; 8]) -> String {
    id.map(|b| format!("{b:x}")).join(" ")
}

pub fn parse_identify(text: &str) -> Option<[u8; 8]> {
    let bytes: Option<Vec<u8>> = text
        .split_whitespace()
        .map(|p| u8::from_str_radix(p, 16).ok())
        .collect();
    bytes?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SALTED: DeviceAuth = DeviceAuth {
        user: "admin",
        password: "secret",
        salt: Some("abc123"),
        nonce: 12345,
        unix: 1_700_000_000,
    };

    #[test]
    fn timestamps() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso8601(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    // Expected values were computed from the spec text with Python's standard
    // library and the openssl command line tool, not with this code.
    #[test]
    fn matches_independent_crypto() {
        assert_eq!(
            signature(12345, "2023-11-14T22:13:20Z"),
            "Q34UW6E0It2kkG0lTpFTzI43yEg="
        );
        assert_eq!(
            SALTED.elements("payload")[1].1,
            "tP6GNIALXBFJTyeLPFnskSkVgwH05WaK8Q6bRqLXJfo="
        );
        assert_eq!(
            SALTED.hide_address("192.168.1.10:5000"),
            "4h3YYTfU5uK/DvipMY+WZYU="
        );
        assert_eq!(
            encode_device_info(r#"{"privport":37777}"#),
            "sLwYhtwIWisMO6lxgB1DGKLZ"
        );
    }

    #[test]
    fn request_layout() {
        let r = String::from_utf8(request("/a/b", Some("<body></body>"), -7, 1, 0)).unwrap();
        assert!(r.starts_with("DHPOST /a/b HTTP/1.1\r\nCSeq: -7\r\n"));
        assert!(r.ends_with("Content-Type: \r\nContent-Length: 13\r\n\r\n<body></body>"));
        let r = String::from_utf8(request("/a", None, 1, 1, 0)).unwrap();
        assert!(r.starts_with("DHGET /a ") && r.ends_with("\"\r\n\r\n"));
        assert!(!r.contains("Content-"));
    }

    #[test]
    fn response_and_elements() {
        let r = Response::parse(
            b"HTTP/1.1 200 Server Nat Info!\r\ncseq: -7\r\n\r\n<body><USX>no</USX><US>1.2.3.4:5</US><E/><F></F></body>",
        )
        .unwrap();
        assert_eq!((r.status, r.cseq), (200, Some(-7)));
        assert_eq!(r.reason, "Server Nat Info!");
        assert_eq!(r.element("US").as_deref(), Some("1.2.3.4:5"));
        assert_eq!(r.element("E"), None);
        assert_eq!(r.element("F"), None);
        assert!(Response::parse(b"PTCP\0\0").is_err());
        assert!(Response::parse(b"HTTP/1.1 abc").is_err());
    }

    #[test]
    fn device_info() {
        let text = encode_device_info(
            r#"{"httpport":80,"privport":"37778","rtspport":554,"randsalt":"s1"}"#,
        );
        let info = decode_device_info(&text).unwrap();
        assert_eq!(info.service_port, Some(37778));
        assert_eq!(info.salt.as_deref(), Some("s1"));
        assert!(decode_device_info("AAAA").is_err());
        assert!(decode_device_info("***").is_err());
    }

    #[test]
    fn port_lookup() {
        let reply =
            "<x><return>{&quot;port&quot;:&quot;40000&quot;,&quot;httpport&quot;:81}</return></x>";
        let info = parse_port_lookup(reply).unwrap();
        assert_eq!((info.service_port, info.http_port), (Some(40000), Some(81)));
        assert_eq!(parse_port_lookup("<return>none</return>"), None);
    }

    #[test]
    fn hidden_addresses_round_trip() {
        let old = DeviceAuth {
            salt: None,
            ..SALTED
        };
        assert_eq!(
            old.hide_address("192.168.1.10,10.0.0.1:99"),
            "63.87.254.245,245.255.255.254:99"
        );
        for auth in [SALTED, old] {
            let mode = auth.address_mode();
            let hidden = auth.hide_address("192.168.1.10:5000");
            let reply = Response {
                status: 200,
                reason: String::new(),
                cseq: None,
                body: body(&[(mode, "true".into()), ("LocalAddr", hidden)]),
            };
            assert_eq!(
                auth.reveal_address(&reply).as_deref(),
                Some("192.168.1.10:5000")
            );
        }
        assert_eq!(parse_addresses("10.0.0.1, 10.0.0.2:99").len(), 2);
        assert!(parse_addresses("10.0.0.1").is_empty() && parse_addresses("1.1.1.1:0").is_empty());
    }

    #[test]
    fn identify_text() {
        let id = [0x0b, 0xff, 0, 1, 2, 3, 4, 0x10];
        assert_eq!(format_identify(&id), "b ff 0 1 2 3 4 10");
        assert_eq!(parse_identify("b ff 0 1 2 3 4 10"), Some(id));
        assert_eq!(parse_identify("b ff"), None);
    }
}
