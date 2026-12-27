#!/usr/bin/env bash
# Builds the .deb and checks what is inside: the app, the bundled CLI, the launcher and icons,
# the package metadata, and that the CLI runs from the unpacked package.
set -euo pipefail
cd "$(dirname "$0")/.."
fail() { echo "check-deb: FAIL: $*" >&2; exit 1; }

bash scripts/build-deb.sh
deb=$(ls -t dist-deb/reefora-drop_*.deb 2>/dev/null | head -1)
[ -n "$deb" ] || fail "no dist-deb/reefora-drop_*.deb"
echo "check-deb: $deb"

list=$(dpkg-deb -c "$deb")
for f in ./opt/ReeforaDrop/reefora-drop-desktop ./opt/ReeforaDrop/resources/cli.cjs ./opt/ReeforaDrop/resources/reefora-drop ./opt/ReeforaDrop/resources/core/reefora-drop ./opt/ReeforaDrop/resources/core/meshdrop_core.node ./usr/share/applications/reefora-drop.desktop ./usr/share/icons/hicolor/512x512/apps/reefora-drop-desktop.png ./usr/share/icons/hicolor/64x64/apps/reefora-drop-desktop.png; do
  grep -qF " $f" <<<"$list" || fail "missing $f"
done
info=$(dpkg-deb -I "$deb")
grep -q '^ Package: reefora-drop$' <<<"$info" || fail "Package: reefora-drop"
grep -q '^ Maintainer: Hafij-BGE <mdhafijur.rahman@ogr.deu.edu.tr>$' <<<"$info" || fail "Maintainer"
dpkg-deb --ctrl-tarfile "$deb" | tar -xO ./postinst | grep -q '/usr/bin/reefora-drop' || fail "postinst does not install /usr/bin/reefora-drop"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
dpkg-deb -x "$deb" "$tmp/root"
out=$(ELECTRON_RUN_AS_NODE=1 "$tmp/root/opt/ReeforaDrop/reefora-drop-desktop" "$tmp/root/opt/ReeforaDrop/resources/cli.cjs" id --home "$tmp/home")
grep -q 'device id' <<<"$out" || fail "cli id printed: $out"
out=$("$tmp/root/opt/ReeforaDrop/resources/core/reefora-drop" id --home "$tmp/home")
grep -q 'device id' <<<"$out" || fail "rust cli id printed: $out"
grep -q 'ELECTRON_RUN_AS_NODE=1 exec /opt/ReeforaDrop/reefora-drop-desktop /opt/ReeforaDrop/resources/cli.cjs "\$@"' "$tmp/root/opt/ReeforaDrop/resources/reefora-drop" || fail "CLI wrapper content"
grep -q 'exec /opt/ReeforaDrop/resources/core/reefora-drop "\$@"' "$tmp/root/opt/ReeforaDrop/resources/reefora-drop" || fail "CLI wrapper runs the Rust binary"
grep -q '^Exec=/opt/ReeforaDrop/reefora-drop-desktop' "$tmp/root/usr/share/applications/reefora-drop.desktop" || fail "desktop Exec"
echo "check-deb: OK"
