#!/bin/bash

if type update-alternatives >/dev/null 2>&1; then
    # Remove previous link if it doesn't use update-alternatives
    if [ -L '/usr/bin/${executable}' -a -e '/usr/bin/${executable}' -a "`readlink '/usr/bin/${executable}'`" != '/etc/alternatives/${executable}' ]; then
        rm -f '/usr/bin/${executable}'
    fi
    update-alternatives --install '/usr/bin/${executable}' '${executable}' '/opt/${sanitizedProductName}/${executable}' 100 || ln -sf '/opt/${sanitizedProductName}/${executable}' '/usr/bin/${executable}'
else
    ln -sf '/opt/${sanitizedProductName}/${executable}' '/usr/bin/${executable}'
fi

INSTALL_DIR='/opt/${sanitizedProductName}'
# A package built on a drive without Unix permissions carries files that everybody may write. Phone sign-in's
# privileged helper refuses those, and no other user may change a program that runs as this one.
if [ -d "$INSTALL_DIR" ] && [ ! -L "$INSTALL_DIR" ]; then chmod -R go-w -- "$INSTALL_DIR" || true; fi
if [ -d "$INSTALL_DIR" ] && [ ! -L "$INSTALL_DIR" ] &&
   [ -d "$INSTALL_DIR/resources" ] && [ ! -L "$INSTALL_DIR/resources" ] &&
   [ -d "$INSTALL_DIR/resources/phone-login" ]; then
    chmod go-w -- "$INSTALL_DIR" "$INSTALL_DIR/resources"
    PHONE_LOGIN_UNIT="$INSTALL_DIR/resources/phone-login/meshdrop-phone-login.service"
    if [ ! -L "$INSTALL_DIR/resources/phone-login" ] &&
       [ -f "$PHONE_LOGIN_UNIT" ] && [ ! -L "$PHONE_LOGIN_UNIT" ]; then
        chmod go-w -- "$PHONE_LOGIN_UNIT"
    fi
fi

# An opted-in installation keeps using the new broker after an upgrade.
if [ -x "$INSTALL_DIR/resources/phone-login/meshdrop-phone-login" ] &&
   command -v systemctl >/dev/null 2>&1 &&
   systemctl is-active --quiet meshdrop-phone-login.service; then
    systemctl try-restart meshdrop-phone-login.service || true
fi

# Check if user namespaces are supported by the kernel and working with a quick test:
if ! { [[ -L /proc/self/ns/user ]] && unshare --user true; }; then
    # Use SUID chrome-sandbox only on systems without user namespaces:
    chmod 4755 '/opt/${sanitizedProductName}/chrome-sandbox' || true
else
    chmod 0755 '/opt/${sanitizedProductName}/chrome-sandbox' || true
fi

if hash update-mime-database 2>/dev/null; then
    update-mime-database /usr/share/mime || true
fi

if hash update-desktop-database 2>/dev/null; then
    update-desktop-database /usr/share/applications || true
fi

# Install apparmor profile. (Ubuntu 24+)
# First check if the version of AppArmor running on the device supports our profile.
# This is in order to keep backwards compatibility with Ubuntu 22.04 which does not support abi/4.0.
# In that case, we just skip installing the profile since the app runs fine without it on 22.04.
#
# Those apparmor_parser flags are akin to performing a dry run of loading a profile.
# https://wiki.debian.org/AppArmor/HowToUse#Dumping_profiles
#
# Unfortunately, at the moment AppArmor doesn't have a good story for backwards compatibility.
# https://askubuntu.com/questions/1517272/writing-a-backwards-compatible-apparmor-profile
if apparmor_status --enabled > /dev/null 2>&1; then
  APPARMOR_PROFILE_SOURCE='/opt/${sanitizedProductName}/resources/apparmor-profile'
  APPARMOR_PROFILE_TARGET='/etc/apparmor.d/${executable}'
  if apparmor_parser --skip-kernel-load --debug "$APPARMOR_PROFILE_SOURCE" > /dev/null 2>&1; then
    cp -f "$APPARMOR_PROFILE_SOURCE" "$APPARMOR_PROFILE_TARGET"

    # Updating the current AppArmor profile is not possible and probably not meaningful in a chroot'ed environment.
    # Use cases are for example environments where images for clients are maintained.
    # There, AppArmor might correctly be installed, but live updating makes no sense.
    if ! { [ -x '/usr/bin/ischroot' ] && /usr/bin/ischroot; } && hash apparmor_parser 2>/dev/null; then
      # Extra flags taken from dh_apparmor:
      # > By using '-W -T' we ensure that any abstraction updates are also pulled in.
      # https://wiki.debian.org/AppArmor/Contribute/FirstTimeProfileImport
      apparmor_parser --replace --write-cache --skip-read-cache "$APPARMOR_PROFILE_TARGET"
    fi
  else
    echo "Skipping the installation of the AppArmor profile as this version of AppArmor does not seem to support the bundled profile"
  fi
fi

# The reefora-drop command line (resources/reefora-drop runs the Rust binary resources/core/reefora-drop).
ln -sf '/opt/${sanitizedProductName}/resources/reefora-drop' '/usr/bin/reefora-drop'
chmod 0755 '/opt/${sanitizedProductName}/resources/reefora-drop' || true
sh '/opt/${sanitizedProductName}/resources/old-names.sh' || true

# This package took MeshDrop's place in this very installation, and removing MeshDrop switched phone sign-in off:
# switch it on again for the phone that is paired. Not when MeshDrop was removed at another time.
replaced_meshdrop() {
    grep -qs '/opt/MeshDrop/resources/phone-login/' /etc/pam.d/gdm-password && return 0
    [ -r /var/log/dpkg.log ] || return 1
    awk -v since="$(date -d '-15 min' '+%F %T')" '($1 " " $2) >= since && $3 == "remove" && $4 ~ /^meshdrop(:|$)/ { found = 1 } END { exit !found }' /var/log/dpkg.log
}
if [ -d /var/lib/private/meshdrop-phone-login ] && command -v systemctl >/dev/null 2>&1 && replaced_meshdrop; then
    "$INSTALL_DIR/resources/phone-login/meshdrop-phone-login" migrate || echo "Phone sign-in is off now: turn it on again in Reefora Drop."
fi

# A V4L2 camera for the phone (v4l2loopback ships with Ubuntu's kernel): Chrome, Zoom and other apps that only list
# V4L2 cameras find it as "Reefora Drop camera" while a phone streams. An existing v4l2loopback setup (OBS) stays as it is.
if modinfo v4l2loopback >/dev/null 2>&1; then
    rm -f /etc/modprobe.d/meshdrop-camera.conf /etc/modules-load.d/meshdrop-camera.conf # its old name
    if [ -f /etc/modprobe.d/reefora-drop-camera.conf ] || ! grep -rqs '^options v4l2loopback' /etc/modprobe.d; then
        echo 'options v4l2loopback devices=1 exclusive_caps=1 card_label="Reefora Drop camera"' > /etc/modprobe.d/reefora-drop-camera.conf
        echo v4l2loopback > /etc/modules-load.d/reefora-drop-camera.conf
        if ! { [ -x '/usr/bin/ischroot' ] && /usr/bin/ischroot; } && ! grep -qs '^v4l2loopback ' /proc/modules; then
            modprobe v4l2loopback || true
        fi
    fi
fi
