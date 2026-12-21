#!/bin/bash
# Fetches the tools that build.sh needs, always the same versions.
set -euo pipefail
cd "$(dirname "$0")/../.."
folder="${TOOLS:-target/tools}"
mkdir -p "$folder"
get() { # NAME URL
    curl -fsSL --retry 3 -o "$folder/$1" "$2"
    chmod +x "$folder/$1"
}
arch=$(uname -m)
get linuxdeploy "https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-$arch.AppImage"
get appimagetool "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$arch.AppImage"
get runtime "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$arch"
sums=$PWD/packaging/linux/tools-$arch.sha256
cd "$folder" && sha256sum --check "$sums"
