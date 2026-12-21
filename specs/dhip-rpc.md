# JSON-RPC control channel

Status: from public sources, partly checked against a capture of the vendor
application and two owned recorders (2026-12-21). On both devices the control
session used the main service port variant below, through the P2P tunnel. The
HTTP and port 5000 transports were not used for control in the capture.
Written by analysis sessions only; see [CLEANROOM.md](../CLEANROOM.md).

Scope: framing, login and session handling, keepalive, call and response format.

## Sources

All are public. Open-source clients were read for protocol facts only.

| Id | Source | Licence |
|---|---|---|
| RR | Home Assistant integration `rroller/dahua`. https://github.com/rroller/dahua (`custom_components/dahua/`: `vto.py`, `dhip.py`, `rpc2.py`, `client.py`) | MIT |
| EB | `elad-bar/DahuaVTO2MQTT`. https://github.com/elad-bar/DahuaVTO2MQTT (`DahuaVTO.py`) | none stated |
| GX | Gist `dahua_rpc.py` by gxfxyz. https://gist.github.com/gxfxyz/48072a72be3a169bc43549e676713201 | none stated |
| IM | `ItsNotGoodName/ipcmanview`, Go client. https://github.com/ItsNotGoodName/ipcmanview (`pkg/dahuarpc/`) | MIT |
| DC | `mcw0/DahuaConsole`. https://github.com/mcw0/DahuaConsole (`net.py`, `relay.py`, `dahua.py`) — framing and ordinary password login only | MIT |
| PDF | Vendor "API of HTTP Protocol Specification" V3.26, 2023. Covers `cgi-bin` only; it does not describe this channel. | vendor document |

RR's framed client is derived from EB, and RR's HTTP login from GX, so those
pairs are not independent. IM and DC are independent of both. Where a fact
rests on one source it says so.

## Facts

### Transports

The same JSON messages travel over two transports.

| Transport | Where | Tag |
|---|---|---|
| HTTP | `POST /RPC2_Login` for the two login calls, `POST /RPC2` for everything else, on the device's web port, `http` or `https`. The body is the JSON message. | `[public]` GX, RR, IM, DC |
| Framed TCP | Each JSON message preceded by a 32-byte binary header. Default port 5000. | `[public]` RR, DC |
| Framed TCP on the main service port (37777) | A different 32-byte header and a different, binary, login. This is what the vendor application uses. See "Main service port variant". | `[public]` DC, `[capture]` |

HTTP details:

- After the challenge, the session travels in the JSON body, key `session`. No
  cookie is needed for `/RPC2`. `[public]` GX, RR, IM
- A reply body may begin with a UTF-8 byte-order mark, which must be stripped
  before parsing. `[public]` RR
- A reply that is not JSON is a transport failure, not a protocol answer.
  `[public]` RR

### Frame header, framed TCP (32 bytes)

| Offset | Size | Field | Value | Tag |
|---|---|---|---|---|
| 0 | 4 | Constant | bytes `20 00 00 00` | `[public]` EB, RR, DC |
| 4 | 4 | Magic | ASCII `DHIP` | `[public]` EB, RR, DC |
| 8 | 4 | Session id | u32 little-endian; 0 before login | `[public]` DC; confirmed by a device-sent frame quoted in RR |
| 12 | 4 | Request id | u32 little-endian; same number as the JSON `id` | `[public]` DC; same RR sample |
| 16 | 4 | Length of the data in this frame | u32 little-endian | `[public]` EB, RR, DC |
| 20 | 4 | Zero | meaning unknown | `[public]` EB, RR, DC |
| 24 | 4 | Total length of the message | u32 little-endian; equals offset 16 when the message fits one frame | `[public]` EB, RR, DC |
| 28 | 4 | Zero | meaning unknown | `[public]` EB, RR, DC |

- The header is followed by the JSON text of one message. `[public]` EB, RR, DC
- Frames sent by the device end with a line-feed byte after the JSON. Clients do
  not append one. `[public]` RR
- Two clients send zero in the session and request id header fields on every
  request and devices accept it; devices fill both fields in what they send.
  ef-dahua should fill them. `[public]` EB, RR, DC
- When the total length exceeds the frame length, the message continues in
  further frames, each with its own 32-byte header; the receiver concatenates
  frame data until the total is reached. `[public]` DC (one source)
- Several frames can arrive in one TCP read, and one frame can span reads. A
  receiver must parse by the header lengths, not by read boundaries.
  `[public]` RR, DC
- The session belongs to the TCP connection: after a reconnect, log in again.
  `[public]` RR

### Message shape

Request, a JSON object:

| Key | Type | Notes | Tag |
|---|---|---|---|
| `method` | string | `service.method` | `[public]` all |
| `id` | integer | positive, increases by one per request | `[public]` all |
| `session` | number or string | omitted or 0 before the challenge; then on every request | `[public]` all |
| `params` | object, array or null | Always send it, null when empty. Web clients may omit it `[public]` all, but the vendor application never did `[capture]`, and device B sends no reply at all without it, not even an error; device A accepts both `[capture]` (implementation test, 2026-12-21) | `[public]` all |
| `object` | integer | only for calls on a device-side object, see below | `[public]` GX, RR, IM, DC |

Reply:

| Key | Type | Notes | Tag |
|---|---|---|---|
| `id` | integer | echoes the request | `[public]` all |
| `session` | number or string | | `[public]` all |
| `result` | boolean, or integer | true or false; for object-creating calls, the integer object id | `[public]` IM, RR |
| `params` | object or array | the payload | `[public]` all |
| `error` | object with `code` (integer) and `message` (string) | present on failure | `[public]` all |

- Some devices report a failure with top-level `errCode` and `message` instead
  of an `error` object. `[public]` RR
- A bare `result: false` with no error also occurs, for example at the end of a
  paged listing. `[public]` RR
- Replies are matched to requests by `id`. A message with a `method` and no
  `result` is a notification from the device. `[public]` RR, DC
- No source shows more than one request outstanding on a connection; send one
  at a time. `[public]` RR, DC

Session value type: a JSON number on the framed transport. Over HTTP some
firmware returns a number and some a string; a client should send back exactly
the type it received. `[public]` RR, IM

### Login

Two calls of `global.login`. Over HTTP both go to `/RPC2_Login`.

First call, `params`:

| Key | Value | Tag |
|---|---|---|
| `userName` | account name | `[public]` all |
| `password` | empty string | `[public]` all |
| `clientType` | a client label; `Web3.0` is used by two independent clients | `[public]` IM, DC |
| `loginType` | `Direct` | `[public]` EB, IM, DC |

Challenge reply:

| Field | Value | Tag |
|---|---|---|
| `result` | false | `[public]` all |
| `error.code` | 268632079; some firmware uses 401 | `[public]` IM, DC |
| `params.realm` | string | `[public]` all |
| `params.random` | string | `[public]` all |
| `params.encryption` | name of the password scheme, normally `Default` | `[public]` IM, DC, RR |
| `session` (top level) | the session id to use from now on | `[public]` all |

Any other error at this point is a refusal (for example a locked account), and
must be reported, not retried. `[public]` RR

Second call: a new `id`, `session` set to the value from the challenge, and
`params`:

| Key | Value | Tag |
|---|---|---|
| `userName` | account name | `[public]` all |
| `password` | the digest below | `[public]` all |
| `clientType` | as in the first call | `[public]` EB, GX, RR, IM |
| `loginType` | `Direct` | `[public]` EB, IM, DC |
| `authorityType` | the `encryption` value from the challenge (`Default` if absent) | `[public]` RR, IM |
| `passwordType` | `Default`; sent by some clients, omitted by others | `[public]` GX, RR, DC |

Password digest for `encryption` = `Default`: `[public]` EB, GX, RR, IM, DC (five clients agree)

1. A = MD5 of the text `userName`, colon, `realm`, colon, `password`, written
   as 32 upper-case hexadecimal characters.
2. The value sent is MD5 of the text `userName`, colon, `random`, colon, A,
   again as 32 upper-case hexadecimal characters.

Text is encoded as UTF-8 before hashing. `[public]` EB, GX, RR, IM (DC uses
Latin-1; identical for ASCII)

For `encryption` = `Basic`, the value sent is the Base64 encoding of
`userName`, colon, `password`. `[public]` IM, DC

Success reply: `result` true, the same `session`, and
`params.keepAliveInterval`, an integer number of seconds. `[public]` EB, RR, DC

Failure: `result` false with an `error`. Devices lock an account after repeated
failures (a measured device: five failures, 300 seconds), so a client must
never retry a refused login automatically. `[public]` RR

Logout: `global.logout`, no parameters. Wait briefly for the reply before
closing so the device releases the session. An invalid-session error on logout
counts as success. `[public]` RR, IM

### Keepalive

- Method `global.keepAlive`, `params` with `timeout` (integer seconds; clients
  send the interval they are using) and `active` set to true.
  `[public]` IM, DC
- Send it somewhat more often than `keepAliveInterval`; two clients use the
  interval minus 5 seconds. If login gave no interval, use 30 seconds.
  `[public]` EB, RR, DC
- The reply has `result` true. `[public]` RR, DC
- Treat no reply within 30 seconds, or several consecutive failures, as a dead
  connection. `[public]` RR, DC
- An expired session shows up as an invalid-session error on the next call; the
  client then logs in again. `[public]` IM

### Device-side objects

Some services are used through an object created on the device.
`[public]` GX, RR, IM, DC

1. Call `<service>.factory.instance` (parameters depend on the service, often
   a `channel`). The reply's `result` is a positive integer object id; false or
   0 means refused. The recording-search service uses `factory.create`.
2. Call the service's methods with the top-level key `object` set to that id.
3. Call `<service>.destroy` with the same `object` when done, including after
   errors; objects are not released automatically.

### Batching

`system.multicall` takes as `params` an array of complete request objects, each
with its own `method`, `params`, `id` and `session`. The reply's `params` is an
array of reply objects in the same order. It is not atomic.
`[public]` RR, DC

### Notifications

- Subscribe with `eventManager.attach`, `params.codes` an array of event code
  names, or `All`. `[public]` EB, RR
- The device then sends messages with method `client.notifyEventStream`, the
  `id` of the attach request, `params.SID`, and `params.eventList`, an array of
  items with `Code`, `Action` (`Start`, `Stop`, `Pulse`), `Index` and `Data`.
  `[public]` EB, RR
- On the framed transport each notification is its own frame. `[public]` RR
- Payload detail belongs in [events-logs.md](events-logs.md).

### Error codes

All from client source code; the vendor document has no table for this channel.

| Code | Meaning | Tag |
|---|---|---|
| 268632079 | login challenge (expected) | `[public]` IM, DC |
| 268632085 | user name or password not valid | `[public]` IM |
| 268632081 | account locked | `[public]` IM, DC |
| 268632086 | device not initialised | `[public]` DC |
| 268632064 | service not found | `[public]` IM |
| 268894209 | invalid request | `[public]` IM |
| 268894210 | method not found | `[public]` IM |
| 268959743 | unspecified error | `[public]` RR |
| 285409284 | no data, e.g. no recordings in the searched window | `[public]` IM, RR |
| 287637504, 287637505 | invalid session | `[public]` IM |
| 287638033 | request too long | `[public]` RR |

### Main service port variant

JSON messages on the main service port have a different 32-byte header:
`[public]` DC, `[capture]` (both devices)

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | bytes `F6 00 00 00` in requests; the fourth byte is non-zero in device replies, meaning unknown, ignore it |
| 4 | 4 | length of the data in this frame, u32 little-endian |
| 8 | 4 | request id, u32 little-endian |
| 12 | 4 | zero in requests; 1 in some replies and notifications, meaning unknown |
| 16 | 4 | total length, u32 little-endian |
| 20 | 4 | zero |
| 24 | 4 | session id, u32 little-endian |
| 28 | 4 | zero |

- On that port login is not `global.login`. It uses binary frames, and so does
  the keepalive; see [dvrip-37777.md](dvrip-37777.md). `[public]` DC, `[capture]`
- The session number from the binary login is used in the header and as the JSON
  `session` number. `[capture]`
- Device messages end with a line feed, which the length counts. The vendor
  application ends its own with a line feed and a zero byte, also counted.
  `[capture]`
- All 223 device messages seen fitted one frame, the longest checked being
  7405 bytes, so continuation frames remain unconfirmed. `[capture]`
- Notifications use the same frames. The header's request id and the JSON `id`
  are those of the subscribing request, and `client.notifyEventStream` has the
  shape given above. `[capture]` (device B)
- An unsupported method gives error 268894210, whose message can be empty, so
  test the code and not the text. `[capture]`
- The vendor application sends some calls wrapped in `system.multiSec`, with
  `cipher`, `salt` and encrypted `content`, and on device A subscribes to events
  through `system.attachSec`, receiving `client.notifySec`. Ordinary calls,
  including configuration reads, also worked unwrapped. `[capture]`

### Calls for v1 features (names only; detail in the feature specs)

| Feature | Methods | Tag |
|---|---|---|
| Device info | `magicBox.getDeviceType`, `getSerialNo`, `getSoftwareVersion`, `getMachineName`; `global.getCurrentTime` (reply member `time`) | `[public]` RR, IM; `getDeviceType` and `getCurrentTime` on device B `[capture]` (implementation test) |
| Configuration | `configManager.getConfig` (`name`; reply `params.table`), `configManager.setConfig` (`name`, `table`) | `[public]` RR, IM |
| PTZ | `ptz.factory.instance`, `ptz.start` and `ptz.stop` (`code`, `arg1`–`arg3`), `ptz.getPresets` | `[public]` RR, IM |
| Recording search | `mediaFileFind.factory.create`, `findFile` (`condition`), `findNextFile` (`count`), `close`, `destroy` | `[public]` RR, IM |
| Log search | `log.factory.instance`, `log.startFind`, `log.getCount`, `log.doSeekFind`, `log.stopFind`, `log.destroy` | `[public]` DC (one source) |
| Events | `eventManager.attach` | `[public]` EB, RR |

## Open questions

- Whether recorders listen on port 5000. The capture settles that the main
  service port works through the tunnel, and that the web port is reachable
  there too, but no `/RPC2` login was made in it.
- Which calls newer firmware accepts only in the wrapped, encrypted form.
- Port 5000 header bytes 20–23 and 28–31, and whether its lengths count the
  trailing line feed (they do on the main service port); maximum frame size; what the session and id fields hold in
  continuation frames.
- How binary data attached to a message is framed in either direction.
- Whether the device checks the header's session and id against the JSON.
- `global.keepAlive`: not seen in the capture, where the binary keepalive was
  used, so this stays open. Sources disagree on the flag name (`active` in two independent
  clients, `action` in two related ones) and on whether `timeout` changes the
  session lifetime.
- Effect of `clientType` on device behaviour; sources use several values.
- Password schemes other than `Default` and `Basic` (several other
  `encryption` names exist; an older short hash is described by one source
  only). Which scheme the user's devices actually request.
- Encoding of non-ASCII user names and passwords before hashing.
- Whether newer firmware requires an encrypted or otherwise different login
  that these clients do not implement.
- Meaning of `params.authorization` and `params.mac` seen in some challenges.
- The HTTP and port 5000 login and framing have not been confirmed against a
  capture from an owned device.
