#!/bin/bash
# Builds a small FFmpeg for arm64-v8a or armeabi-v7a, which is the argument, into
# target/ffmpeg-ARGUMENT: the same parts as packaging/macos/ffmpeg.sh. Needs ANDROID_NDK_ROOT.
set -euo pipefail
cd "$(dirname "$0")/../.."
version=8.1.4
sum=8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac
tools=$(echo "$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/bin)
case "$1" in
    arm64-v8a) processor=(--arch=aarch64) compiler=aarch64-linux-android26-clang ;;
    armeabi-v7a) processor=(--arch=arm --cpu=armv7-a) compiler=armv7a-linux-androideabi26-clang ;;
    *) echo "unknown processor: $1"; exit 1 ;;
esac
prefix=$PWD/target/ffmpeg-$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 3 -o "$work/ffmpeg.tar.xz" "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz"
echo "$sum  $work/ffmpeg.tar.xz" | shasum -a 256 -c -
tar -xf "$work/ffmpeg.tar.xz" -C "$work"
cd "$work/ffmpeg-$version"
codecs=h264,hevc,mjpeg,mpeg4,aac,mp2,mp3,pcm_alaw,pcm_mulaw,pcm_s16le
# Some devices have memory pages of 16 KB, and need libraries that are laid out for it.
./configure --prefix="$prefix" --target-os=android "${processor[@]}" --enable-cross-compile \
    --cc="$tools/$compiler" --ar="$tools/llvm-ar" --nm="$tools/llvm-nm" \
    --ranlib="$tools/llvm-ranlib" --strip="$tools/llvm-strip" --host-cc=cc \
    --extra-ldflags=-Wl,-z,max-page-size=16384 --enable-pic --enable-shared --disable-static \
    --disable-programs --disable-doc --disable-debug --disable-autodetect \
    --disable-everything --disable-avdevice --disable-avfilter --disable-network \
    --enable-decoder=$codecs --enable-parser=h264,hevc,mjpeg,mpeg4video,aac,mpegaudio \
    --enable-muxer=mp4,mov --enable-demuxer=mov,h264,hevc --enable-protocol=file \
    --enable-bsf=extract_extradata,hevc_mp4toannexb,h264_mp4toannexb,aac_adtstoasc
make -j"$(getconf _NPROCESSORS_ONLN)" > /dev/null
rm -rf "$prefix"
make install > /dev/null
