# Contributing

Reports of how the app works with your device help as much as code does.

## Reporting a problem

Open an [issue](https://github.com/3ig/ef-dahua/issues) with the version of the app, your
system, and the model and firmware of the device. **Remove serial numbers, passwords, IP
addresses and pictures of private places first.** Report weaknesses as
[SECURITY.md](SECURITY.md) says, not in an issue.

This shows how a device answers, without names, serial numbers or pictures:

```bash
cargo run -p dh-cli -- --serial SERIAL features
```

## Changing the code

1. Read [CLEANROOM.md](CLEANROOM.md). If you have looked at the manufacturer's code, by
   disassembly for example, you can help with `specs/` but not with code for the same part
   of the protocol. Say in the pull request where your knowledge comes from.
2. Read [AGENTS.md](AGENTS.md). It is written for coding agents, but the commands, the
   layout and the style are the same for people.
3. For larger changes, open an issue first.
4. The checks in AGENTS.md must pass.

By contributing you agree that your work is under the licence of the project,
GPL-3.0-or-later.
