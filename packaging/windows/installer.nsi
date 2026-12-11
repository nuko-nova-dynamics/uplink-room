; The Windows installer (NSIS 3): installs Uplink Room for the current user, without asking for an
; administrator, into %LOCALAPPDATA%\Programs\Uplink Room, with the uplink, uplink-bridge and
; uplink-notetaker programs beside the app, and launchers for them in resources\bin, where the
; Electron app kept its commands.
;
;   makensis -DVERSION=<version> -DSOURCE=<folder with the programs and icon.ico> -DOUTFILE=<exe> installer.nsi
;
; Updates run it silently: `/S`, and `--force-run` to open the app again afterwards, as
; electron-updater runs an update's installer. An installed Electron app (0.2.x) updates into this one
; that way, so the installer first removes an Electron install in its default folder with the
; Electron app's own uninstaller, which keeps the app's data.

Unicode true
ManifestDPIAware true
!include "MUI2.nsh"
!include "FileFunc.nsh"

!define PRODUCT "Uplink Room"
!define APP_EXE "Uplink Room.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.nukonovadynamics.uplinkroom"
; Where electron-builder installed the Electron app for one user, and its uninstaller there.
!define ELECTRON_DIR "$LOCALAPPDATA\Programs\Uplink Room"
!define ELECTRON_UNINSTALLER "Uninstall Uplink Room.exe"

Name "${PRODUCT}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Uplink Room"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "${PRODUCT} ${VERSION}"

!define MUI_ICON "${SOURCE}\icon.ico"
!define MUI_UNICON "${SOURCE}\icon.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section
  ; The Electron uninstaller removes the desktop shortcut; put one back if there was one.
  StrCpy $9 0
  IfFileExists "$DESKTOP\${PRODUCT}.lnk" 0 +2
    StrCpy $9 1

  IfFileExists "${ELECTRON_DIR}\${ELECTRON_UNINSTALLER}" 0 electron_done
    ; `_?=` runs the uninstaller where it is rather than from a copy, so ExecWait waits for it.
    ExecWait '"${ELECTRON_DIR}\${ELECTRON_UNINSTALLER}" /currentuser /S _?=${ELECTRON_DIR}'
    Delete "${ELECTRON_DIR}\${ELECTRON_UNINSTALLER}"
  electron_done:

  SetOutPath "$INSTDIR"
  File "${SOURCE}\${APP_EXE}"
  File "${SOURCE}\uplink.exe"
  File "${SOURCE}\uplink-bridge.exe"
  File "${SOURCE}\uplink-notetaker.exe"
  File "${SOURCE}\icon.ico"
  ; Launchers at the Electron app's command paths (package.sh), which its PATH entry, agent hooks
  ; and MCP settings still name.
  SetOutPath "$INSTDIR\resources\bin"
  File "${SOURCE}\resources\bin\uplink.cmd"
  File "${SOURCE}\resources\bin\uplink-bridge.cmd"
  File "${SOURCE}\resources\bin\uplink-mcp.cmd"
  File "${SOURCE}\resources\bin\uplink"
  File "${SOURCE}\resources\bin\uplink-bridge"
  File "${SOURCE}\resources\bin\uplink-mcp"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortCut "$SMPROGRAMS\${PRODUCT}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico"
  StrCmp $9 1 0 +2
    CreateShortCut "$DESKTOP\${PRODUCT}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Nuko Nova Dynamics LLC"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\icon.ico"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0

  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "--force-run" $R1
  IfErrors +2
    Exec '"$INSTDIR\${APP_EXE}"'
SectionEnd

; Removes the programs, the shortcuts and the uninstall entry; the app's data stays.
Section "Uninstall"
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\uplink.exe"
  Delete "$INSTDIR\uplink-bridge.exe"
  Delete "$INSTDIR\uplink-notetaker.exe"
  Delete "$INSTDIR\icon.ico"
  Delete "$INSTDIR\resources\bin\uplink.cmd"
  Delete "$INSTDIR\resources\bin\uplink-bridge.cmd"
  Delete "$INSTDIR\resources\bin\uplink-mcp.cmd"
  Delete "$INSTDIR\resources\bin\uplink"
  Delete "$INSTDIR\resources\bin\uplink-bridge"
  Delete "$INSTDIR\resources\bin\uplink-mcp"
  RMDir "$INSTDIR\resources\bin"
  RMDir "$INSTDIR\resources"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${PRODUCT}.lnk"
  Delete "$DESKTOP\${PRODUCT}.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
