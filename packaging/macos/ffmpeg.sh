#!/bin/bash
# Builds a small FFmpeg into target/ffmpeg: only the parts that the app uses, and
# for older versions of macOS than Homebrew's. build.sh uses it if it is there.
set -euo pipefail
cd "$(dirname "$0")/../.."
version=8.1.4
sum=8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-12.0}"
prefix=$PWD/target/ffmpeg
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 3 -o "$work/ffmpeg.tar.xz" "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz"
echo "$sum  $work/ffmpeg.tar.xz" | shasum -a 256 -c -
tar -xf "$work/ffmpeg.tar.xz" -C "$work"
cd "$work/ffmpeg-$version"
codecs=h264,hevc,mjpeg,mpeg4,aac,mp2,mp3,pcm_alaw,pcm_mulaw,pcm_s16le
./configure --prefix="$prefix" --cc=clang --enable-shared --disable-static \
    --disable-programs --disable-doc --disable-debug --disable-autodetect \
    --disable-everything --disable-avdevice --disable-avfilter --disable-network \
    --disable-x86asm --enable-decoder=$codecs --enable-parser=h264,hevc,mjpeg,mpeg4video,aac,mpegaudio \
    --enable-muxer=mp4,mov --enable-demuxer=mov,h264,hevc --enable-protocol=file \
    --enable-bsf=extract_extradata,hevc_mp4toannexb,h264_mp4toannexb,aac_adtstoasc
make -j"$(sysctl -n hw.ncpu)" > /dev/null
rm -rf "$prefix"
make install > /dev/null
