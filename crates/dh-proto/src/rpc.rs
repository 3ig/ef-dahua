//! JSON control-channel messages: requests, replies, notifications, login.
//!
//! Written from `specs/dhip-rpc.md`. Transport-independent: the same messages
//! travel over HTTP and over the framed transport in [`crate::dhip`].

use base64::Engine;
use md5::{Digest, Md5};
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::DecodeError;

/// Client label sent at login when the caller has no reason to pick another.
pub const DEFAULT_CLIENT_TYPE: &str = "Web3.0";

/// Keepalive period to use when login did not report one, in seconds.
pub const DEFAULT_KEEPALIVE_SECS: u32 = 30;

/// Session identifier handed out by the device.
///
/// Firmware returns either a JSON number or a string; the client must send
/// back exactly the type it received, so the original value is kept.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct SessionId(Value);

impl From<u32> for SessionId {
    fn from(n: u32) -> Self {
        Self(Value::from(n))
    }
}

impl SessionId {
    pub fn from_value(v: &Value) -> Option<Self> {
        match v {
            Value::Number(_) | Value::String(_) => Some(Self(v.clone())),
            _ => None,
        }
    }

    /// The numeric form used in the framed transport's header, if it has one.
    pub fn as_u32(&self) -> Option<u32> {
        self.0.as_u64().and_then(|n| u32::try_from(n).ok())
    }
}

/// A request to the device.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Request {
    pub method: String,
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    /// Device-side object the call applies to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<u64>,
}

impl Request {
    pub fn new(method: impl Into<String>, id: u32) -> Self {
        Self {
            method: method.into(),
            id,
            session: None,
            params: None,
            object: None,
        }
    }

    pub fn params(mut self, params: Value) -> Self {
        self.params = Some(params);
        self
    }

    pub fn session(mut self, session: SessionId) -> Self {
        self.session = Some(session);
        self
    }

    pub fn object(mut self, object: u64) -> Self {
        self.object = Some(object);
        self
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a request always serialises")
    }
}

/// Failure reported by the device.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("device error {code}: {message}")]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// What an error code means, where known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    LoginChallenge,
    BadCredentials,
    AccountLocked,
    NotInitialised,
    ServiceNotFound,
    InvalidRequest,
    MethodNotFound,
    NoData,
    InvalidSession,
    RequestTooLong,
    Other,
}

impl RpcError {
    pub fn kind(&self) -> ErrorKind {
        match self.code {
            268632079 | 401 => ErrorKind::LoginChallenge,
            268632085 => ErrorKind::BadCredentials,
            268632081 => ErrorKind::AccountLocked,
            268632086 => ErrorKind::NotInitialised,
            268632064 => ErrorKind::ServiceNotFound,
            268894209 => ErrorKind::InvalidRequest,
            268894210 => ErrorKind::MethodNotFound,
            285409284 => ErrorKind::NoData,
            287637504 | 287637505 => ErrorKind::InvalidSession,
            287638033 => ErrorKind::RequestTooLong,
            _ => ErrorKind::Other,
        }
    }
}

/// Reply to a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub id: u64,
    pub session: Option<SessionId>,
    /// `true`/`false`, or an object id for object-creating calls.
    pub result: Option<Value>,
    pub params: Option<Value>,
    pub error: Option<RpcError>,
}

impl Reply {
    /// True when the device reported success: no error, and a result that is
    /// `true` or a positive object id. A bare `false` without an error is not
    /// success but is not an error either (for example, end of a listing).
    pub fn succeeded(&self) -> bool {
        self.error.is_none()
            && match &self.result {
                Some(Value::Bool(b)) => *b,
                Some(v) => v.as_u64().is_some_and(|n| n > 0),
                None => false,
            }
    }

    /// Object id returned by an object-creating call.
    pub fn object_id(&self) -> Option<u64> {
        self.result.as_ref()?.as_u64().filter(|n| *n > 0)
    }
}

/// Message sent by the device on its own initiative.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub method: String,
    /// For event streams, the id of the request that subscribed.
    pub id: Option<u64>,
    pub params: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Reply(Reply),
    Notification(Notification),
}

/// Parse one message received from the device.
pub fn parse_incoming(bytes: &[u8]) -> Result<Incoming, DecodeError> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    // Older devices put text of other encodings into names and paths.
    let value: Value = serde_json::from_str(&String::from_utf8_lossy(bytes))
        .map_err(|_| DecodeError::Malformed("not JSON"))?;
    let Value::Object(mut obj) = value else {
        return Err(DecodeError::Malformed("message is not a JSON object"));
    };
    let id = obj.get("id").and_then(Value::as_u64);
    let params = obj.remove("params");

    if !obj.contains_key("result") {
        if let Some(Value::String(method)) = obj.remove("method") {
            return Ok(Incoming::Notification(Notification { method, id, params }));
        }
    }

    let error = take_error(&mut obj);
    Ok(Incoming::Reply(Reply {
        id: id.ok_or(DecodeError::Malformed("reply without an id"))?,
        session: obj.get("session").and_then(SessionId::from_value),
        result: obj.remove("result"),
        params,
        error,
    }))
}

fn take_error(obj: &mut Map<String, Value>) -> Option<RpcError> {
    let text = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or_default().to_owned();
    if let Some(Value::Object(e)) = obj.get("error") {
        return Some(RpcError {
            code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: text(e.get("message")),
        });
    }
    // Some devices report failures at the top level instead.
    let code = obj.get("errCode").and_then(Value::as_i64)?;
    Some(RpcError {
        code,
        message: text(obj.get("message")),
    })
}

/// Why a login did not complete.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum LoginError {
    /// The device refused. Never retry automatically: devices lock accounts
    /// after a few failed attempts.
    #[error("login refused: {0}")]
    Refused(RpcError),
    #[error("device asked for password scheme {0:?}, which is not supported")]
    UnsupportedScheme(String),
    #[error("unexpected login reply: {0}")]
    Unexpected(&'static str),
}

/// The device's answer to the first login call.
#[derive(Debug, Clone, PartialEq)]
pub struct Challenge {
    pub session: SessionId,
    pub realm: String,
    pub random: String,
    /// Password scheme requested by the device.
    pub encryption: String,
}

/// First `global.login` call, which asks the device for a challenge.
pub fn login_challenge_request(id: u32, user: &str, client_type: &str) -> Request {
    Request::new("global.login", id).params(json!({
        "userName": user,
        "password": "",
        "clientType": client_type,
        "loginType": "Direct",
    }))
}

/// Interpret the reply to [`login_challenge_request`].
pub fn parse_challenge(reply: &Reply) -> Result<Challenge, LoginError> {
    match &reply.error {
        Some(e) if e.kind() == ErrorKind::LoginChallenge => {}
        Some(e) => return Err(LoginError::Refused(e.clone())),
        None => return Err(LoginError::Unexpected("no challenge in the first reply")),
    }
    let field = |name: &str| {
        reply
            .params
            .as_ref()
            .and_then(|p| p.get(name))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    Ok(Challenge {
        session: reply
            .session
            .clone()
            .ok_or(LoginError::Unexpected("challenge without a session"))?,
        realm: field("realm").ok_or(LoginError::Unexpected("challenge without a realm"))?,
        random: field("random").ok_or(LoginError::Unexpected("challenge without a random"))?,
        encryption: field("encryption").unwrap_or_else(|| "Default".to_owned()),
    })
}

pub(crate) fn md5_upper_hex(text: &str) -> String {
    Md5::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}

/// Password value for the `Default` scheme.
pub fn default_digest(user: &str, password: &str, realm: &str, random: &str) -> String {
    let inner = md5_upper_hex(&format!("{user}:{realm}:{password}"));
    md5_upper_hex(&format!("{user}:{random}:{inner}"))
}

/// Second `global.login` call, answering the challenge.
pub fn login_response_request(
    id: u32,
    user: &str,
    password: &str,
    client_type: &str,
    challenge: &Challenge,
) -> Result<Request, LoginError> {
    let secret = match challenge.encryption.as_str() {
        "Default" => default_digest(user, password, &challenge.realm, &challenge.random),
        "Basic" => base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")),
        other => return Err(LoginError::UnsupportedScheme(other.to_owned())),
    };
    Ok(Request::new("global.login", id)
        .session(challenge.session.clone())
        .params(json!({
            "userName": user,
            "password": secret,
            "clientType": client_type,
            "loginType": "Direct",
            "authorityType": challenge.encryption,
            "passwordType": "Default",
        })))
}

/// Interpret the reply to [`login_response_request`].
///
/// Returns the keepalive interval in seconds, if the device gave one.
pub fn parse_login_result(reply: &Reply) -> Result<Option<u32>, LoginError> {
    if let Some(e) = &reply.error {
        return Err(LoginError::Refused(e.clone()));
    }
    if !reply.succeeded() {
        return Err(LoginError::Unexpected("login neither succeeded nor failed"));
    }
    Ok(reply
        .params
        .as_ref()
        .and_then(|p| p.get("keepAliveInterval"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok()))
}

/// How often to send keepalives, given what login reported.
pub fn keepalive_period_secs(interval: Option<u32>) -> u32 {
    match interval {
        Some(n) => n.saturating_sub(5).max(1),
        None => DEFAULT_KEEPALIVE_SECS,
    }
}

pub fn keepalive_request(id: u32, session: SessionId, timeout_secs: u32) -> Request {
    Request::new("global.keepAlive", id)
        .session(session)
        .params(json!({ "timeout": timeout_secs, "active": true }))
}

pub fn logout_request(id: u32, session: SessionId) -> Request {
    Request::new("global.logout", id).session(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str) -> Reply {
        match parse_incoming(text.as_bytes()).unwrap() {
            Incoming::Reply(r) => r,
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    #[test]
    fn request_omits_unset_keys() {
        let v: Value = serde_json::from_slice(&Request::new("a.b", 1).to_json()).unwrap();
        assert_eq!(v, json!({"method": "a.b", "id": 1}));
        let r = Request::new("ptz.stop", 2)
            .object(77)
            .session(SessionId::from_value(&json!("abc")).unwrap());
        let v: Value = serde_json::from_slice(&r.to_json()).unwrap();
        assert_eq!(
            v,
            json!({"method": "ptz.stop", "id": 2, "object": 77, "session": "abc"})
        );
    }

    #[test]
    fn digest_matches_independent_computation() {
        // Expected value computed with Python's hashlib from the spec text.
        assert_eq!(
            default_digest("admin", "secret", "Login to ABC", "12345"),
            "0CA37497B40B60AF3068BBDD8E2CF901"
        );
    }

    #[test]
    fn full_login_exchange() {
        let first = login_challenge_request(1, "admin", DEFAULT_CLIENT_TYPE);
        assert_eq!(first.params.as_ref().unwrap()["password"], "");

        let challenge = parse_challenge(&reply(
            "\u{feff}{\"id\":1,\"session\":123,\"result\":false,\
             \"error\":{\"code\":268632079,\"message\":\"x\"},\
             \"params\":{\"realm\":\"Login to ABC\",\"random\":\"12345\",\"encryption\":\"Default\"}}",
        ))
        .unwrap();
        assert_eq!(challenge.session.as_u32(), Some(123));

        let second = login_response_request(2, "admin", "secret", "Web3.0", &challenge).unwrap();
        let p = second.params.as_ref().unwrap();
        assert_eq!(p["password"], "0CA37497B40B60AF3068BBDD8E2CF901");
        assert_eq!(p["authorityType"], "Default");
        assert_eq!(second.session, Some(challenge.session.clone()));

        let ok = reply(r#"{"id":2,"session":123,"result":true,"params":{"keepAliveInterval":60}}"#);
        assert_eq!(parse_login_result(&ok), Ok(Some(60)));
        assert_eq!(keepalive_period_secs(Some(60)), 55);
        assert_eq!(keepalive_period_secs(None), 30);
    }

    #[test]
    fn basic_scheme_and_unknown_scheme() {
        let mut c = Challenge {
            session: SessionId::from_value(&json!(1)).unwrap(),
            realm: "r".into(),
            random: "n".into(),
            encryption: "Basic".into(),
        };
        let r = login_response_request(2, "admin", "pw", "x", &c).unwrap();
        assert_eq!(r.params.unwrap()["password"], "YWRtaW46cHc=");
        c.encryption = "Mystery".into();
        assert_eq!(
            login_response_request(2, "admin", "pw", "x", &c),
            Err(LoginError::UnsupportedScheme("Mystery".into()))
        );
    }

    #[test]
    fn refusals_are_reported_not_treated_as_challenges() {
        let locked =
            reply(r#"{"id":1,"result":false,"error":{"code":268632081,"message":"locked"}}"#);
        let err = parse_challenge(&locked).unwrap_err();
        assert!(matches!(&err, LoginError::Refused(e) if e.kind() == ErrorKind::AccountLocked));

        let bad = reply(r#"{"id":2,"result":false,"error":{"code":268632085,"message":"no"}}"#);
        assert!(matches!(
            parse_login_result(&bad),
            Err(LoginError::Refused(e)) if e.kind() == ErrorKind::BadCredentials
        ));
    }

    #[test]
    fn top_level_error_form_and_bare_false() {
        let r = reply(r#"{"id":5,"result":false,"errCode":287637505,"message":"gone"}"#);
        assert_eq!(r.error.as_ref().unwrap().kind(), ErrorKind::InvalidSession);
        let r = reply(r#"{"id":6,"result":false}"#);
        assert!(r.error.is_none() && !r.succeeded());
        let r = reply(r#"{"id":7,"result":4242}"#);
        assert!(r.succeeded());
        assert_eq!(r.object_id(), Some(4242));
    }

    #[test]
    fn notifications_are_told_apart_from_replies() {
        let text =
            r#"{"id":9,"method":"client.notifyEventStream","params":{"SID":1,"eventList":[]}}"#;
        match parse_incoming(text.as_bytes()).unwrap() {
            Incoming::Notification(n) => {
                assert_eq!(n.method, "client.notifyEventStream");
                assert_eq!(n.id, Some(9));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        for bad in [&b"<html>"[..], b"[]", b"{}", b"", b"{\"result\":true}"] {
            assert!(parse_incoming(bad).is_err(), "{bad:?}");
        }
    }
}
