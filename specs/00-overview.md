# Overview

Status: updated from a capture of the vendor application with two owned
recorders (2026-12-21). The inventory is complete at file level.
Written by analysis sessions only; see [CLEANROOM.md](../CLEANROOM.md).

Scope: port and protocol map; which protocol serves which v1 feature.

## Sources

| Id | Source |
|---|---|
| W1 | Dahua wiki, "Port Forwarding Theory". https://dahuawiki.com/Remote_Access/Port_Forwarding_Theory |
| W2 | Dahua wiki, "P2P Troubleshoot Checklist". https://dahuawiki.com/FAQ/P2P_Troubleshoot_Checklist |
| F1 | FFmpeg `libavformat/dhav.c`. https://github.com/FFmpeg/FFmpeg/blob/master/libavformat/dhav.c |
| INV | File-level inventory of the vendor desktop application for macOS, version string V1.003.0000002.0, build dated June 2024: file names, library dependency lists, exported symbol names, and the plain-text configuration files shipped beside the executable. No disassembly. |

## Facts

### Device-side ports

| Port | Transport | Purpose | Tag |
|---|---|---|---|
| 37777 | TCP | The device's main service port ("TCP port"); the one the vendor tells users to forward for remote access by client software | `[public]` W1, W2 |
| 80 | TCP | HTTP: web interface, and the other port the vendor tells users to forward | `[public]` W1 |

Default numbers of the UDP service, HTTPS and RTSP ports are in
[dvrip-37777.md](dvrip-37777.md); the discovery ports are in
[discovery.md](discovery.md). ONVIF is not covered.

### Cloud endpoints used for P2P by serial number

The vendor application ships two plain-text server lists and a settings file
that repeats them. `[static]` INV

| Role as named in the configuration | Hostnames | Tag |
|---|---|---|
| P2P servers | `p2p.dolynksecurity.com`, `www.easy4ipcloud.com`, `www.dahuap2pcloud.com` | `[static]` INV |
| Easy4IP servers | `www.easy4ip.com`, `www.dahuap2p.com` | `[static]` INV |

- The settings file groups them as an older set (`www.easy4ipcloud.com` with
  `www.easy4ip.com`, and `www.dahuap2pcloud.com` with `www.dahuap2p.com`) and a
  newer set containing only `p2p.dolynksecurity.com` with no Easy4IP companion.
  `[static]` INV
- No port numbers appear in these files. `[static]` INV The P2P servers listen on
  UDP 8800. `[capture]`
- The difference in role between a "P2P server" and an "Easy4IP server" is not
  stated in the files. `[static]` INV

### How the vendor application is put together

This matters because it shows which protocol families a replacement has to
speak. Names are given only to identify components.

| Component (file) | What its exported interface shows | Tag |
|---|---|---|
| Network SDK (`libdhnetsdk.so`) | About 2,100 C entry points covering login and logout, live view, playback by file and by time, download, recording search, PTZ, configuration get and set, device log queries, event listening, and LAN device search. It has no dependency on the P2P library. | `[static]` INV |
| Configuration SDK (`libdhconfigsdk.so`) | Converts between configuration structures and text; used together with the network SDK. | `[static]` INV |
| P2P library (`libP2PDll.dylib`) | A small C interface (connect to a server, query server / device / channel status, add and remove a mapped port, disconnect) over two internal groups: a NAT-traversal group (STUN messages, STUN client, ICE agent and sessions, candidates, TURN messages) and a tunnel group (hole-punch "link through" in direct, local, relay and TCP-relay variants; a pseudo-TCP reliable stream; proxy channels and sessions; a WSSE-style HTTP authentication helper; a device-password authentication helper; an AES cipher helper). Bundles its own OpenSSL, XML and JSON libraries. | `[static]` INV |
| Device client wrapper (`libDVRIPClient.dylib`) | Depends on the network SDK, configuration SDK and stream library; sits between the application logic and the SDK. | `[static]` INV |
| Player (`libplay.so`) | Decoding and rendering; depends only on the render engine. | `[static]` INV |
| Stream libraries (`libStreamSvr.so`, `libStream.so`, `libStreamParser.a`, `libStreamConvertor.so`) | Stream parsing for many container and elementary-stream formats, and conversion for export. | `[static]` INV |
| RTSP library (`libRTSPSDK.dylib`) | An RTSP client exists in the bundle; which features use it is unknown. | `[static]` INV |
| Second network SDK (`libavnetsdk.so`) | A second, differently named SDK of similar size; its role is unknown. | `[static]` INV |
| Local services | Two loopback TCP ports, 12100 and 12101, used between the application and its helper daemon. Not a device protocol; nothing to implement. | `[static]` INV |

Conclusions that follow from the inventory:

- The P2P library exposes "add a mapped port" rather than any media or control
  call, and the network SDK does not link to it. So P2P provides a tunnel that
  ends in a local port, and the ordinary device protocols run through that
  tunnel unchanged. A client needs the P2P layer plus the same device protocol
  it would use on a LAN. `[static]` INV
- The traversal design is of the ICE family: STUN binding, candidate exchange,
  and relay fallbacks over both UDP and TCP. `[static]` INV
- The reliable stream inside the tunnel is a pseudo-TCP over UDP. `[static]` INV
- Requests to the cloud service carry a WSSE-style authentication header, and
  there is a separate authentication step that involves the device password.
  `[static]` INV
- Every v1 feature of the vendor application goes through the network SDK
  session opened on the device's main service port. `[static]` INV

### What the capture settled

- The main service port carries both protocols on one connection: a binary login
  and keepalive, then JSON messages, text commands and a few binary queries.
  `[capture]`
- Each live or playback stream uses its own additional connection to the same
  port, so a P2P session needs one tunnel channel for control plus one per open
  stream. `[capture]`
- A device's service ports can be non-default, and must be looked up; see
  [p2p-easy4ip.md](p2p-easy4ip.md). `[capture]`

### Feature map (provisional)

| v1 feature | Carried by | Spec | Confidence |
|---|---|---|---|
| Reach a device by serial number | Cloud lookup, NAT traversal or relay, pseudo-TCP tunnel to a device TCP port | [p2p-easy4ip.md](p2p-easy4ip.md) | Specified; `[public]` and `[capture]` |
| Device management (add, log in, device info) | Session on the main service port (37777), through the tunnel | [dhip-rpc.md](dhip-rpc.md), [dvrip-37777.md](dvrip-37777.md) | Used by the vendor application on both devices `[capture]` |
| Live view | Media connection on the main service port, carrying DHAV frames | [media-dhav.md](media-dhav.md), [dvrip-37777.md](dvrip-37777.md) | Specified; `[capture]` |
| PTZ | Calls on the control session | [ptz.md](ptz.md) | Specified from public sources; detection and moving work on device A `[capture]` |
| Recording search, playback, export | `mediaFileFind` calls on the control session, plus a media connection | [playback.md](playback.md), [dvrip-37777.md](dvrip-37777.md) | Specified; works on both devices `[capture]`; event marks and end of file `[public]` only |
| Device configuration | Named configuration get/set on the control session | [config-schema.md](config-schema.md) | Not yet specified |
| Alarm centre | Event subscription on the control session | [events-logs.md](events-logs.md) | Not yet specified |
| Log search | Log query calls on the control session | [events-logs.md](events-logs.md) | Not yet specified |
| Reach a device by address or host name | Same session, over plain TCP to the service port | [dvrip-37777.md](dvrip-37777.md) | Specified from public sources, tried only with a simulated recorder |
| LAN discovery (not needed for P2P-only use) | Separate UDP protocol | [discovery.md](discovery.md) | Specified from public sources, not yet tried |

## Open questions

- Whether the newer P2P host speaks the same protocol; it never answered in the
  capture, and both owned devices were reached through the older one.
- The port and use of ONVIF on these devices.
- Whether a client can use RTSP for media and JSON-RPC over HTTP for control
  through the same tunnel, avoiding the binary protocol. The public P2P client
  does tunnel RTSP, and the capture shows the web port tunnelled, so this looks
  workable, but it has not been tried on the owned devices.
- Role of the second network SDK and of the RTSP library in the vendor
  application.
