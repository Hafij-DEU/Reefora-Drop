; Windows installer extras (electron-builder includes this in its NSIS script): what the .deb's
; after-install/after-remove do on Ubuntu, the Windows way.
;  - the firewall lets other devices reach Reefora Drop (LAN discovery, transfers, guests, the hub)
;  - the reefora-drop command line on PATH (<Reefora Drop>\bin\reefora-drop.cmd)
;  - Explorer: right-click files -> Send to -> Reefora Drop (like the Files "Send with Reefora Drop" script)

!include "FileFunc.nsh"

; Reefora Drop was called MeshDrop until 0.16. This installer has MeshDrop's id (electron-builder.yml, guid), so it finds
; that installation, removes it (settings, pairings and received files stay) and installs into a folder of the new name.
!macro customInit
  ReadRegStr $R0 HKLM "${INSTALL_REGISTRY_KEY}" InstallLocation
  ${if} $R0 != ""
  ${andIf} $INSTDIR == $R0
    ${GetFileName} "$R0" $R1
    ${if} $R1 == "MeshDrop"
      ${GetParent} "$R0" $R2
      StrCpy $INSTDIR "$R2\${APP_FILENAME}"
    ${endIf}
  ${endIf}
!macroend

!macro meshdropPowerShell ARGS
  nsExec::Exec '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\resources\meshdrop-path.ps1" ${ARGS} "$INSTDIR\bin"'
  Pop $0
!macroend

!macro customInstall
  ; a rule for the program, every protocol and network profile (Windows calls most new Wi-Fi "Public")
  nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="MeshDrop"'
  Pop $0
  nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="Reefora Drop"'
  Pop $0
  nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall add rule name="Reefora Drop" dir=in action=allow program="$INSTDIR\ReeforaDrop.exe" enable=yes profile=any description="Reefora Drop: devices on your network send files to this PC"'
  Pop $0
  ; the command line is a program of its own (reefora-drop listen, reefora-drop hub)
  nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall add rule name="Reefora Drop" dir=in action=allow program="$INSTDIR\resources\core\reefora-drop.exe" enable=yes profile=any description="Reefora Drop command line: devices on your network send files to this PC"'
  Pop $0
  !insertmacro meshdropPowerShell add
  ; tell running programs (Explorer, new terminals) that PATH changed: WM_SETTINGCHANGE to all windows
  SendMessage 0xFFFF 0x1A 0 "STR:Environment" /TIMEOUT=5000
  Delete "$SENDTO\MeshDrop.lnk"
  CreateShortCut "$SENDTO\Reefora Drop.lnk" "$INSTDIR\ReeforaDrop.exe" "--send" "$INSTDIR\ReeforaDrop.exe" 0
!macroend

!macro customUnInstall
  nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="MeshDrop"'
  Pop $0
  nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="Reefora Drop"'
  Pop $0
  !insertmacro meshdropPowerShell remove
  SendMessage 0xFFFF 0x1A 0 "STR:Environment" /TIMEOUT=5000
  Delete "$SENDTO\MeshDrop.lnk"
  Delete "$SENDTO\Reefora Drop.lnk"
!macroend
