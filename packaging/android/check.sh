#!/bin/bash
# Checks the code that only the Android app has. Needs the same as build.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."
[ -d target/ffmpeg-arm64-v8a ] || packaging/android/ffmpeg.sh arm64-v8a
export FFMPEG_DIR=$PWD/target/ffmpeg-arm64-v8a ANDROID_JAR=$ANDROID_HOME/platforms/android-36/android.jar
export ANDROID_NDK_HOME=$ANDROID_NDK_ROOT # cargo-ndk looks for this name first
headers=$(echo "$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/sysroot)
env "BINDGEN_EXTRA_CLANG_ARGS_aarch64-linux-android=--target=aarch64-linux-android26 --sysroot=$headers" \
    cargo ndk -t arm64-v8a -P 26 clippy --locked -p dh-android -p dh-app -p dh-store -- -D warnings
