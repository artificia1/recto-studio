#!/usr/bin/env bash
set -euo pipefail
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
bin=${CARGO_TARGET_DIR:-target}/release
"$bin/recto" --version | grep -F "$version"
out=${RECTO_OUT:-release-artifacts}
mkdir -p "$out"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
name=Recto-Studio-Linux-x64
dir=$tmp/$name
mkdir -p "$dir"
install -m755 "$bin/recto-app" "$bin/recto" "$dir/"
install -m644 LICENSE "$dir/"
tar -C "$tmp" -czf "$out/$name.tar.gz" "$name"
root=$tmp/deb
mkdir -p "$root/DEBIAN"
install -Dm755 "$dir/recto-app" "$root/usr/bin/recto-studio"
install -Dm755 "$dir/recto" "$root/usr/bin/recto"
install -Dm644 public/logo.png "$root/usr/share/icons/hicolor/512x512/apps/recto-studio.png"
install -Dm644 LICENSE "$root/usr/share/doc/recto-studio/copyright"
mkdir -p "$root/usr/share/applications"
cat > "$root/usr/share/applications/recto-studio.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Recto Studio
Comment=Design books and magazines
Exec=recto-studio
Icon=recto-studio
Categories=Graphics;Publishing;
Terminal=false
StartupNotify=true
DESKTOP
glibc=$(objdump -T "$dir/recto" "$dir/recto-app" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1)
cat > "$root/DEBIAN/control" <<CONTROL
Package: recto-studio
Version: ${version/-/\~}
Architecture: amd64
Section: graphics
Priority: optional
Maintainer: Artificia <artificia1@users.noreply.github.com>
Depends: libc6 (>= ${glibc#GLIBC_}), libgcc-s1, libxkbcommon0, libwayland-client0, libx11-6, libxcursor1, libxrandr2, libxi6, libxkbcommon-x11-0, libegl1, libgl1, libvulkan1
Recommends: mesa-vulkan-drivers
Description: Recto Studio desktop publishing editor and command-line tools
CONTROL
dpkg-deb --root-owner-group -Zxz -z3 --build "$root" "$out/$name.deb"
dpkg-deb --info "$out/$name.deb"
app=$tmp/AppDir
mkdir "$app"
cp -a "$root/usr" "$app/"
cp "$app/usr/share/applications/recto-studio.desktop" "$app/"
cp public/logo.png "$app/recto-studio.png"
ln -s recto-studio.png "$app/.DirIcon"
cat > "$app/AppRun" <<'LAUNCH'
#!/bin/sh
exec "$(dirname "$0")/usr/bin/recto-studio" "$@"
LAUNCH
chmod 755 "$app/AppRun"
runtime=${RECTO_RUNTIME:-$tmp/runtime}
if [[ ! -f $runtime ]]; then
  curl -fLsS --retry 3 --max-time 90 -H 'Accept: application/octet-stream' https://api.github.com/repos/AppImage/type2-runtime/releases/assets/657374641 -o "$runtime"
fi
echo "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46  $runtime" | sha256sum -c -
mksquashfs "$app" "$tmp/image" -noappend -all-root -comp gzip -no-progress
cat "$runtime" "$tmp/image" > "$out/$name.AppImage"
chmod 755 "$out/$name.AppImage"
image=$(realpath "$out/$name.AppImage")
bin_abs=$(realpath "$bin/recto-app")
(cd "$tmp" && "$image" --appimage-extract >/dev/null && test -x squashfs-root/AppRun && cmp "$bin_abs" squashfs-root/usr/bin/recto-studio)
