# P2P by serial number

Status: implementable. Built from a public open-source client and checked
against one capture of the vendor application reaching two owned recorders:
device A (current NVR firmware, P2P version 6.7.21) and device B (old DVR
firmware, P2P version 5.1.0). The device-password step comes from the public source; a
client written from this specification has since used it successfully against
device A.
Written by analysis sessions only; see [CLEANROOM.md](../CLEANROOM.md).

Scope: resolving a serial number to a reachable peer, NAT traversal or relay, and the tunnelled byte stream.

## Sources

| Id | Source |
|---|---|
| P1 | `khoanguyen-3fc/dh-p2p`, MIT. https://github.com/khoanguyen-3fc/dh-p2p (README, `main.py`, `helpers.py`, `src/`) |
| J1 | PseudoTCP in WebRTC / libjingle, BSD-3-Clause, `p2p/base/pseudo_tcp.cc`. https://webrtc.googlesource.com/src/+/refs/branch-heads/6099/p2p/base/pseudo_tcp.cc |
| R1 | RFC 5389 (STUN), RFC 3489 (address attribute), RFC 5245 (ICE control attributes) |
| CAP | Capture of the vendor application, 2026-12-21, devices A and B |
| INV | File-level inventory of the vendor application |

`[public]` P1 together with `[capture]` means the capture agrees with P1.

## Overview

1. Ask the cloud which P2P server the device is registered with.
2. Read the device's ports and password salt.
3. Ask for a direct channel, and in parallel reserve a relay.
4. Probe the device's addresses with inverted STUN messages.
5. On success open a pseudo-TCP link directly; otherwise open it to the relay.
6. Inside the link, open one channel ("realm") per TCP connection to a device
   port and carry its bytes.

`[public]` P1, `[capture]`

The tunnel is not encrypted. Device traffic crosses the internet, and the relay
operator, exactly as the device protocol sends it. `[capture]`

## 1. Cloud requests

### Transport

- Host `www.easy4ipcloud.com`, UDP port 8800. The name resolves to many
  addresses; use one address for the whole session. `[public]` P1, `[capture]`
- One request or reply per UDP datagram, in HTTP/1.1 text form with CRLF line
  ends. Verbs are `DHGET` (no body) and `DHPOST` (body). `[public]` P1, `[capture]`
- Replies are matched by the `CSeq` header, which echoes the request's value.
  `[capture]`
- Resend an unanswered request unchanged after about 0.5 s, then after about
  1 s more. `[capture]`
- The vendor application first tries `p2p.dolynksecurity.com` port 8800 with a
  different account. It never answered in the capture and both devices were
  reached through `www.easy4ipcloud.com`. `[capture]`

### Headers

| Header | Value | Tag |
|---|---|---|
| `CSeq` | any 32-bit integer, decimal, may be negative | `[public]` P1, `[capture]` |
| `Authorization` | `WSSE profile="UsernameToken"` | `[public]` P1, `[capture]` |
| `X-WSSE` | `UsernameToken Username="U", PasswordDigest="D", Nonce="N", Created="T"` | `[public]` P1, `[capture]` |
| `Content-Type` | present but empty, when there is a body | `[public]` P1, `[capture]` |
| `Content-Length` | body length, when there is a body | `[public]` P1, `[capture]` |
| `X-Version`, `X-ToUType`, `x-pcs-request-id` | sent by the vendor application; not needed | `[capture]`; optional per `[public]` P1 |

### Signature

- D = Base64 of the 20-byte SHA-1 of this text, joined without separators:
  N, T, the literal `DHP2P`, a colon, U, a colon, K. `[public]` P1
- N is a random 32-bit integer in decimal. T is an ISO 8601 time to the second,
  either UTC with `Z` or local time with an offset. `[public]` P1, `[capture]`
- U = `cba1b29e32cb17aa46b8ff9e73c7f40b`,
  K = `996103384cdf19179e19243e959bbf8b`. These identify the client software,
  not a user. `[public]` P1
- The formula and constants reproduced the digest of every request signed with
  this U in the capture. `[capture]`

### Calls

`{SN}` is the serial number. Bodies are XML with a `body` root element.

| Step | Request | To | Reply body | Tag |
|---|---|---|---|---|
| a | `DHGET /probe/p2psrv` | cloud | none; 200 means the server is up | `[public]` P1, `[capture]` |
| b | `DHGET /online/p2psrv/{SN}` | cloud | `US` = address:port of the device's P2P server; `DS` also present, unused | `[public]` P1, `[capture]` |
| c | `DHGET /probe/device/{SN}` | `US` | none; 200 means the device is online | `[public]` P1, `[capture]` |
| d | `DHGET /info/device/{SN}` | `US` | `DevVersion`, `Info` (section 2) | `[public]` P1, `[capture]` |
| e | `DHGET /online/relay` | cloud | `Address` = relay directory | `[public]` P1, `[capture]` |
| f | `DHGET /relay/agent` | `Address` | `Agent` = relay address:port, `Token` | `[public]` P1, `[capture]` |
| g | `DHPOST /relay/start/{Token}`, body element `Client` = `:0` | `Agent` | `SID`, `Time` (30 in the capture, presumably seconds) | `[public]` P1, `[capture]` |
| h | `DHPOST /device/{SN}/p2p-channel` | cloud | section 4 | `[public]` P1, `[capture]` |
| i | `DHPOST /device/{SN}/relay-channel` | cloud | the answer comes from `Agent` | `[public]` P1, `[capture]` |

Socket rules:

- Request h and all later traffic with the device must use one local UDP
  socket, because the device sees that socket's public mapping. `[public]` P1, `[capture]`
- Requests f, g, i and all later traffic with the relay must share a second
  socket. `[public]` P1, `[capture]`
- Calls a to d may use any socket. `[capture]`

## 2. Device information

- `Info` is Base64 of data encrypted with AES-256 in OFB mode, with a fixed key
  and IV shared by all devices. Key: the 32 ASCII characters
  `kRjmsUB&ezmdGLL67H#$ojw@XflcaIaf`. IV: the 16 ASCII characters
  `MydvJw*Iw1w&i^kk`. `[public]` P1, `[capture]` (device A decrypted)
- The plain text is JSON with `httpport`, `privport` (main service port),
  `rtspport`, `tlsprivport` and `randsalt`. `[public]` P1, `[capture]`
- Old firmware returns an empty `Info`. It then has no salt.
  `[public]` P1, `[capture]` (device B)

### Port lookup for old firmware

When `Info` is empty the ports must come from elsewhere: device B used a main
service port and web port that were not the defaults. The vendor application
gets them from a separate web service. `[capture]`

- HTTP `POST /webservice/GetDeviceInterface?wsdl` to `www.easy4ip.com` port 80,
  `Content-Type: text/xml; charset=UTF-8`. `[capture]`
- The body is a SOAP 1.1 envelope whose body element is
  `getDeviceByDevSequence` in namespace `http://webservice.ddns.dahua.com/`,
  with one child `devSequence` holding the serial number. `[capture]`
- The reply's `return` element holds JSON text, with its quotes XML-escaped, in
  which `port` (main service port), `httpport` and `rtspport` are numbers and
  `p2ptype` is the text `dhp2p`. It needed no authentication. `[capture]`
- Checked against use: every channel the vendor application opened to a main
  service port or web port, on both devices, went to the `port` or `httpport`
  value. `rtspport` was not used. For device B none of the three has its
  default value. `[capture]`

This is plain HTTP and discloses the serial number, so use it only when `Info`
is empty, and allow the user to set ports by hand.

## 3. Device-password authentication

Bodies of `p2p-channel` and `relay-channel` can carry these elements:

| Element | Value | Tag |
|---|---|---|
| `CreateDate` | current Unix time in seconds | `[public]` P1, `[capture]` |
| `DevAuth` | see below | `[public]` P1, `[capture]` |
| `Nonce` | random 32-bit integer in decimal, new per request | `[public]` P1, `[capture]` |
| `RandSalt` | the device's `randsalt`; the element is left out if there is none | `[public]` P1, `[capture]` |
| `UserName` | device account name | `[public]` P1, `[capture]` |

- Key H: MD5 of the text user name, colon, `Login to ` followed by the salt,
  colon, password; written as 32 upper-case hexadecimal ASCII characters. With
  no salt the middle part is `Login to ` with its trailing space. `[public]` P1
- `DevAuth` = Base64 of HMAC-SHA256 with key H (the 32 characters) over
  `Nonce`, `CreateDate` and a payload, joined without separators. The payload is
  the encrypted `LocalAddr` text for `p2p-channel` with `IpEncrptV2`, and empty
  for `relay-channel`. `[public]` P1
- The vendor application sent these elements for both devices. `[capture]`
  Some devices accept the calls without them; those that need them answer 403.
  `[public]` P1

A client should always send them, since it has the credentials anyway.

Confirmation: on 2026-12-21 the implementation session reported that a client
written from this specification connected to device A, including this step with
a salt. This was a live connection, not part of the capture. The case without a
salt is less certain: the session reports that the P2P connection to device B
succeeds too, but some devices accept the calls without checking these elements,
so that does not prove the values right.

## 4. Direct channel request

Body elements of `p2p-channel`, after the authentication elements:

| Element | Value | Tag |
|---|---|---|
| `Identify` | 8 random bytes in lower-case hexadecimal, separated by spaces, without zero padding (`b`, not `0b`) | `[public]` P1, `[capture]` |
| `IpEncrptV2` or `IpEncrpt` | `true`; selects how `LocalAddr` is hidden | `[public]` P1, `[capture]` |
| `LocalAddr` | the client's LAN addresses, comma separated, then colon and the local port of this socket | `[capture]`; single address in P1 |
| `NatValueT` | the client's NAT type; optional | `[capture]`; absent in P1 |
| `version` | `5.0.0` in P1, `6.7.2` in the vendor application | `[public]` P1, `[capture]` |

Hiding `LocalAddr`:

- `IpEncrptV2`, used when the device has a salt: AES-256-OFB, then Base64. The
  key is PBKDF2-HMAC-SHA256 of H, salt = `Nonce` as decimal text, 20000
  rounds, 32 bytes. The IV is the 16 ASCII characters `2z52*lk9o6HRyJrf`.
  `[public]` P1
- The device's reply uses the same nonce and so the same key stream; the
  capture confirms this stream reuse. `[capture]`
- `IpEncrpt`, used when the device has no salt: every octet of each IPv4
  address is replaced by 255 minus its value. The port is unchanged.
  `[capture]`

Replies, both to the same `CSeq`:

1. Usually `100 Trying` first; ignore it. `[public]` P1, `[capture]`
2. `200 Server Nat Info!` with the device's side: `[public]` P1, `[capture]`

| Element | Meaning | Tag |
|---|---|---|
| `Identify` | the device's 8 bytes | `[capture]` |
| `PubAddr` | the device's public address:port | `[public]` P1, `[capture]` |
| `LocalAddr` | the device's LAN address:port, hidden as flagged by `IpEncrptV2`; plain when `IpEncrpt` is `false` | `[public]` P1, `[capture]` |
| `PortMapAddr` | another candidate address:port; may be absent | `[capture]` |
| `Policy` | `p2p,udprelay` for both devices | `[capture]` |
| `NatValueT` | the device's NAT type | `[capture]` |

`403` means authentication is required or was refused. `[public]` P1 Its body can
hold `ErrCode` and `Error`; `DevPwd_InvalidSalt` was reported for a request
without the authentication elements. `[public]` P1 (issue 2)

## 5. Probing

Probes are STUN messages with every byte of the datagram replaced by its
bitwise complement. `[public]` P1, `[capture]` The layouts below are after
undoing that. P1 treats the cookie as random; the capture shows it is the
standard one.

| Offset | Size | Field | Tag |
|---|---|---|---|
| 0 | 2 | type: 0x0001 request, 0x0101 success response | `[capture]`, R1 |
| 2 | 2 | length of what follows the 20-byte header | `[capture]`, R1 |
| 4 | 4 | magic cookie 0x2112A442 | `[capture]`, R1 |
| 8 | 12 | transaction id: random in a request, copied into its response | `[public]` P1, `[capture]` |

Attributes, each a 2-byte type and 2-byte length, big-endian:

| Type | Length | Value | Used in | Tag |
|---|---|---|---|---|
| 0x802A | 8 | the sender's own `Identify` bytes | requests | `[capture]` |
| 0x8029 | 8 | the sender's own `Identify` bytes | responses | `[capture]` |
| 0x0004 | 8 | 0x0001, port (2 bytes), IPv4 address (4 bytes) | all requests; the client's responses | `[capture]` |

In a request the address attribute holds the address the request is sent to. In
a response its content varied: the client sent the device's decrypted
`LocalAddr`, the device sent the client's public or a private address. Do not
rely on it when receiving. `[public]` P1, `[capture]`

Requests travel both ways at once, on the socket that sent `p2p-channel`. The
device starts sending on its own after its `200 Server Nat Info!`, without
waiting for the client. `[capture]`

#### Client requests

1. As soon as `200 Server Nat Info!` arrives, send a request to `LocalAddr`,
   `PortMapAddr` and `PubAddr`, 30 to 45 ms apart, each with a new transaction
   id. The first left 11 to 72 ms after the reply and the one to `PubAddr` 54 to
   115 ms after it. `[capture]`
2. Keep going without waiting for answers: next, ports close to the one in
   `PubAddr`. `[capture]`
3. If a round brings nothing, repeat it. In a first attempt the vendor
   application covered 18 addresses three times in about 2.0 s.
   `[capture]`
4. If that fails, it makes a second attempt about 3.8 s after the first: new
   socket, new `p2p-channel` request with `NatValueT` 0, then `PubAddr`, its
   neighbour ports and many random ports on the `PubAddr` host, about 40 ms
   apart, for up to 18 s. `[capture]`

#### Two ways to complete

Either can happen, and a client must handle both. Both were seen with device A.

| Case | First packet from the device | Client then sends | Device then sends | Tag |
|---|---|---|---|---|
| 1. The device's request arrives first | 44-byte request (0x0001) | one 44-byte response (0x0101), attributes 0x8029 and 0x0004, with the device's transaction id | five 32-byte responses | `[capture]` (3 times) |
| 2. The device answers the client's request | 44-byte response (0x0101) with the client's transaction id | five 32-byte responses, all at once | nothing; continue | `[capture]` (3 times) |

- A 32-byte response is the header and attribute 0x8029 only. It repeats the
  same transaction id and carries the sender's own `Identify`. `[capture]`
- So the side that receives the 44-byte response confirms it with five 32-byte
  responses. `[capture]`
- All of these go to, and are accepted from, the address the device's packet
  came from. That address is the peer from now on, even if it is not an
  advertised candidate. `[capture]`
- The client then sends the connect packet of section 7 to that address, 17 to
  91 ms after its last or the device's last 32-byte response. `[capture]`

#### Results in the capture

| Device | Attempts | Result | Tag |
|---|---|---|---|
| A | 4 | all direct, on the first attempt, through `PubAddr`; first device packet 130 to 164 ms after the reply, 15 to 50 ms after the request to `PubAddr` | `[capture]` |
| B, first attempts | 5 | none direct | `[capture]` |
| B, second attempts and one later single attempt | 3 | two direct after 3.05 and 3.15 s, on ports 6804 and 19 away from `PubAddr`; one failed after 18 s | `[capture]` |

- Device A was not on the client's LAN: the public addresses of the two sides
  differed, and nothing came back from `LocalAddr` or `PortMapAddr`.
  `[capture]`
- Device A had an easy NAT: its `PubAddr`, `PortMapAddr` and `LocalAddr` all
  showed the same port, and `NatValueT` was 0. The client's NAT also kept its
  port numbers. `[capture]`
- The `NatValueT` sent for device A was 268435455, the "not yet known" value, so
  no earlier NAT test was needed. `[capture]`

#### Order relative to the relay

For device A, in milliseconds after the `p2p-channel` request: `[capture]`

| Time | Event |
|---|---|
| 0 | `p2p-channel` sent; at the same moment the relay directory and agent calls |
| 34 | `relay/start` sent |
| 457 | `200 Server Nat Info!` received |
| 485 | `relay-channel` sent, and first probe sent |
| 571 | probe to `PubAddr` |
| 582 | the relay's `200 Server Nat Info!` |
| 586 | connect packet to the relay |
| 587 | first packet from the device on the direct path |
| 649 | the device's five confirmations |
| 696 | connect packet to the device; 0x17 sent to the relay |
| 822 | 0x18 received from the relay |

(0x17 is sent only here, after the direct path has answered.)

The relay was therefore ready at about the same moment as the direct path. The
vendor application did not open channels on the relay while probing was under
way. A client that takes the first working path will usually end up on the
relay; allow probing about 2 s after the `200 Server Nat Info!` before settling
for it. The 2 s figure is a recommendation based on the first-attempt length
above.

If a client only ever gets the relay, check in this order (advice, not
observation):

1. The probes leave from the same socket as `p2p-channel`, and `LocalAddr`
   carries that socket's port.
2. The device's own requests are answered, not only the client's awaited.
3. Case 2 is confirmed with the five 32-byte responses.
4. A request goes to `PubAddr` within about 100 ms. Many NATs drop the device's
   packets until the client has sent something to that address.
5. Probing is not stopped when the relay becomes ready, and 0x17 is not sent
   before probing succeeds.
6. The client's own NAT and firewall are the same as in the capture. A NAT that
   changes ports for each destination, a VPN, or a mobile network can defeat
   this.

P1 gives up after 5 s without an answer. `[public]` P1

## 6. Relay

- `relay-channel` carries the authentication elements, then `agentAddr` = the
  `Agent` address:port. It tells the device to join the relay.
  `[public]` P1, `[capture]`
- When the device has joined, `Agent` sends `200 Server Nat Info!` to the relay
  socket. `[public]` P1, `[capture]`
- Open the pseudo-TCP link of section 7 to `Agent`, then open channels on it
  directly. `[public]` P1, `[capture]`
- **Do not send 0x17 on a link that is to carry channels.** 0x17 hands the
  session over to a direct path (section 8). `[public]` P1, whose relay mode
  skips it; `[capture]`
- The relay carries the same packets as a direct path. Device B's live view ran
  this way, over 8 MB in the capture. `[capture]`

### 0x17 ends the use of a relay link

- The vendor application opened channels on two relay links, both to device B,
  30 channels in all. It sent 0x17 on neither. `[capture]`
- It sent 0x17 on five other relay links, each time only after probing had
  succeeded, and after waiting up to 33 s with nothing but heartbeats. No
  channel had been opened on them. `[capture]`
- After 0x18 those links went silent. No channel was opened on them and neither
  side sent heartbeats any more, in one case for the remaining 305 s of the
  capture. `[capture]`
- So a client must keep the relay link unmarked while probing, and choose once:
  either send 0x17 and move to the direct link, or never send it and open
  channels on the relay. If 0x17 was already sent, a new relay session is
  needed to use the relay (inference).
- Observation outside the capture: the implementation session reported on
  2026-12-21 that after 0x17 and 0x18 on the relay, device B answered `CONN` on
  every channel but returned no data. Device A also answered `CONN` in that
  state, but no data was sent to it there, so it was not tested. `CONN`
  alone does not show that a relay link can still carry data.
- Confirmed on device B, outside the capture: the implementation session
  reported on 2026-12-21 that with 0x17 no longer sent on the relay link, login
  and live view work over it.

### Start of a working relay link (device B)

Every packet up to the first channel data. "Ack" is a packet without data.
`[capture]`

| Time, ms | From | Content | Sequence | Acknowledgement |
|---|---|---|---|---|
| 0 | client | connect, flag 0x02, 4 bytes | 0 | 0 |
| 125 | relay | connect, flag 0x02, 4 bytes | 0 | 4 |
| 141 | client | ack | 4 | 4 |
| 297 | client | 0x13, 12 bytes | 4 | 4 |
| 481 | relay | ack | 4 | 16 |
| 510 | client | 0x11, 20 bytes | 16 | 4 |
| 641 | relay | ack, then 0x12 `CONN`, 16 bytes | 4 | 36 |
| 654 | client | ack | 36 | 20 |
| 655 | client | 0x10 with 32 bytes of data | 36 | 20 |
| 760 | relay | 0x10 with 84 bytes of data | 20 | 80 |

- The second relay link, to the web port, had the same order: connect, ack,
  0x13, ack, 0x11, ack, `CONN`, ack, 0x10. `[capture]`
- The heartbeat before the first 0x11 comes from the regular 5 s timer. Nothing
  shows that it is required, but it is the only message in this sequence that a
  minimal client might not send.
- The last word of the packet header repeats the peer's clock, and is 0 only in
  the client's connect packet. `[capture]`
- The only cloud requests while the link opened were unrelated: online checks,
  NAT tests and the LAN broadcast. There was one `relay-channel` request per
  link, with `CreateDate`, `DevAuth`, `Nonce`, `UserName` and `agentAddr`, and no
  other element. `[capture]`

There is also a TCP relay (`tcprelay-channel`, then
`POST /tcprelay/client-bind` with the token on a TCP connection). Device A
accepted it, device B refused it with 403, and it never carried device data in
the capture. It is not needed. `[capture]`

## 7. Pseudo-TCP link

The link is the PseudoTCP protocol of J1, which has a public BSD-licensed
implementation, with the conversation number set to ASCII `PTCP`. The capture
matches J1 field for field. This corrects P1, which reads the last three words
as packet and message counters. `[public]` J1, `[capture]`

### Packet header (24 bytes, big-endian)

| Offset | Size | Field | Name in P1 | Tag |
|---|---|---|---|---|
| 0 | 4 | ASCII `PTCP` | magic | `[public]` P1, `[capture]` |
| 4 | 4 | sequence: stream offset of this packet's first data byte | sent | `[public]` J1, `[capture]` |
| 8 | 4 | acknowledgement: next stream offset expected | recv | `[public]` J1, `[capture]` |
| 12 | 1 | option marker: 0, or 1 when a missing-range option is present | pid | `[capture]` |
| 13 | 1 | flags: 0x02 control (connect), 0x04 reset | pid | `[public]` J1; 0x02 `[capture]` |
| 14 | 2 | receive window in bytes | pid | `[public]` J1, `[capture]` |
| 16 | 4 | sender's clock in milliseconds | lmid | `[public]` J1, `[capture]` |
| 20 | 4 | last clock value received from the peer, 0 if none | rmid | `[public]` J1, `[capture]` |

### Rules

- Both sequence spaces start at 0. `[public]` J1, `[capture]`
- Connect: each side sends one packet with flag 0x02 and the 4 data bytes
  `00 03 01 00` (connect, then a window-scale option of length 1 and value 0).
  These 4 bytes count in the sequence space. `[public]` J1, `[capture]`
- Data packets hold up to 1292 bytes after the header. `[capture]`
- Acknowledge with an empty packet, or with any data packet. A packet without
  data does not advance the sequence. `[public]` J1, `[capture]`
- Resend unacknowledged data. J1 uses a resend timer from measured round-trip
  time, at least 250 ms and at first 3 s, with TCP-style congestion control.
  `[public]` J1 Device retransmissions were seen. `[capture]`
- Respect the peer's window, and advertise real free buffer space.
  `[public]` J1 Without window scaling at most 65535 bytes can be in flight,
  which limits speed to 65535 bytes per round trip.

P1 does not reorder or resend, so it is not a model for this layer.

### Missing-range option

When data is missing, the receiver sets offset 12 to 1 and places an option
block between the header and any data. The block is not part of the stream.
`[capture]`

| Offset | Size | Field | Tag |
|---|---|---|---|
| 0 | 1 | number of bytes that follow in the block | `[capture]` |
| 1 | 1 | 0 | `[capture]` |
| 2 | 1 | length of the rest: 4 plus 4 per range | `[capture]` |
| 3 | 4 | the acknowledgement number again, little-endian | `[capture]` |
| 7 | 4 each | one missing range: first and last byte, inclusive, relative to the acknowledgement number, two u16, little-endian | `[capture]` |

The reading was checked against the actual gaps in the capture. On one link 986
of 1082 options matched exactly, including one with two ranges. The rest,
and all 10 on a second link, did not match; packets arriving while the option
was being sent would explain that, but it was not proven. A client must be able to skip the block on
receive. Sending it is an optimisation. `[capture]`

## 8. Messages inside the link

The stream after the 4 connect bytes is a sequence of messages. Five links from
the capture, about 22 MB in all, parsed completely with this layout.
`[capture]`

Header, 12 bytes, big-endian:

| Offset | Size | Field | Tag |
|---|---|---|---|
| 0 | 1 | type | `[public]` P1, `[capture]` |
| 1 | 3 | data length; filled only for type 0x10, else 0 | `[public]` P1, `[capture]` |
| 4 | 4 | realm (channel id), 0 for link messages | `[public]` P1, `[capture]` |
| 8 | 4 | 0 | `[public]` P1, `[capture]` |

| Type | Data | Meaning | Tag |
|---|---|---|---|
| 0x10 | the counted bytes | channel data, up to 1280 bytes per message in the capture | `[public]` P1, `[capture]` |
| 0x11 | 8 bytes: port as u32, then `7F 00 00 01` | open a channel to that TCP port on the device | `[public]` P1, `[capture]` |
| 0x12 | 4 bytes: ASCII `CONN` or `DISC` | channel opened, or closed | `[public]` P1, `[capture]` |
| 0x13 | none | heartbeat | `[public]` P1, `[capture]` |
| 0x17 | none | client to relay: hand over to the direct path and request a sign value; ends the use of the relay link | `[public]` P1, `[capture]` |
| 0x18 | 4 bytes | relay to client: the sign value | `[public]` P1, `[capture]` |
| 0x19 | 4 bytes: the sign value | client to device, on the direct link | `[public]` P1, `[capture]` |
| 0x1A | 4 bytes, meaning unknown | device's answer to 0x19 | `[public]` P1, `[capture]` |
| 0x1B | none | client's answer to 0x1A | `[public]` P1, `[capture]` |

In the capture every message began at a packet start, but the sequence space is
one byte stream, so a receiver should not depend on that. `[capture]`

### Direct link start-up

Do this only after probing has succeeded:

1. The relay link is already open and idle, with heartbeats only. Send 0x17 on
   it and receive 0x18. The relay is thus needed even when the direct path
   works, and cannot be used for channels afterwards (section 6).
   `[public]` P1, `[capture]`
2. Open a second link, with its own sequence spaces, to the device on the
   direct socket. The vendor application sent its connect packet and 0x17 at
   the same moment. `[public]` P1, `[capture]`
3. Send 0x19 with the sign value, receive 0x1A, send 0x1B.
   `[public]` P1, `[capture]`
4. Bind channels.

The sign value is opaque: pass it on unchanged. `[public]` P1, `[capture]`

### Channels

- The client picks a random non-zero 32-bit realm and sends 0x11. The device
  answers 0x12 `CONN`. Wait for it before sending data. `[public]` P1, `[capture]`
- The address in 0x11 was 127.0.0.1 in all 41 channel openings, for both
  devices, and the port was always the lookup's `port` or `httpport`.
  `[capture]`
- On device B's relay links the client's first data follows `CONN` after 4 to
  20 ms, once after 136 ms. No
  wait or extra message is needed. `CONN` takes 0.1 to 0.6 s on the relay.
  `[capture]`
- The 0x10 messages are the same for both devices and both directions: the
  length counts data only, bytes 8 to 11 are zero, there is no padding, and each
  packet holds exactly one whole message. Checked on about 18,000 messages.
  `[capture]`
- Many channels can be open on one link, to different ports: 37777 or the
  device's own setting for control and media, and the web port, were seen.
  `[capture]`
- Either side closes with 0x12 `DISC`, and the other answers with `DISC`. The
  message can arrive twice; ignore repeats and data for closed realms.
  `[capture]`
- On device B, nothing was sent before the first channel was opened except the
  connect packets, acknowledgements and one heartbeat. The control channel was
  the first channel, and the login frame its first data, 14 ms after `CONN`. No
  0x17 to 0x1B exchange took place, because the link ran over the relay.
  `[capture]`
- Every channel opened in the capture was answered with `CONN`, and none was to
  a closed port. How a closed port is reported is unknown. Do not take `CONN` as
  proof that something listens there: the capture neither shows nor excludes
  `CONN` for a closed port.

### Heartbeat

Both sides send 0x13 about every 5 s on every open link, including idle ones.
`[public]` P1, `[capture]`

## Differences between the two devices

| | Device A, 6.7.21 | Device B, 5.1.0 | Tag |
|---|---|---|---|
| `Info` | encrypted JSON | empty | `[capture]` |
| Salt | yes | none | `[capture]` |
| Address hiding | `IpEncrptV2` | `IpEncrpt`, complemented octets | `[capture]` |
| Device's `LocalAddr` | encrypted | plain | `[capture]` |
| Path used for video | direct | UDP relay | `[capture]` |

## LAN shortcut (not needed)

The vendor application also broadcasts
`DHPOST /device/{SN}/local-channel` to UDP port 28591 with a different account
name, `P2PClient`. Neither device answered. `[capture]`

## Open questions

- H for a device without a salt: P1 states that the realm text is `Login to `
  with nothing after it. No public source was found that uses the serial number
  instead, although the serial number is what device B puts in its own login
  realm (see [dvrip-37777.md](dvrip-37777.md)). The capture cannot decide it.
  Keep the empty form.
- `DevAuth` for a device without a salt: whether the hashed payload contains
  the `IpEncrpt` address text or is empty. Try the address first and then
  empty, but stop after two refusals, since failures may lock the account.
- How the 0x18 sign value is used by the device, and whether it checks it.
- Why the vendor application's second attempt for device B sometimes fails.
- Meaning of the `NatValueT` numbers, and of the 0x1A data.
- How the device reports a refused port, and how many channels it allows.
- Link idle timeout, and how to detect a dead peer (P1 and J1 do not say).
- Credentials for the newer `p2p.dolynksecurity.com` service, and whether any
  device is registered only there.
- IPv6: only IPv4 was seen.
