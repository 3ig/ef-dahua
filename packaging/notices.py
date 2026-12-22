#!/usr/bin/env python3
"""Prints the licences, or writes them to the file that is named, of everything that is inside a release.

--android before the file: for the Android app, after it was built for 32 bits."""

import json
import pathlib
import subprocess
import sys

HEAD = """ef-dahua is free software under the GNU General Public License, version 3 or
later. Its source code is at https://github.com/3ig/ef-dahua

It contains the FFmpeg libraries (https://ffmpeg.org), under the GNU Lesser General
Public License 2.1 or later; on Windows and Linux with parts that are under the GNU
General Public License 2 or later. On Linux it also contains libraries that FFmpeg and
the window use. The source code is where the release got them from:
  macOS    https://ffmpeg.org/releases, built by packaging/macos/ffmpeg.sh
  Windows  https://github.com/GyanD/codexffmpeg/releases
  Linux    https://packages.ubuntu.com, Ubuntu 24.04
  Android  https://ffmpeg.org/releases, built by packaging/android/ffmpeg.sh

It also contains these Rust packages:
"""


ANDROID = ["aarch64-linux-android", "armv7-linux-androideabi"]
NAMES = ("LICENSE", "LICENCE", "COPYING", "NOTICE")


def skia(bindings):
    """The licences of Skia and of the libraries that are built into it."""
    folder = bindings / "skia"
    yield "Skia", folder / "LICENSE"
    libraries = sorted((folder / "third_party" / "externals").iterdir())
    for library in libraries:
        for file in sorted(library.iterdir()):
            if file.is_file() and file.name.upper().startswith(NAMES):
                yield f"{library.name} (in Skia)", file
    yield "freetype (in Skia)", folder / "third_party" / "externals" / "freetype" / "docs" / "FTL.TXT"


def main():
    android = "--android" in sys.argv
    if android:
        sys.argv.remove("--android")
    # Windows would otherwise write in its old code page, which lacks some letters in authors' names.
    if len(sys.argv) > 1:
        sys.stdout = open(sys.argv[1], "w", encoding="utf-8")
    else:
        sys.stdout.reconfigure(encoding="utf-8")
    command = ["cargo", "metadata", "--format-version", "1", "--locked"]
    host = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(l[6:] for l in host.splitlines() if l.startswith("host: "))
    for target in ANDROID if android else [host]:
        command += ["--filter-platform", target]
    meta = json.loads(subprocess.check_output(command))
    packages = {p["id"]: p for p in meta["packages"]}
    needs = {n["id"]: n["deps"] for n in meta["resolve"]["nodes"]}
    # What the app needs when it runs, not what is needed to build or test it.
    todo = [i for i, p in packages.items() if p["name"] == ("dh-android" if android else "dh-app")]
    seen = set()
    while todo:
        package = todo.pop()
        if package in seen:
            continue
        seen.add(package)
        for need in needs[package]:
            if any(kind["kind"] is None for kind in need["dep_kinds"]):
                todo.append(need["pkg"])
    print(HEAD)
    texts = {}
    for package in sorted((packages[i] for i in seen if packages[i]["source"]), key=lambda p: p["name"]):
        title = f"{package['name']} {package['version']}"
        print(f"  {title}: {package['license'] or 'see its licence file'}")
        folder = pathlib.Path(package["manifest_path"]).parent
        for file in sorted(folder.iterdir()):
            if file.is_file() and file.name.upper().startswith(NAMES):
                text = file.read_text(encoding="utf-8", errors="replace").strip()
                texts.setdefault(text, []).append(title)
        if android and package["name"] == "skia-bindings":
            for title, file in skia(folder):
                print(f"  {title}")
                text = file.read_text(encoding="utf-8", errors="replace").strip()
                texts.setdefault(text, []).append(title)
    for text, titles in texts.items():
        print(f"\n\n{'=' * 72}\n{', '.join(titles)}\n\n{text}")


main()
