#!/usr/bin/env bash
# Packages the Rust app for Linux (x86_64): a .deb, which installs into /opt/uplink-room and doesn't
# update itself, and an AppImage, which does. Both hold the app (`uplink-room`) with the uplink,
# uplink-bridge and uplink-notetaker programs beside it, and an
# uplink-mcp command. The .deb links uplink, uplink-bridge and uplink-mcp into /usr/bin (ADR 0042).
#
#   packaging/linux/package.sh <version> <folder with the release binaries> <dist folder>
#
# APPIMAGE_RUNTIME is the path of the AppImage type 2 runtime (the workflow downloads it and checks
# its sha256). The AppImage is that runtime followed by a squashfs of the AppDir.
#
# An installed Electron AppImage (0.2.x) updates into this one by replacing its file with the new
# AppImage. The .deb's package name is the Electron .deb's, so installing it over one upgrades it.
set -euo pipefail

version=$1
bin=$2
dist=$3
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
mkdir -p "$dist"
programs=(uplink uplink-bridge uplink-notetaker)

# The .deb.
root="$work/deb"
install -Dm755 "$bin/uplink-app" "$root/opt/uplink-room/uplink-room"
for name in "${programs[@]}"; do
  install -Dm755 "$bin/$name" "$root/opt/uplink-room/$name"
done
install -Dm755 "$here/uplink-mcp" "$root/opt/uplink-room/uplink-mcp"
mkdir -p "$root/usr/share/applications"
sed 's|^Exec=uplink-room|Exec=/opt/uplink-room/uplink-room|' "$here/uplink-room.desktop" \
  > "$root/usr/share/applications/uplink-room.desktop"
install -Dm644 "$here/../icon.png" "$root/usr/share/pixmaps/uplink-room.png"

# The libraries the programs link to, as dpkg-shlibdeps reads them, and the ones Rune loads at run
# time instead: Vulkan (wgpu), xkbcommon, Wayland and X11 (winit).
shlibs="$work/shlibs"
mkdir -p "$shlibs/debian"
printf 'Source: uplink-room\n\nPackage: uplink-room\nArchitecture: amd64\n' > "$shlibs/debian/control"
linked=$(cd "$shlibs" && dpkg-shlibdeps -O "$root"/opt/uplink-room/* 2> /dev/null | sed -n 's/^shlibs:Depends=//p')
loaded="libvulkan1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2"
mkdir -p "$root/DEBIAN"
# postinst links uplink, uplink-bridge and uplink-mcp into /usr/bin; postrm takes those links away.
install -m755 "$here/debian/postinst" "$here/debian/postrm" "$root/DEBIAN/"
cat > "$root/DEBIAN/control" << EOF
Package: uplink-room
Version: $version
Architecture: amd64
Maintainer: Nuko Nova Dynamics LLC
Installed-Size: $(du -sk "$root" | cut -f1)
Depends: ${linked:+$linked, }$loaded
Recommends: mesa-vulkan-drivers
Section: devel
Priority: optional
Homepage: https://uplinkroom.com
Description: The team layer above your agents' tools
 Uplink Room: one room for the team and all of its agents.
EOF
deb="$dist/Uplink-Room-$version-linux-amd64.deb"
dpkg-deb --root-owner-group -Zxz --build "$root" "$deb"
dpkg-deb --info "$deb"
dpkg-deb --contents "$deb"

# The AppImage.
appdir="$work/AppDir"
install -Dm755 "$bin/uplink-app" "$appdir/usr/bin/uplink-room"
for name in "${programs[@]}"; do
  install -Dm755 "$bin/$name" "$appdir/usr/bin/$name"
done
install -Dm755 "$here/uplink-mcp" "$appdir/usr/bin/uplink-mcp"
cp "$here/uplink-room.desktop" "$appdir/uplink-room.desktop"
cp "$here/../icon.png" "$appdir/uplink-room.png"
ln -s uplink-room.png "$appdir/.DirIcon"
ln -s usr/bin/uplink-room "$appdir/AppRun"
mksquashfs "$appdir" "$work/AppDir.squashfs" -root-owned -noappend -comp zstd -quiet
appimage="$dist/Uplink-Room-$version-linux-x86_64.AppImage"
cat "$APPIMAGE_RUNTIME" "$work/AppDir.squashfs" > "$appimage"
chmod 755 "$appimage"

rm -rf "$work"
ls -l "$dist"
