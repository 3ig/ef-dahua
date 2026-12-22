# Instructions for coding agents

ef-dahua is a client for Dahua cameras and recorders, for desktops and Android: Rust,
Slint, FFmpeg.
[README.md](README.md) says what it does and lists the crates.

## Clean room: read this first

[CLEANROOM.md](CLEANROOM.md) binds you. A session is one of two kinds, never both.

- **Implementation** (the usual kind): use only `specs/` and public documentation. Never
  open the manufacturer's applications, libraries, decompiler output or raw captures,
  even if they are on this computer. Do not edit `specs/`. If a spec is missing or
  wrong, say what is unknown and stop there; do not guess a protocol.
- **Analysis**: writes `specs/` only, with a provenance tag on every fact.

## Commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p dh-app
```

All three checks must pass on macOS, Windows and Linux. The tests need no device and no
network. One test uses the real keychain and is ignored by default.

`dh-app` opens a window. For a change that can be seen, look at the window too: debug
builds have the hidden options `--simulator PORT` (a simulated recorder on this computer,
its password in `SIMULATOR_PASSWORD`) and `--update-server URL`. `--file RECORDING.dav`
plays a recording without a device.

## Where things are

- `dh-proto` does no input or output. Everything it parses comes from the network: check
  every length, never panic, and add a test for damaged input.
- `dh-client/tests/simulated.rs` has a simulated device. Add what your change needs.
- `dh-app/src/engine.rs` runs beside the window and talks to the device; `lib.rs` owns
  the window. They talk through channels. Never block the window's thread.
- `dh-app/ui/*.slint` is the window. Colours and sizes come from `theme.slint`, controls
  from `widgets.slint`. Every control needs an accessible name and works by keyboard.
- `dh-android` and `packaging/android` make the Android app from the same window.
  `system.rs` is the way to its Java code, `hardware.rs` decodes video there, and
  `focus.rs` moves the focus with a remote control. After changing them, run
  `packaging/android/check.sh`, and look at a phone and a TV: `MainActivity` takes the
  debug options `SIMULATOR_PORT`, `SIMULATOR_PASSWORD` and `UPDATE_SERVER` as extras.
- `dh-update` replaces the installed app. Its tests cover each kind of installation;
  packaging scripts and file names in `packaging/` must keep matching it.

## Style

- Small, plain code. Comments say why, in simple sentences, not what.
- Text in the window is plain English: say what happened and what the user can do. No
  codes or protocol words.
- Fields saved by `dh-store` need a default, so that older files still load.
- Update `CHANGELOG.md` for changes that users notice. Say in the README's status table
  only what was really tried, and with what.

## Devices are real

- Never send a request that restarts, resets or reconfigures a device, and no command
  whose effect the specs do not state.
- Never repeat a login that was refused: devices lock the account.
- Only move a camera when the user has asked for it.

## Private data

Never put serial numbers, passwords, public IP addresses, device names or pictures of
real devices into code, tests, specs, commits, issues or logs. Screenshots show invented
scenes only.

## Releases

1. Set the version in `Cargo.toml` and add its section to `CHANGELOG.md`.
   Each part of the version must stay below 100, for Android.
2. Push the tag `vVERSION`. The release workflow builds every platform and makes a draft.
3. A person tries the files, then publishes the draft. Installed copies offer it from then
   on, so do not publish on your own.
