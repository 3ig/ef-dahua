#!/bin/bash
# Builds an AppImage with FFmpeg inside, and the archive that installed copies
# update themselves from. They go to dist, or to the folder named by OUT.
# TOOLS names a folder with linuxdeploy and appimagetool; see tools.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
target=$(rustc -vV | sed -n 's/^host: //p')
out="${OUT:-dist}"
mkdir -p "$out"
out=$(realpath "$out")
tools=$(realpath "${TOOLS:-target/tools}")

export RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=$HOME=~"
cargo build --release --locked -p dh-app --target-dir target/bundle

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app=$work/AppDir
mkdir -p "$app/usr/share/doc/ef-dahua"
cp target/bundle/release/dh-app "$work/ef-dahua"
cp LICENSE "$app/usr/share/doc/ef-dahua/"
python3 packaging/notices.py > "$app/usr/share/doc/ef-dahua/THIRD-PARTY.txt"
cp packaging/icon.png "$work/ef-dahua.png"

# These tools are AppImages themselves. This works without FUSE too.
export APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1
# These libraries are loaded while the app runs, so linuxdeploy does not see them.
loaded=()
for library in libxkbcommon.so.0 libxkbcommon-x11.so.0 libXcursor.so.1 libXi.so.6; do
    loaded+=(--library "/usr/lib/$(uname -m)-linux-gnu/$library")
done
"$tools/linuxdeploy" --appdir "$app" --executable "$work/ef-dahua" "${loaded[@]}" \
    --desktop-file packaging/linux/ef-dahua.desktop --icon-file "$work/ef-dahua.png"
image="$out/ef-dahua-$version-$target.AppImage"
ARCH=$(uname -m) "$tools/appimagetool" --no-appstream --runtime-file "$tools/runtime" "$app" "$image"

# The same name in every version, whatever the user calls the file.
cp "$image" "$work/ef-dahua.AppImage"
tar -czf "$out/ef-dahua-$version-$target.tar.gz" -C "$work" ef-dahua.AppImage
echo "$image"
