#!/bin/bash
# Signs dist/ef-dahua-VERSION-android-unsigned.apk, or the one in the folder named by OUT.
# KEY is the file with the key and ANDROID_KEY_PASSWORD its password. See README.md.
# Needs ANDROID_HOME and Java.
set -euo pipefail
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
file=${OUT:-dist}/ef-dahua-$version-android
"$ANDROID_HOME/build-tools/36.0.0/apksigner" sign --ks "$KEY" --ks-pass env:ANDROID_KEY_PASSWORD \
    --v4-signing-enabled false --out "$file.apk" "$file-unsigned.apk"
rm "$file-unsigned.apk"
"$ANDROID_HOME/build-tools/36.0.0/apksigner" verify --print-certs "$file.apk" | grep 'SHA-256'
echo "$file.apk"
