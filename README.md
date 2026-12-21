# ef-dahua

An independent, open-source desktop client for Dahua cameras and recorders,
for macOS, Windows and Linux. Written from scratch in Rust; see
[CLEANROOM.md](CLEANROOM.md) for how it stays independent of vendor code.

**Status:** skeleton. Nothing talks to a device yet.

## v1 scope

- Add devices by P2P serial number or by IP; LAN discovery
- Live view grid, main/sub stream, PTZ
- Recording search, playback, clip export, snapshots
- Device configuration, alarm centre, device log search

Access control, attendance and video intercom are not planned for v1.

## Layout

| Path | Purpose |
| --- | --- |
| `specs/` | Protocol specifications (written by analysis sessions only) |
| `crates/dh-proto` | Framing, codecs, authentication; no I/O |
| `crates/dh-transport` | Direct TCP and P2P tunnel behind one trait |
| `crates/dh-client` | High-level device API |
| `crates/dh-media` | Stream demux, decode, export |
| `crates/dh-store` | Device list, layouts, credentials |
| `crates/dh-cli` | Headless command-line tool |
| `crates/dh-app` | Desktop UI (Slint) |

## Build

```bash
cargo build --workspace
```

```bash
cargo run -p dh-app
```

## Licence

GPL-3.0-or-later.
