# LAN discovery

Status: specified from public sources; **untried on a device by this project**. The
user has no device on the local network.
Written by analysis sessions only; see [CLEANROOM.md](../CLEANROOM.md).

Scope: finding devices on the local network, and recognising those that have not
been set up. Connecting to an address, found or typed, is in
[dvrip-37777.md](dvrip-37777.md), section "Direct connection by address".

## Sources

Licences are given because some sources may be read for facts only.

| Id | Source |
|---|---|
| DC | `mcw0/DahuaConsole`, MIT. https://github.com/mcw0/DahuaConsole (`net.py`): both forms |
| US | `julienblitte/UniversalScanner`, LGPL-3.0. https://github.com/julienblitte/UniversalScanner (commit `416445f`; `Dahua1.cs`, `Dahua2.cs`, `doc/protocols.html`): both forms |
| RD | `rroller/dahua`, MIT. https://github.com/rroller/dahua (commit `2f18a27`; `discovery.py`): the author states tests on one recorder, one door station and two indoor monitors |
| DT | `rooterkyberian/dahua-tools`, MIT. https://github.com/rooterkyberian/dahua-tools (commit `76cb761`; `dahua_discover.py`) |
| DA | `b-ovsepian/dahua-audit`, MIT. https://github.com/b-ovsepian/dahua-audit (commit `573bba9`; `discovery.py`) |
| OB | openHAB `dahuadoor` binding, EPL-2.0. https://github.com/openhab/openhab-addons (commit `ce6493b`; `DahuaDiscoveryService.java`) |
| VG | `OpenIPC/vigil`, GPL-3.0, read for facts only. https://github.com/OpenIPC/vigil (commit `d7d0387`; `disc_proto.h`, `discovery.c`, `docs/api.md`) |
| IB | `xyron-robotics/ConfigurarCameras`, no licence, read for facts only. https://github.com/xyron-robotics/ConfigurarCameras (commit `469fbeb`; `fonte/API-INTELBRAS.md`): measurements with 33 devices of an OEM brand, and with three factory-new cameras |
| AR | `Phenomite/AMP-Research`, page for port 37810. https://github.com/Phenomite/AMP-Research: one sample reply; amplification figures |
| SK | Field notes of the vendor SDK's Java interface, in a third-party copy. https://github.com/faradzhalelov/dahua_net_sdk (`DEVICE_NET_INFO_EX.java`). Describes the SDK, not the network messages |
| AP | Apple TN3179, local network privacy. https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy |

## Facts

### Overview

| | Newer form | Older form |
|---|---|---|
| Transport | UDP, device port 37810 | UDP, device port 5050 |
| Sent to | multicast 239.255.255.251 and broadcast; also one address directly | broadcast; also one address directly |
| Content | 32-byte `DHIP` header and JSON | binary |
| Reply goes to | the sender's address and port | the sender's address and port |
| Tag | `[public]` DC, US, DT, DA, VG, IB | `[public]` DC, US |

Neither needs a login. `[public]` RD, DA Send the newer form always. The older one is
for old devices; which firmware answers only that is not documented.

### Newer form: request

One datagram: header, then JSON text. All numbers little-endian. `[public]` DC, DT,
RD, VG

| Offset | Size | Value |
|---|---|---|
| 0 | 4 | 32, the header size (bytes `20 00 00 00`) |
| 4 | 4 | ASCII `DHIP` |
| 8 | 8 | 0 (session, request number) |
| 16 | 4 | length of the JSON in bytes |
| 20 | 4 | 0 |
| 24 | 4 | length of the JSON again |
| 28 | 4 | 0 |

JSON: `method` = `DHDiscover.search`; `params` = an object with `mac`, an empty
text, and `uni`, the number 1. `[public]` DC, DT, RD, DA, OB, VG, IB

- The meaning of `uni` is not documented. US sends 0 and also listens on the
  multicast group; the others send 1 and get replies at their own port. So 1
  probably asks for a unicast reply (inference). Send 1.
- IB adds a top-level `id`. `[public]` IB Not needed.
- **The header is required and must be exact.** Four tested devices ignored bare
  JSON. With the letters of `DHIP` in reverse order only one of them answered.
  `[public]` RD

### Newer form: reply

Same header, then JSON, which may end with zero bytes or a line feed. `[public]`
RD, OB, IB `method` is `client.notifyDevInfo`. `[public]` US, VG, IB, AR The
content is in `params.deviceInfo`, except `mac`, which is a top-level member beside
`method`. `[public]` DT, IB, AR

| Wanted | Member of `deviceInfo` | Notes | Tag |
|---|---|---|---|
| Serial number | `SerialNo` | text | `[public]` US, RD, IB, AR |
| MAC address | top-level `mac` | with colons | `[public]` DT, IB, AR |
| IPv4 | `IPv4Address`: `IPAddress`, `SubnetMask`, `DefaultGateway`, `DhcpEnable` | may be `0.0.0.0` | `[public]` US, IB, AR |
| IPv6 | `IPv6Address`: `IPAddress`, `LinkLocalAddress`, `DefaultGateway`, `DhcpEnable` | addresses carry a prefix length, `/64`: cut it off | `[public]` US, AR |
| Service port | `Port` | number, e.g. 37777 | `[public]` IB, AR, VG |
| HTTP port | `HttpPort` | number; 80 and 8081 seen | `[public]` IB, RD |
| Model | `DeviceType` | text | `[public]` US, RD, IB, AR |
| Kind | `DeviceClass` | `IPC` camera, `NVR`, `VTO` door station, `VTH` indoor monitor, `BSC` access control. Other values exist | `[public]` RD, IB |
| Name | `MachineName` | often equal to the serial number | `[public]` IB, AR |
| Firmware | `Version` | text | `[public]` RD, IB, AR |
| Brand | `Vendor`, `Manufacturer` | can be `Private` or `General` on OEM devices | `[public]` VG, AR |
| Channels | `VideoInputChannels`, `RemoteVideoInputChannels` | local and network inputs; a network recorder reports the second | `[public]` RD, AR |
| Set up or not | `Init` | see below; may be missing | `[public]` DT, IB |

- **No member gives a login or protocol version.** `Version` is the firmware. The
  first login reply shows the form the device accepts.
- Every member can be missing. IB's defaults: `HttpPort` 80, setup state unknown.
  `[public]` IB For `Port` use 37777.
- OB also expects a variant with the members directly in `params`, `Mac` inside it
  and `SoftwareVersion` instead of `Version`. `[public]` OB No sample was found.
  Accept both, at no cost.
- Size: about 800 bytes in one sample. `[public]` AR Use a receive buffer of 64 KiB.
- A client's own request can come back by loopback; skip messages whose `method` is
  `DHDiscover.search` and that have no device data. `[public]` DA, VG

### Older form: request

32 bytes, no data. `[public]` DC, US

| Offset | Bytes |
|---|---|
| 0 to 3 | `A3 01 00 01` |
| 16 | `02` |
| others | 0 |

### Older form: reply

Three parts. Numbers little-endian; IPv4 addresses as four bytes in the usual
order. `[public]` DC, US

| Offset | Size | Meaning | Tag |
|---|---|---|---|
| 0 | 1 | `B3` | `[public]` DC, US |
| 2 | 1 | length of part 2 | `[public]` US |
| 20 | 2 | length of part 3 | `[public]` US |
| 32 | 8 | firmware version, four u16 | `[public]` DC |
| 40 | 16 | name (DC) or model (US), text padded with zeros | the sources differ |
| 56 | 4 | IPv4 address | `[public]` DC, US |
| 60 | 4 | subnet mask | `[public]` DC, US |
| 64 | 4 | gateway | `[public]` DC, US |
| 68 | 4 | DNS server | `[public]` DC, US |
| 94 | 2 | HTTP port | `[public]` DC |
| 96 | 2 | HTTPS port | `[public]` DC |
| 98 | 2 | **TCP service port** | `[public]` DC |
| 100 | 2 | highest number of connections | `[public]` DC |
| 102 | 2 | SSL port | `[public]` DC |
| 104 | 2 | UDP service port | `[public]` DC |
| 120 | from byte 2 | part 2: MAC address as 17 characters, then the model, if any | `[public]` US |
| after it | from byte 20 | part 3: lines `Name:value`, ended by CR LF or LF, among them `SerialNo` and `IPv6Addr` | `[public]` US |

- The total length must be 120 plus both lengths; otherwise drop it. `[public]` US
- A model in part 2 replaces the text at offset 40. `[public]` US
- `IPv6Addr` can hold several values separated by `;`, each with a prefix length.
  Take the first. `[public]` US
- Only DC describes the ports. If offset 98 is 0, use 37777.
- No field for the setup state is known.

### Sending on several interfaces

Do this for every IPv4 interface that is up and not loopback: `[public]` VG, IB

1. Open one UDP socket, bound to that interface's address and a free port. The
   replies come to this port, so 37810 is not needed. `[public]` DA, VG
2. Allow broadcast. Set the outgoing multicast interface to this one, with a
   multicast hop limit of 1 or 2. `[public]` PD, VG
3. Send the newer form to 239.255.255.251, to 255.255.255.255 and to the
   interface's own broadcast address, port 37810. `[public]` IB
4. Send the older form to the two broadcast addresses, port 5050. `[public]` DC for
   255.255.255.255; the interface's own address is an inference.
5. An error on one interface or address must not stop the others. `[public]` DA

- 255.255.255.255 otherwise leaves only by the default route, which is why each
  socket must be tied to its interface. `[public]` VG
- Point-to-point and VPN interfaces: skip them unless the user selects one
  (recommendation).
- Multicast and broadcast do not cross routers. For another subnet, or a device that
  does not answer them, send the same request directly to the address the user
  typed. `[public]` RD, VG
- Do not scan ranges of addresses.

(PD is `OpenIPC/python-dhip`, listed in [ptz.md](ptz.md).)

### Timing

| Source | Behaviour |
|---|---|
| RD | one request to one address, waits 2 s: devices answer quickly or not at all |
| DT, DA, DC | one request, waits 3 s |
| VG | three requests, 1 s apart, within a scan of 3 s; forgets a device 10 minutes after its last answer |
| OB | one request, listens 10 s |
| IB | 35 replies from 33 devices within 3 s |

`[public]` Recommended: send at 0, 1 and 2 s, listen until 5 s, show each device
as it arrives. Repeat only when the user asks, or while the list is open at most
every 30 s. The numbers after "Recommended" are a choice, not a measurement.

A device that was just switched on answered ARP about one minute before discovery.
`[public]` IB

### IPv6

- The SDK can report that a device was found through an IPv6 multicast search, so
  such a search exists. `[public]` SK Its group address was not found in any source;
  do not guess. **Discovery is IPv4 only for now.**
- IPv4 replies carry the IPv6 addresses, see above.
- A link-local address (`fe80::`) works only together with the interface on which
  the reply arrived; keep that interface with it.

### Which address to use

- Use `IPAddress` if it equals the sender's address. If it is missing, invalid or
  `0.0.0.0`, use the sender's address. `[public]` US
- If they differ, show both and let the user choose (recommendation).
- Devices also answered from another subnet, where they could not be reached by IP.
  `[public]` IB So compare the address with the interface's subnet, and say "found,
  but in another network range" instead of a general connection error. Do not
  change the computer's or the device's address.

### The same device twice

One device answers once per request, per target address and per interface.
`[public]` IB With both forms it can also appear in each. Merge in this order:

1. equal serial numbers, compared without regard to case;
2. otherwise equal MAC addresses, after removing separators and case;
3. otherwise, only if neither reply has serial or MAC, equal address and port.

`[public]` RD, OB, IB use serial or MAC; the order is a recommendation.

- **Never merge by address alone.** Factory-new cameras all use the same address
  (192.168.1.108); three of them on one switch appeared with three MAC
  addresses. `[public]` IB
- A recorder with two network ports can have two MACs and one serial (inference):
  keep both addresses on one entry.
- Take missing members from the other replies; prefer the newer form.
- A serial that is already in the app, also as a P2P device, is the same device.
  Mark it as known and offer to add the local address; do not change it silently.

### Devices that have not been set up

`Init` is a number of bit fields. Only its two lowest bits matter here:

| `Init` modulo 4 | Meaning |
|---|---|
| 0 | old device without a setup step; treat as normal |
| 1 | **not set up**: no account exists yet |
| 2 | set up |
| 3, or `Init` missing | unknown; treat as normal |

`[public]` DT, SK; IB saw 2 on five different working models and 1 on three
factory-new cameras. SK's text belongs to an SDK field with the same two bits; that
it is the same value as `Init` is confirmed by DT and IB, not by the vendor.

- Do not compare the whole number: working devices sent values such as 3210 or
  3734. `[public]` IB
- For 1, say that the device must first be set up with the vendor's tool or web
  page, and offer no login.
- The login can also show this state: result bytes 01 11 or 01 12
  ([dvrip-37777.md](dvrip-37777.md)), or error 268632086
  ([dhip-rpc.md](dhip-rpc.md)). Trust these more than discovery.
- The same UDP port accepts requests that create accounts, change addresses and
  reset passwords. They are deliberately not described here. The app must never
  send any method other than `DHDiscover.search` to it.

### Security

A reply is an unauthenticated UDP packet. Anyone on the network can send one, with
any serial, address and name.

Not to be trusted (all of this is reasoning from the protocol, not from a source):

- Every member, `SerialNo` included. The serial of an owned device is public
  knowledge to anyone who can send a search.
- `Init`: a false "not set up" must lead to a message only.
- Text: limit the length, remove control characters, show it as plain text. Check
  that ports are 1 to 65535. Limit the number of entries, for example to 256.
- Addresses: ignore loopback, multicast, broadcast and unspecified ones. Do not
  connect to a public address because a reply names it.

Not to be sent to an address that merely answered:

- **No login, no password digest, no saved password**, not even when the serial
  matches a saved device. Log in only after the user has chosen that entry and
  confirmed the address.
- Reason: the device chooses the realm and the random number. A false device thus
  receives digests against which passwords can be tried offline. It can also pass
  on the challenge of the real device and use the answer there. The second digest
  is worse still: it depends on an 8-character value of the password that has no
  salt ([dvrip-37777.md](dvrip-37777.md)).
- For a saved device whose realm is known, stop and ask if the realm changed. This
  catches simple mistakes such as an address now used by another device, but not a
  false device that repeats the real realm.
- Never the 16 bytes of login form V, and never a login with `encryption` =
  `Basic`: both reveal the password itself.
- No account name, no names or serials of other devices, no P2P credentials.

Network behaviour:

- Send only to the local network or to one address typed by the user. Devices
  answer with about 30 times the data of the smallest request, and this port is
  used in attacks with false sender addresses. `[public]` AR So never search on public
  addresses, and do not answer requests on 37810.
- A firewall that blocks incoming UDP gives an empty list without any error.
  `[public]` IB Say so in the message for an empty list.
- macOS 15 and later asks the user for permission to use the local network, for broadcast,
  multicast and connections to local addresses. `[public]` AP The application needs
  a text for that question. A refusal also looks like "nothing found".

## Open questions

- Everything above on a device. In particular: whether current recorders still
  answer the older form, and which old ones answer only that.
- Meaning of `uni`; group address of the IPv6 search.
- Offset 40 of the older reply: name or model.
- Whether `Port` follows a changed service port, and whether it means the plain or
  the TLS service if a device has both.
- Whether discovery can be switched off on a device, and whether it is on by
  default in current firmware.
- Real values of `Init` on recorders of this brand.

## Test plan for somebody with a device

Read-only; no login is needed for steps 1 to 5. Note the model and firmware, but
remove serial, MAC and addresses before sharing results.

1. Computer and device on one switch. Search. Expected: one entry within 2 s with
   serial, model, address and ports equal to the device's own menu.
2. Send each form alone, then to multicast only and to broadcast only. Note which
   ones are answered, from which address and port.
3. Computer on cable and Wi-Fi together: still one entry.
4. Block incoming UDP, or refuse the local network permission: empty list with the
   right hint.
5. Type the device's address from another subnet: reply to the direct request.
6. Change the service port on the device, search again: does `Port` follow?
7. Only with a new or factory-reset device: is it shown as not set up, and is no
   login offered? Do not reset a device in use for this.
8. Then the connection tests in [dvrip-37777.md](dvrip-37777.md).
