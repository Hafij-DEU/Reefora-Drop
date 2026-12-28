#!/usr/bin/env bash
# Builds Android Desk's scrcpy with Reefora Drop's toolbar for Windows, on Linux: scrcpy's own release script
# cross-compiles it with its libraries -> build/android-desk-win. build-win.ps1 puts that folder in the installer.
# Needs: meson ninja-build nasm mingw-w64 mingw-w64-tools libz-mingw-w64-dev curl, and
#   rustup target add x86_64-pc-windows-gnu
set -euo pipefail
cd "$(dirname "$0")/.."
root="$PWD"
version=3.3.4
work=$(mktemp -d "${TMPDIR:-/tmp}/meshdrop-scrcpy-win.XXXXXX")
trap 'rm -rf "$work"' EXIT
archive="${MESHDROP_SCRCPY_SOURCE:-}"
if [ -z "$archive" ]; then
  archive="$work/source.tar.gz"
  curl --fail --location --retry 2 "https://codeload.github.com/Genymobile/scrcpy/tar.gz/refs/tags/v$version" -o "$archive"
fi
printf '03b72d1f71ca7783cff2995ca7cd8c67b9b75038a3cc35e443a1913e951b49dd  %s\n' "$archive" | sha256sum -c -
mkdir "$work/source"
tar -xzf "$archive" --strip-components=1 -C "$work/source"
cp native/android-desk-toolbar/{meshdrop_toolbar.c,meshdrop_toolbar.h,meshdrop_font.h,desk_layout.h} "$work/source/app/src/"
rustc --edition 2021 --target x86_64-pc-windows-gnu --crate-type staticlib -C opt-level=s -C panic=abort \
  native/android-desk-toolbar/desk_layout.rs -o "$work/source/app/libmeshdrop_desk.a"
patch -d "$work/source" -p1 < native/android-desk-toolbar/scrcpy-3.3.4.patch
(cd "$work/source" && VERSION="v$version" release/build_windows.sh 64)
out="$root/build/android-desk-win"
rm -rf "$out"
mkdir -p "$out"
dist="$work/source/release/work/build-win64/dist"
install -m755 "$dist/scrcpy.exe" "$out/meshdrop-scrcpy.exe"
cp "$dist"/*.dll "$out/"
install -m644 "$work/source/LICENSE" "$out/LICENSE.scrcpy"
install -m644 native/android-desk-toolbar/LICENSE.font "$out/LICENSE.meshdrop-font"
server="${MESHDROP_SCRCPY_SERVER:-$root/build/engines/android-desk/scrcpy-server}"
if [ ! -f "$server" ]; then
  server="$work/scrcpy-server"
  curl --fail --location --retry 2 "https://github.com/Genymobile/scrcpy/releases/download/v$version/scrcpy-server-v$version" -o "$server"
fi
printf '8588238c9a5a00aa542906b6ec7e6d5541d9ffb9b5d0f6e1bc0e365e2303079e  %s\n' "$server" | sha256sum -c -
install -m644 "$server" "$out/scrcpy-server"
ls -l "$out"
