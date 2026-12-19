#!/bin/sh
set -eu

grant_project="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
grant_target="$grant_project/target"
grant_app="$grant_target/Grant.app"
cd "$grant_project"

cargo build --locked --target-dir "$grant_target"
mkdir -p "$grant_app/Contents/MacOS" "$grant_app/Contents/Resources"
install -m 755 "$grant_target/debug/grant" "$grant_app/Contents/MacOS/grant"
install -m 644 "$grant_project/assets/app-icon/Grant.icns" "$grant_app/Contents/Resources/Grant.icns"
cat > "$grant_app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>local.grant.desktop</string>
    <key>CFBundleName</key>
    <string>Grant</string>
    <key>CFBundleDisplayName</key>
    <string>Grant</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleExecutable</key>
    <string>grant</string>
    <key>CFBundleIconFile</key>
    <string>Grant</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.1</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST
# Finder caches bundle icons; touching the bundle makes it read the new one.
touch "$grant_app"
printf '%s\n' "$grant_app"
