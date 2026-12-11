#!/usr/bin/env bash
# Packages the Rust app for Windows (x64): one installer that installs the app (`Uplink Room.exe`)
# with uplink.exe, uplink-bridge.exe and uplink-notetaker.exe beside it, launchers for the Electron
# app's command paths in resources\bin, and that updates run silently (installer.nsi). Runs in Git Bash, with NSIS's makensis on PATH.
#
#   packaging/windows/package.sh <version> <folder with the release binaries> <dist folder>
#
# Authenticode signing is off until Windows signing is set up (docs/releases.md): with SIGNTOOL (the
# path of signtool.exe), SIGNTOOL_DLIB (the Azure Artifact Signing client's
# Azure.CodeSigning.Dlib.dll) and SIGNTOOL_METADATA (a metadata.json naming the signing endpoint,
# account and certificate profile) set, each program and then the installer are signed, the
# client signing in with AZURE_TENANT_ID, AZURE_CLIENT_ID and AZURE_CLIENT_SECRET.
set -euo pipefail

version=$1
bin=$2
dist=$3
here=$(cd "$(dirname "$0")" && pwd)
stage=$(mktemp -d)
mkdir -p "$dist"
# makensis runs from the script's folder, so the installer's path has to be absolute.
dist=$(cd "$dist" && pwd)

authenticode() {
  if [ -z "${SIGNTOOL:-}" ]; then
    return
  fi
  MSYS_NO_PATHCONV=1 "$SIGNTOOL" sign /v /fd SHA256 /tr http://timestamp.acs.microsoft.com /td SHA256 \
    /dlib "$SIGNTOOL_DLIB" /dmdf "$SIGNTOOL_METADATA" "$@"
}

cp "$bin/uplink-app.exe" "$stage/Uplink Room.exe"
for name in uplink uplink-bridge uplink-notetaker; do
  cp "$bin/$name.exe" "$stage/$name.exe"
done
cp "$here/icon.ico" "$stage/icon.ico"

# The Electron app kept its commands in resources\bin, and PATH entries, agent hooks and MCP
# settings made with it still point there, so small launchers stay at those paths: a .cmd for
# cmd and PowerShell, and a sh script for Git Bash, where Claude Code runs its hooks.
mkdir -p "$stage/resources/bin"
launcher() { # <name> <program> [first argument]
  printf '@echo off\r\n"%%~dp0..\\..\\%s.exe" %s%%*\r\n' "$2" "${3:+$3 }" > "$stage/resources/bin/$1.cmd"
  printf '#!/bin/sh\nexec "$(dirname "$(readlink -f "$0")")/../../%s.exe" %s"$@"\n' "$2" "${3:+$3 }" \
    > "$stage/resources/bin/$1"
}
launcher uplink uplink
launcher uplink-bridge uplink-bridge
launcher uplink-mcp uplink mcp
authenticode "$(cygpath -w "$stage/Uplink Room.exe")" "$(cygpath -w "$stage/uplink.exe")" \
  "$(cygpath -w "$stage/uplink-bridge.exe")" "$(cygpath -w "$stage/uplink-notetaker.exe")"

installer="$dist/Uplink-Room-Setup-$version-x64.exe"
makensis -V2 -DVERSION="$version" -DSOURCE="$(cygpath -w "$stage")" \
  -DOUTFILE="$(cygpath -w "$installer")" "$(cygpath -w "$here/installer.nsi")"
authenticode "$(cygpath -w "$installer")"

rm -rf "$stage"
ls -l "$dist"
