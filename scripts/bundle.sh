#!/bin/sh
# Build dist/Dakiya.app, with the command line tool inside. DIST changes the folder.
#
# Signed ad hoc, which is enough for this Mac. Set CODESIGN_IDENTITY to a
# certificate from your keychain to use that instead. With a stable identity,
# macOS remembers Keychain permission across rebuilds.
set -eu
cd "$(dirname "$0")/.."

cargo build --release -p dakiya-app -p dakiya-cli
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

app=${DIST:-dist}/Dakiya.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/dakiya-app target/release/dakiya "$app/Contents/MacOS/"

icons=$(mktemp -d)
trap 'rm -rf "$icons"' EXIT
mkdir "$icons/icon.iconset"
for size in 16 32 128 256 512; do
    sips -s format png -z $size $size assets/icon.svg --out "$icons/icon.iconset/icon_${size}x${size}.png" >/dev/null
    sips -s format png -z $((size * 2)) $((size * 2)) assets/icon.svg --out "$icons/icon.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons/icon.iconset" -o "$app/Contents/Resources/icon.icns"

cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>dev.dakiya.Dakiya</string>
    <key>CFBundleName</key><string>Dakiya</string>
    <key>CFBundleDisplayName</key><string>Dakiya</string>
    <key>CFBundleExecutable</key><string>dakiya-app</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

codesign --force --deep --sign "${CODESIGN_IDENTITY:--}" "$app"
codesign --verify --strict "$app"
du -sh "$app"
