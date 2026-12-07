#!/bin/sh
# Builds "Pi GPUI.app" in target/release.
set -eu
cd "$(dirname "$0")/.."
cargo build --release
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app="target/release/Pi GPUI.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/pi-gpui "$app/Contents/MacOS/pi-gpui"
sed "s/__VERSION__/$version/g" resources/Info.plist > "$app/Contents/Info.plist"
cp resources/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
# Notices for the fonts embedded in the app.
cp assets/fonts/OFL.txt "$app/Contents/Resources/JetBrainsMono-OFL.txt"
cp assets/fonts/noto-sans/OFL.txt "$app/Contents/Resources/NotoSans-OFL.txt"
cp assets/fonts/STIXTwoMath-OFL.txt "$app/Contents/Resources/"
# With SIGN_IDENTITY (a "Developer ID Application: ..." certificate in the
# keychain) the app is signed for distribution: hardened runtime and a secure
# timestamp, as notarization requires. Without it, an ad-hoc signature is
# enough to run the app on this Mac.
if [ -n "${SIGN_IDENTITY:-}" ]; then
    codesign --force --options runtime --timestamp \
        --entitlements resources/entitlements.plist \
        --sign "$SIGN_IDENTITY" "$app"
    codesign --verify --strict --verbose=2 "$app"
else
    codesign --force --sign - "$app"
fi
echo "$app"
