<p align="center">
  <img src="packaging/icon.png" width="96" alt="">
</p>

<h1 align="center">ef-dahua</h1>

<p align="center">
  A fast, native app for Dahua cameras and recorders.<br>
  For macOS, Windows, Linux, Android and Android TV. Free software, written from scratch in Rust.
</p>

<p align="center">
  <a href="https://github.com/3ig/ef-dahua/releases/latest">Download</a> ·
  <a href="#getting-started">Getting started</a> ·
  <a href="#building-from-source">Build from source</a> ·
  <a href="CONTRIBUTING.md">Contribute</a>
</p>

![Four cameras of a recorder, live, side by side](docs/images/live.jpg)

<sub>The pictures in this file show invented scenes and devices.</sub>

## What it does

- **Live view** of up to 16 cameras in a grid, in full quality (HD) or from the
  substream (SD), which saves bandwidth.
- **Recordings** on a timeline with motion marks: several cameras in step, from half
  to eight times normal speed, or picture by picture.
- **Clips and snapshots.** Parts of recordings are saved as MP4 in their original
  quality, without encoding them again.
- **Camera movement** for cameras that can pan, tilt and zoom, with their presets.
- **Connects by serial number** (P2P), without port forwarding, or by IP address.
- **On phones, tablets and TVs too.** Everything works by touch or with a TV's remote
  control. Video is decoded by the hardware where there is any for it.
- **Opens the device's own web page** in your browser, also by serial number, for the
  settings that this app does not have.
- **Updates itself** from this repository, if you want it to.
- No account, no cloud service of its own, no telemetry.

![A recording with its timeline](docs/images/recordings.jpg)

## Status

This is an early version. It was tried with two real recorders, both connected by
serial number: a current one reached directly, and an older one through the
manufacturer's relay.

| | |
| --- | --- |
| Live view, recordings, clips, SD substream | Tried with both recorders |
| Moving a camera (PTZ) | Tried with one |
| Opening the device's web page | Tried with both recorders |
| macOS on Apple silicon | In daily use |
| Linux | Passes its tests and opens on a virtual screen (ARM); not tried on a real desktop yet |
| Windows, macOS on Intel | Not tried yet |
| Android TV | Tried on one TV (Android 11), with a simulated recorder |
| Android phones and tablets | Tried in an emulator, with a simulated recorder |
| Devices added by IP address | Not tried with a real device yet |
| Sound, marks for persons and vehicles | Tried with a simulated recorder only |
| Alarms, device settings, device log, finding devices in the network | Planned |

Access control, attendance and video intercom are not planned.
[Tell us](https://github.com/3ig/ef-dahua/issues) how it works with your device.

## Getting started

Get the file for your computer from the
[latest release](https://github.com/3ig/ef-dahua/releases/latest):

| System | File |
| --- | --- |
| Mac with Apple silicon | `…-aarch64-apple-darwin.dmg` |
| Mac with an Intel processor | `…-x86_64-apple-darwin.dmg` |
| Windows 10 or later | `…-x86_64-pc-windows-msvc.zip` |
| Linux (Ubuntu 24.04, Debian 13 or newer) | `…-linux-gnu.AppImage` |
| Android 8 or later, Android TV | `…-android.apk` |

- **macOS:** open the image and drag the app to Applications. The app is not notarized
  by Apple, so macOS refuses to open it the first time. Allow it in System Settings →
  Privacy & Security → Open Anyway.
- **Windows:** unpack the whole folder to a place that you may write to, and start
  `ef-dahua.exe`. SmartScreen may warn, because the program is not signed.
- **Linux:** make the file executable and start it.
- **Android:** open the file on the device. The app is not in Google's store, so Android
  asks you to allow installing apps from the program that you opened it with. It asks
  the same for ef-dahua at its first update, and may close the app then. On a TV, use
  a file manager or `adb install`. The TV shows as many HD cameras smoothly as its hardware
  can decode, often only two; use SD for more.

Then choose **Add device** and enter the serial number, which is on the label of the
device and in its menu, with the user name and password of the device. Press `?` for
the keyboard shortcuts.

## Security and privacy

- Passwords are kept in the keychain of your system, and only if you ask for it.
- With a serial number, the app asks the manufacturer's P2P servers for the way to the
  device, as the manufacturer's own apps do. **That tunnel is not encrypted**: this is
  how the protocol works. Use a long, unique password for each device.
- While the web page of a device is open by serial number, programs on your computer can
  reach that page too. It still asks for its own login. The way to it closes ten minutes
  after its last use, or with the app.
- Once a day the app asks GitHub for the newest version. GitHub sees your IP address
  then, and nothing about your devices. Turn it off in Help → About ef-dahua, or on
  Android behind the version number below the list of devices.
- An update is installed only when you ask for it, and only if its checksum is the one
  that GitHub publishes. Android also checks that it was signed with the same key.

See [SECURITY.md](SECURITY.md) for reporting a weakness.

## Building from source

You need Rust 1.85 or later, libclang, `pkg-config` and the development files of
FFmpeg 5.1 to 8.

<details>
<summary>macOS</summary>

```bash
brew install ffmpeg@8 pkgconf
```

```bash
export PKG_CONFIG_PATH="$(brew --prefix ffmpeg@8)/lib/pkgconfig"
```

</details>

<details>
<summary>Debian and Ubuntu</summary>

```bash
sudo apt-get install build-essential pkg-config libclang-dev libfontconfig1-dev libxkbcommon-dev libwayland-dev libx11-dev libasound2-dev libavcodec-dev libavformat-dev libavutil-dev libswscale-dev
```

</details>

<details>
<summary>Windows</summary>

Install the C++ build tools of Visual Studio and LLVM. Set `FFMPEG_DIR` to a folder
with a shared build of FFmpeg, and add its `bin` folder to `PATH`.

</details>

```bash
cargo run --release -p dh-app
```

The scripts in [packaging](packaging) make the files of a release. The Android app has
[its own instructions](packaging/android/README.md).

There is also a tool for the command line, for example to find out why a device does
not answer:

```bash
cargo run -p dh-cli -- --help
```

## How it is made

| Path | Purpose |
| --- | --- |
| [`specs`](specs) | Descriptions of the protocols |
| [`crates/dh-proto`](crates/dh-proto) | Messages, codecs and authentication; no input or output |
| [`crates/dh-transport`](crates/dh-transport) | TCP and the P2P tunnel |
| [`crates/dh-client`](crates/dh-client) | What one can ask a device |
| [`crates/dh-media`](crates/dh-media) | Streams, decoding, MP4 |
| [`crates/dh-store`](crates/dh-store) | Saved devices, passwords and settings |
| [`crates/dh-update`](crates/dh-update) | New versions, with [self_update](https://github.com/jaemk/self_update) |
| [`crates/dh-app`](crates/dh-app) | The app, with [Slint](https://slint.dev) |
| [`crates/dh-android`](crates/dh-android) | Starts it on Android |
| [`crates/dh-cli`](crates/dh-cli) | The command-line tool |

The protocols were described first, by people and tools that did not write the app;
the app was written from those descriptions only. It contains no code or files of the
manufacturer. [CLEANROOM.md](CLEANROOM.md) has the rules, and every contribution must
keep to them.

## Licence

[GPL-3.0-or-later](LICENSE). Releases contain [FFmpeg](https://ffmpeg.org) and other
libraries; their licences come with them in `THIRD-PARTY.txt`.

This project is independent. It is not made, endorsed or supported by Dahua Technology.
"Dahua" is a trademark of its owner and is used here only to say which devices the app
works with. Use it only with devices that you own or may access.
