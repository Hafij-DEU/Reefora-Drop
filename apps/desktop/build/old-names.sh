#!/bin/sh
# Run by the packages after the files are in place. Reefora Drop was called MeshDrop until 0.16: its old
# paths and commands lead to the new ones, so shortcuts, autostart entries, scripts and other apps keep working.
new=/opt/ReeforaDrop
old=/opt/MeshDrop
[ -x "$new/reefora-drop-desktop" ] || exit 0
[ -L "$old" ] || rmdir "$old" 2>/dev/null || true
if [ -L "$old" ] || [ ! -e "$old" ]; then ln -sfn "$new" "$old"; fi
ln -sf reefora-drop-desktop "$new/meshdrop-desktop"
ln -sf "$new/reefora-drop-desktop" /usr/bin/meshdrop-desktop
ln -sf "$new/resources/reefora-drop" /usr/bin/meshdrop
exit 0
