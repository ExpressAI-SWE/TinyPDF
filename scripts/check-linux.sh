#!/bin/bash
set -euo pipefail
export LC_ALL=C
unset PDFIUM_LIBRARY_PATH
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
(cd dist && sha256sum -c SHA256SUMS)
tar xzf dist/TinyPDF-linux-x64.tar.gz -C "$tmp"
dpkg-deb -x dist/TinyPDF-linux-x64.deb "$tmp/deb"
for dir in "$tmp/TinyPDF-linux-x64" "$tmp/deb/usr/lib/tinypdf"; do
    for f in "$dir/tinypdf" "$dir/libpdfium.so"; do
        file "$f"
        readelf -h "$f" | grep 'Advanced Micro Devices X86-64'
        readelf -d "$f" | grep NEEDED
        ldd "$f" | tee "$tmp/deps"
        if grep -q 'not found' "$tmp/deps"; then exit 1; fi
    done
    readelf -l "$dir/tinypdf" | grep 'ld-linux-x86-64.so.2'
    "$dir/tinypdf" --benchmark dist/fixture.pdf | tee "$tmp/report"
    python3 -c 'import json,sys; r=json.load(open(sys.argv[1])); assert r["pages"]==501 and len(r["render_ms"])==16 and r["search_matches"]>0' "$tmp/report"
done
