#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
name=TinyPDF-linux-x64
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/$name"
deb="$stage/deb"
mkdir -p dist "$app/pdfium" "$deb/DEBIAN"
archive=${TINYPDF_PDFIUM_ARCHIVE:-target/pdfium-download/pdfium-linux-x64.tgz}
verified=$(bash scripts/pdfium-linux.sh linux-x64 "$archive" "$stage" offline)
bin=${1:-target/release/tinypdf}
cmp "$verified" "$(dirname "$bin")/libpdfium.so"
install -m755 "$bin" "$app/tinypdf"
install -m644 "$verified" "$app/libpdfium.so"
cp LICENSE LINUX.md "$app"
tar xzf "$archive" -C "$app/pdfium" LICENSE VERSION licenses
tar czf "dist/$name.tar.gz" -C "$stage" "$name"
mkdir -p "$deb/usr/lib" "$deb/usr/bin" "$deb/usr/share/doc/tinypdf"
cp -r "$app" "$deb/usr/lib/tinypdf"
ln -s ../lib/tinypdf/tinypdf "$deb/usr/bin/tinypdf"
cp LICENSE "$deb/usr/share/doc/tinypdf/copyright"
desktop-file-validate assets/tinypdf.desktop
install -Dm644 assets/tinypdf.desktop "$deb/usr/share/applications/tinypdf.desktop"
install -Dm644 assets/tinypdf.png "$deb/usr/share/icons/hicolor/256x256/apps/tinypdf.png"
cat > "$deb/DEBIAN/control" <<EOF
Package: tinypdf
Version: 1.0.1~linux.1
Architecture: amd64
Maintainer: TinyPDF <noreply@github.com>
Section: graphics
Priority: optional
Depends: libc6 (>= 2.35), libgcc-s1, libstdc++6, libx11-6, libx11-xcb1, libxcursor1, libxrandr2, libxi6, libxkbcommon-x11-0, libwayland-client0, libfontconfig1, fonts-dejavu-core, xdg-desktop-portal, cups-client, zenity, qpdf, tesseract-ocr, tesseract-ocr-eng, espeak-ng
Recommends: xdg-desktop-portal-gtk
Description: Lightweight native PDF reader with annotation tools
EOF
dpkg-deb --root-owner-group --build "$deb" "dist/$name.deb"
(cd dist && sha256sum "$name.tar.gz" "$name.deb" > SHA256SUMS)
