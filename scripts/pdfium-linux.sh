#!/bin/bash
set -euo pipefail
platform=$1
archive=$2
out=$3
pins=scripts/prepare-pdfium.ps1
release=$(awk -F"'" '/^\$release =/{print $2}' "$pins")
hash=$(awk -F"'" -v p="$platform" '$2==p{print $4}' "$pins")
[[ $hash =~ ^[0-9a-f]{64}$ && -n $release ]]
verify() { [[ $(sha256sum < "$1") == "$hash  -" ]] || { echo 'PDFium checksum mismatch' >&2; exit 1; }; }
if [[ ! -f $archive && $# == 3 ]]; then
    mkdir -p "$(dirname "$archive")"
    part=$(mktemp "$archive.XXXXXX")
    trap 'rm -f "$part"' EXIT
    curl -fsSL --retry 3 --max-time 180 "https://github.com/bblanchon/pdfium-binaries/releases/download/$release/pdfium-$platform.tgz" -o "$part"
    verify "$part"
    mv "$part" "$archive"
fi
verify "$archive"
file="$out/pdfium.checked"
tar -xOzf "$archive" lib/libpdfium.so > "$file"
machine='Advanced Micro Devices X86-64'
if [[ $platform == linux-arm64 ]]; then machine=AArch64; fi
header=$(LC_ALL=C readelf -h "$file")
[[ $header == *ELF64* && $header == *"$machine"* && $header == *DYN* ]] || { echo 'Wrong PDFium architecture' >&2; exit 1; }
printf '%s\n' "$file"
