#!/bin/bash
# Makes the key that signs the Android app. Do this once, and keep the file and its
# password: without them, installed copies can never be updated.
# The argument is the new file, outside of this repository. Needs Java.
set -euo pipefail
[ $# = 1 ] || { echo "usage: key.sh NEW_FILE"; exit 1; }
[ ! -e "$1" ] || { echo "$1 exists already"; exit 1; }
keytool -genkeypair -keystore "$1" -storetype PKCS12 -alias ef-dahua \
    -keyalg RSA -keysize 4096 -validity 36500 -dname "CN=ef-dahua"
chmod 600 "$1"
