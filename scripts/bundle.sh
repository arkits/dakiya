#!/bin/sh
# Build dist/Dakiya.app, with the command line tool inside. DIST changes the folder.
#
# macOS ties Keychain permission to the signature. With a certificate from Apple
# it lasts across rebuilds, so one is used if you have it (free: Xcode >
# Settings > Accounts > your Apple ID > Manage Certificates > + > Apple
# Development). Without one the app is signed ad hoc, and macOS asks again after
# every rebuild; a self-signed certificate doesn't change that.
# CODESIGN_IDENTITY picks a certificate, or "-" for ad hoc.
set -eu
cd "$(dirname "$0")/.."

cargo build --release -p dakiya-app -p dakiya-cli
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

app=${DIST:-dist}/Dakiya.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/dakiya-app target/release/dakiya "$app/Contents/MacOS/"

# Drawn by assets/icon/build.py. Assets.car has the icon in every look of macOS 26
# and later, Dakiya.icns is for older versions.
cp assets/icon/Assets.car assets/icon/Dakiya.icns "$app/Contents/Resources/"
mkdir "$app/Contents/Resources/icons"
cp assets/icon/*.png "$app/Contents/Resources/icons/"

# Shows the chosen icon in the Dock while the app isn't running.
plugin=$app/Contents/PlugIns/DockTile.docktileplugin
mkdir -p "$plugin/Contents/MacOS"
clang -bundle -fobjc-arc -O2 -Wall -mmacosx-version-min=13.0 -framework AppKit \
    crates/dakiya-app/dock-tile/DockTile.m -o "$plugin/Contents/MacOS/DockTile"
cat >"$plugin/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>dev.dakiya.Dakiya.DockTile</string>
    <key>CFBundleName</key><string>DockTile</string>
    <key>CFBundleExecutable</key><string>DockTile</string>
    <key>CFBundlePackageType</key><string>BNDL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>NSPrincipalClass</key><string>DakiyaDockTile</string>
</dict>
</plist>
PLIST

cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>dev.dakiya.Dakiya</string>
    <key>CFBundleName</key><string>Dakiya</string>
    <key>CFBundleDisplayName</key><string>Dakiya</string>
    <key>CFBundleExecutable</key><string>dakiya-app</string>
    <key>CFBundleIconFile</key><string>Dakiya</string>
    <key>CFBundleIconName</key><string>Dakiya</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>NSDockTilePlugIn</key><string>DockTile.docktileplugin</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

identity=${CODESIGN_IDENTITY:-$(security find-identity -v -p codesigning |
    awk '/"(Developer ID Application|Apple Development): /{print $2; exit}')}
codesign --force --sign "${identity:--}" "$plugin"
# One identifier for both programs, so that they can share permission.
for path in "$app/Contents/MacOS/dakiya" "$app"; do
    codesign --force --identifier dev.dakiya.Dakiya --sign "${identity:--}" "$path"
done
codesign --verify --strict "$app"
du -sh "$app"
