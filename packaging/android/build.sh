#!/bin/bash
# Builds the Android app. Without an argument: a debug build for 64-bit devices, or for
# those in ABIS. With "release": one file for all devices, into dist or the folder named
# by OUT. It still has to be signed; see sign.sh.
# Needs ANDROID_HOME, ANDROID_NDK_ROOT, JDK 17, cargo-ndk, Gradle, and Ninja for 32 bits.
set -euo pipefail
cd "$(dirname "$0")/../.."
kind="${1:-debug}"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
source=$PWD/packaging/android/app/src
rm -rf "$source/main/jniLibs" "$source/release/assets"
# For Slint, which otherwise looks for the oldest version that the app runs on.
export ANDROID_JAR=$ANDROID_HOME/platforms/android-36/android.jar
# The build of Skia for 32 bits, for which there is no ready-made one, and cargo-ndk
# look for other names. On GitHub's computers those lead to an older NDK.
export ANDROID_NDK=$ANDROID_NDK_ROOT ANDROID_NDK_HOME=$ANDROID_NDK_ROOT
headers=$(echo "$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/sysroot)
options=(--locked -p dh-android)
abis="${ABIS:-arm64-v8a}"
if [ "$kind" = release ]; then
    abis="${ABIS:-arm64-v8a armeabi-v7a}"
    export RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=$HOME=~"
    options+=(--release)
fi
for abi in $abis; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android clang=$target ;;
        armeabi-v7a) target=armv7-linux-androideabi clang=armv7a-linux-androideabi ;;
        *) echo "unknown processor: $abi"; exit 1 ;;
    esac
    [ -d "target/ffmpeg-$abi" ] || packaging/android/ffmpeg.sh "$abi"
    # The headers refuse a target without a version of Android. cargo-ndk sets the same
    # variable without the version, but with underscores, which come second. So this has
    # to name the folder of the headers too, or those of this computer may be used.
    env "FFMPEG_DIR=$PWD/target/ffmpeg-$abi" "BINDGEN_EXTRA_CLANG_ARGS_$target=--target=${clang}26 --sysroot=$headers" \
        cargo ndk -t "$abi" -P 26 -o "$source/main/jniLibs" build "${options[@]}"
    cp "target/ffmpeg-$abi"/lib/*.so "$source/main/jniLibs/$abi/"
done
# It is a part of libdh_android.so already.
rm -f "$source"/main/jniLibs/*/libandroid_native_keyring_store.so
# Without it, a debug build has 400 MB.
"$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/bin/llvm-strip --strip-debug "$source"/main/jniLibs/*/*.so
if [ "$kind" = release ]; then
    mkdir -p "$source/release/assets"
    cp LICENSE "$source/release/assets/"
    python3 packaging/notices.py --android "$source/release/assets/THIRD-PARTY.txt"
fi
apks=packaging/android/app/build/outputs/apk
rm -rf $apks # Gradle would leave gaps when it changes an old file
gradle --quiet -p packaging/android "assemble$(tr '[:lower:]' '[:upper:]' <<< "${kind:0:1}")${kind:1}" -Pversion="$version"
if [ "$kind" = release ]; then
    mkdir -p "${OUT:-dist}"
    unsigned=${OUT:-dist}/ef-dahua-$version-android-unsigned.apk
    cp $apks/release/app-release-unsigned.apk "$unsigned"
    echo "$unsigned"
else
    find $apks -name '*.apk'
fi
