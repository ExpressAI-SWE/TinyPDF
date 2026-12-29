#!/bin/bash
# Run on a disposable Apple Silicon release runner after scripts/package.ps1.
set -euo pipefail
test "$(uname -m)" = arm64
unset PDFIUM_LIBRARY_PATH
cd dist
tar -xzf TinyPDF-mac-arm64.tar.gz
root="$PWD/TinyPDF-mac-arm64"
app="$root/TinyPDF.app"
bin="$app/Contents/MacOS/tinypdf"
lib="$app/Contents/Frameworks/libpdfium.dylib"
dmg=TinyPDF-mac-arm64.dmg
plutil -lint "$app/Contents/Info.plist"
test -s "$app/Contents/Resources/TinyPDF.icns"
for file in "$bin" "$lib"; do
    test "$(lipo -archs "$file")" = arm64
    otool -L "$file"
    otool -L "$file" | awk 'NR>1 && $1 !~ /^\/(usr\/lib|System\/Library)\// && !(NR==2 && $1 ~ /libpdfium.dylib$/) {exit 1}'
done

signed=false
if [[ -n "${APPLE_P12:-}${APPLE_PASSWORD:-}${APPLE_ID:-}${APPLE_TEAM:-}${APPLE_APP_PASSWORD:-}" ]]; then
    : "${APPLE_P12:?}" "${APPLE_PASSWORD:?}" "${APPLE_TEAM:?}" "${APPLE_ID:?}" "${APPLE_APP_PASSWORD:?}"
    keychain="$RUNNER_TEMP/sign.keychain-db"
    password=$(openssl rand -hex 24)
    security create-keychain -p "$password" "$keychain"
    trap 'security delete-keychain "$keychain"' EXIT
    security unlock-keychain -p "$password" "$keychain"
    security list-keychains -d user -s "$keychain" login.keychain-db
    printf %s "$APPLE_P12" | base64 -D > "$RUNNER_TEMP/key.p12"
    security import "$RUNNER_TEMP/key.p12" -k "$keychain" -P "$APPLE_PASSWORD" -T /usr/bin/codesign
    rm "$RUNNER_TEMP/key.p12"
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
    identity=$(security find-identity -v -p codesigning "$keychain" | awk -v team="($APPLE_TEAM)" '/Developer ID Application:/ && index($0,team){print $2}')
    test -n "$identity"
    sign() { codesign --force --options runtime --timestamp --sign "$identity" "$1"; }
    notarize() {
        xcrun notarytool submit "$1" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM" --password "$APPLE_APP_PASSWORD" --wait --output-format json > "$RUNNER_TEMP/status.json"
        test "$(plutil -extract status raw "$RUNNER_TEMP/status.json")" = Accepted
        xcrun stapler staple "$2"
        xcrun stapler validate "$2"
    }
    sign "$lib"
    sign "$bin"
    sign "$app"
    ditto -c -k --keepParent "$app" "$RUNNER_TEMP/app.zip"
    notarize "$RUNNER_TEMP/app.zip" "$app"
    spctl -a -t exec -vv "$app"
    signed=true
fi
codesign --verify --strict --deep --verbose=2 "$app"
ln -s /Applications "$root/Applications"
echo 'Drag TinyPDF to Applications and open it there. Requires Apple Silicon and macOS 13 or later.' > "$root/Install.txt"
if ! $signed; then echo 'Internal test build. No Developer ID or notarization. Gatekeeper may block launch.' >> "$root/Install.txt"; fi
hdiutil create -volname TinyPDF -srcfolder "$root" -format UDZO "$dmg"
if $signed; then
    sign "$dmg"
    notarize "$dmg" "$dmg"
    spctl -a -t open --context context:primary-signature -vv "$dmg"
fi
hdiutil verify "$dmg"
mount="$RUNNER_TEMP/mounted"
hdiutil attach -readonly -nobrowse -mountpoint "$mount" "$dmg"
ditto "$mount/TinyPDF.app" "$RUNNER_TEMP/TinyPDF.app"
hdiutil detach "$mount"
app="$RUNNER_TEMP/TinyPDF.app"
bin="$app/Contents/MacOS/tinypdf"
codesign --verify --deep --strict "$app"
"$bin" --benchmark "$PWD/fixture.pdf" | tee report.json
test "$(plutil -extract pages raw report.json)" = 501
cp fixture.pdf "Second file.pdf"
log="$RUNNER_TEMP/launch.log"
touch "$log"
# Start via Launch Services with a cold Finder open, then reuse the same process.
open -n -a "$app" --env TINYPDF_SMOKE=1 --stderr "$log" "$PWD/fixture.pdf"
for i in {1..60}; do
    if grep -q '^tile_ready=' "$log" 2>/dev/null; then break; fi
    sleep 1
done
pid=$(awk -F'[= ]' '/^tile_ready=/{print $2; exit}' "$log")
[[ "$pid" =~ ^[0-9]+$ ]] || { cat "$log"; exit 1; }
ps -p "$pid" -o command= | grep -F "TinyPDF.app/Contents/MacOS/tinypdf"
wait_tiles() {
    for i in {1..60}; do
        kill -0 "$pid" || { cat "$log"; exit 1; }
        if [[ $(grep "^tile_ready=$pid " "$log" | sort -u | wc -l) -ge "$1" ]]; then return; fi
        sleep 1
    done
    cat "$log"
    exit 1
}
wait_tiles 1
open -a "$app" "$PWD/Second file.pdf"
wait_tiles 2
kill "$pid"
sort -u "$log" | grep "^tile_ready=$pid "
shasum -a 256 "$dmg" > "$dmg.sha256"
shasum -a 256 -c "$dmg.sha256"
echo "signed=$signed" >> "$GITHUB_OUTPUT"
