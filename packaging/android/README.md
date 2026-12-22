# Android

`build.sh` makes a debug app, and `build.sh release` one for everybody. They need JDK 17,
Gradle 9, Ninja, `cargo-ndk`, the NDK, the build tools and platform 36 of the Android SDK,
and the Rust targets `aarch64-linux-android` and `armv7-linux-androideabi`.

## The key

Android installs an update only if it was signed with the same key as the installed app.
**If the key is lost, nobody can update any more.** Whoever has the key and its password can
make updates that Android accepts.

Make it once, in a place outside of the repository, and keep a copy of the file and the
password somewhere safe:

```bash
packaging/android/key.sh ~/ef-dahua-android.p12
```

Give both to the release workflow. The second command asks for the password:

```bash
base64 < ~/ef-dahua-android.p12 | gh secret set ANDROID_KEY
```

```bash
gh secret set ANDROID_KEY_PASSWORD
```

Without them, the workflow makes no release; when it is started by hand, it leaves the file
unsigned.
