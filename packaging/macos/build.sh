#!/bin/bash
# Builds the app with FFmpeg inside, a disk image for installing it, and the
# archive that installed copies update themselves from. They go to dist, or to
# the folder named by OUT.
# Signs for this Mac only, unless SIGN names a "Developer ID Application" identity.
set -euo pipefail
cd "$(dirname "$0")/../.."
sign="${SIGN:--}"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
target=$(rustc -vV | sed -n "s/^host: //p")
out="${OUT:-dist}"
app=$out/ef-dahua.app
frameworks=$app/Contents/Frameworks

# Without the paths of the person who builds it.
export RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=$HOME=~"
if [ -d target/ffmpeg ]; then
    export PKG_CONFIG_PATH="$PWD/target/ffmpeg/lib/pkgconfig" MACOSX_DEPLOYMENT_TARGET=12.0
fi
cargo build --release --locked -p dh-app --target-dir target/bundle
rm -rf "$app"
mkdir -p "$frameworks" "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/bundle/release/dh-app "$app/Contents/MacOS/ef-dahua"

# Copy every library that is not part of macOS, and those which they need.
own() { otool -L "$1" | awk 'NR > 1 { print $1 }' | grep -vE '^(/usr/lib/|/System/|@executable_path)' || true; }
collect() { # FILE ORIGIN
    local lib real name
    for lib in $(own "$1"); do
        case "$lib" in
            @*) real="$(dirname "$2")/$(basename "$lib")" ;;
            *) real="$lib" ;;
        esac
        name=$(basename "$lib")
        [ "$name" = "$(basename "$2")" ] && continue
        if [ ! -e "$frameworks/$name" ]; then
            real=$(realpath "$real")
            cp "$real" "$frameworks/$name"
            chmod u+w "$frameworks/$name"
            collect "$frameworks/$name" "$real"
        fi
        install_name_tool -change "$lib" "@executable_path/../Frameworks/$name" "$1" 2>/dev/null
    done
}
collect "$app/Contents/MacOS/ef-dahua" target/bundle/release/dh-app
for lib in "$frameworks"/*; do
    install_name_tool -id "@executable_path/../Frameworks/$(basename "$lib")" "$lib" 2>/dev/null
done

# The libraries decide which macOS is needed.
system=$(for f in "$app/Contents/MacOS/ef-dahua" "$frameworks"/*; do
    otool -l "$f" | awk '/minos/ { print $2; exit }'
done | sort -V | tail -1)
sed -e "s/@VERSION@/$version/" -e "s/@SYSTEM@/$system/" packaging/macos/Info.plist > "$app/Contents/Info.plist"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
swiftc -O -o "$work/icon" packaging/macos/icon.swift
mkdir "$work/AppIcon.iconset"
for size in 16 32 128 256 512; do
    "$work/icon" "$size" "$work/AppIcon.iconset/icon_${size}x$size.png"
    "$work/icon" $((size * 2)) "$work/AppIcon.iconset/icon_${size}x$size@2x.png"
done
iconutil -c icns -o "$app/Contents/Resources/AppIcon.icns" "$work/AppIcon.iconset"

options=()
[ "$sign" = - ] || options=(--options runtime --timestamp)
python3 packaging/notices.py > "$app/Contents/Resources/THIRD-PARTY.txt"
cp LICENSE "$app/Contents/Resources/LICENSE.txt"
for f in "$frameworks"/* "$app"; do
    codesign --force --sign "$sign" ${options[@]+"${options[@]}"} "$f" 2>&1 | grep -v 'replacing existing' || true
done
codesign --verify --deep --strict "$app"

mkdir "$work/image"
cp -R "$app" "$work/image/"
ln -s /Applications "$work/image/Applications"
name="$out/ef-dahua-$version-$target"
image="$name.dmg"
hdiutil create -quiet -ov -volname ef-dahua -srcfolder "$work/image" -format UDZO "$image"
COPYFILE_DISABLE=1 tar --no-xattrs -czf "$name.tar.gz" -C "$out" ef-dahua.app
echo "$image and $name.tar.gz, for macOS $system or later"
