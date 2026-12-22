#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_DIR="$(cd "$RUST_DIR/.." && pwd)"

VERSION="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$RUST_DIR/Cargo.toml" | head -n 1)"
VERSION="${VERSION:-1.0.12}"
APP_NAME="Melos"
BUNDLE_ID="app.melos"
BIN_PATH="$RUST_DIR/target/release/melos"
ICON_PATH="$RUST_DIR/assets/melos.icns"

# Stage strictly outside iCloud Desktop so FinderInfo/fileprovider xattrs never break codesign
WORK_DIR="$HOME/Library/Caches/melos-build/mac-rust"
APP_BUNDLE="$WORK_DIR/${APP_NAME}.app"
DMG_STAGE="$WORK_DIR/dmg-stage"
DMG_RW="$WORK_DIR/${APP_NAME}-rw.dmg"
DMG_WORK="$WORK_DIR/${APP_NAME}.dmg"
DIST_DIR="$REPO_DIR/dist"
DMG_OUT="$DIST_DIR/${APP_NAME}.dmg"
PKG_ROOT="$WORK_DIR/pkg-root"
COMP_PKG="$WORK_DIR/${APP_NAME}-component.pkg"
PKG_WORK="$WORK_DIR/${APP_NAME}.pkg"
PKG_OUT="$DIST_DIR/${APP_NAME}.pkg"

if [[ "${SKIP_CARGO_BUILD:-0}" != "1" ]]; then
  export PATH="$HOME/.cargo/bin:$PATH"
  CARGO_EXTRA=()
  if [[ "${MELOS_GITHUB_RELEASE:-0}" == "1" ]]; then
    CARGO_EXTRA+=(--features github-release)
  fi
  (cd "$RUST_DIR" && cargo build --release ${CARGO_EXTRA[@]+"${CARGO_EXTRA[@]}"})
fi

if [[ ! -x "$BIN_PATH" ]]; then
  echo "ERROR: release binary not found at $BIN_PATH" >&2
  exit 1
fi
if [[ ! -f "$ICON_PATH" ]]; then
  echo "ERROR: icon not found at $ICON_PATH" >&2
  exit 1
fi

rm -rf "$WORK_DIR"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources" "$DMG_STAGE/.background" "$PKG_ROOT" "$DIST_DIR"

cp "$BIN_PATH" "$APP_BUNDLE/Contents/MacOS/melos"
chmod +x "$APP_BUNDLE/Contents/MacOS/melos"
cp "$ICON_PATH" "$APP_BUNDLE/Contents/Resources/melos.icns"

cat > "$APP_BUNDLE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>ru</string>
  <key>CFBundleDisplayName</key>
  <string>${APP_NAME}</string>
  <key>CFBundleExecutable</key>
  <string>melos</string>
  <key>CFBundleIconFile</key>
  <string>melos.icns</string>
  <key>CFBundleIdentifier</key>
  <string>${BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>${APP_NAME}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.music</string>
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
  <key>NSPrincipalClass</key>
  <string>NSApplication</string>
</dict>
</plist>
EOF

echo -n "APPL????" > "$APP_BUNDLE/Contents/PkgInfo"

# Strip extended attributes and ad-hoc sign cleanly outside iCloud
xattr -cr "$APP_BUNDLE"
codesign --force --deep --sign - "$APP_BUNDLE"
codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE"

# Generate clean 540x320 installer background PNG with subtle gradient and centered right arrow
python3 - "$DMG_STAGE/.background/background.png" <<'PY'
import struct, sys, zlib

out_path = sys.argv[1]
W, H = 540, 320
buf = bytearray(W * H * 3)

# Vertical gradient #F5F5F7 -> #E8E8ED
for y in range(H):
    t = y / (H - 1)
    r = round(245 + (232 - 245) * t)
    g = round(245 + (232 - 245) * t)
    b = round(247 + (237 - 247) * t)
    row = bytes((r, g, b)) * W
    buf[y * W * 3:(y + 1) * W * 3] = row

def dist_seg(px, py, ax, ay, bx, by):
    vx, vy = bx - ax, by - ay
    wx, wy = px - ax, py - ay
    c2 = vx * vx + vy * vy
    t = 0.0 if c2 <= 1e-6 else max(0.0, min(1.0, (wx * vx + wy * vy) / c2))
    dx = px - (ax + t * vx)
    dy = py - (ay + t * vy)
    return (dx * dx + dy * dy) ** 0.5

def blend(px, py, alpha, cr=110, cg=110, cb=115):
    if alpha <= 0.0 or not (0 <= px < W and 0 <= py < H):
        return
    a = min(1.0, max(0.0, alpha))
    idx = (py * W + px) * 3
    buf[idx] = round(buf[idx] * (1.0 - a) + cr * a)
    buf[idx + 1] = round(buf[idx + 1] * (1.0 - a) + cg * a)
    buf[idx + 2] = round(buf[idx + 2] * (1.0 - a) + cb * a)

# Centered right-pointing arrow between x=225..315, y=155
cy = 155.0
for y in range(132, 179):
    for x in range(220, 322):
        d1 = dist_seg(x, y, 225.0, cy, 312.0, cy)
        d2 = dist_seg(x, y, 297.0, cy - 14.0, 314.0, cy)
        d3 = dist_seg(x, y, 297.0, cy + 14.0, 314.0, cy)
        d = min(d1, d2, d3)
        half_w = 2.0
        cov = max(0.0, min(1.0, (half_w + 0.8 - d) / 1.6))
        if cov > 0.0:
            blend(x, y, cov * 0.85)

raw = bytearray()
stride = W * 3
for y in range(H):
    raw.append(0)
    raw.extend(buf[y * stride:(y + 1) * stride])

def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

png = b"\x89PNG\r\n\x1a\n"
png += chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0))
png += chunk(b"IDAT", zlib.compress(bytes(raw), 9))
png += chunk(b"IEND", b"")

with open(out_path, "wb") as f:
    f.write(png)
PY

# Assemble styled DMG stage (Melos.app + /Applications symlink + volume icon + background)
ditto "$APP_BUNDLE" "$DMG_STAGE/${APP_NAME}.app"
ln -s /Applications "$DMG_STAGE/Applications"
cp "$ICON_PATH" "$DMG_STAGE/.VolumeIcon.icns"
xattr -cr "$DMG_STAGE/${APP_NAME}.app"

# Detach any stale volume mounted at /Volumes/${APP_NAME} before attaching RW image
if [[ -d "/Volumes/${APP_NAME}" ]]; then
  hdiutil detach "/Volumes/${APP_NAME}" -force >/dev/null 2>&1 || true
fi

# Build RW HFS+ image, style Finder layout + volume icon, then compress to UDZO DMG
hdiutil create \
  -volname "$APP_NAME" \
  -srcfolder "$DMG_STAGE" \
  -ov \
  -format UDRW \
  -fs HFS+ \
  -size 64m \
  "$DMG_RW"

ATTACH_OUT="$(hdiutil attach -readwrite -noverify -noautoopen "$DMG_RW")"
DEV="$(echo "$ATTACH_OUT" | awk '/^\/dev\// {print $1; exit}')"
MOUNT_DIR="$(echo "$ATTACH_OUT" | sed -n 's/.*\(\/Volumes\/.*\)$/\1/p' | head -n 1)"
VOL_NAME="$(basename "$MOUNT_DIR")"

cp "$ICON_PATH" "$MOUNT_DIR/.VolumeIcon.icns"
SetFile -c icnC "$MOUNT_DIR/.VolumeIcon.icns" || true
SetFile -a C "$MOUNT_DIR" || true
SetFile -a V "$MOUNT_DIR/.background" || true

if ! osascript <<OSA
tell application "Finder"
  tell disk "$VOL_NAME"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {220, 160, 760, 508}
    set viewOptions to the icon view options of container window
    set arrangement of viewOptions to not arranged
    set icon size of viewOptions to 96
    set text size of viewOptions to 13
    set background picture of viewOptions to file ".background:background.png"
    set position of item "${APP_NAME}.app" of container window to {145, 155}
    set position of item "Applications" of container window to {395, 155}
    update without registering applications
    delay 1
    close
  end tell
end tell
OSA
then
  echo "WARN: Finder layout skipped" >&2
fi

sync
for _ in 1 2 3 4 5; do
  hdiutil detach "$DEV" >/dev/null 2>&1 && break
  sleep 1
done
if mount | grep -q "^$DEV "; then
  hdiutil detach "$DEV" -force >/dev/null 2>&1 || true
fi

hdiutil convert "$DMG_RW" -format UDZO -imagekey zlib-level=9 -ov -o "$DMG_WORK"
cp -f "$DMG_WORK" "$DMG_OUT"

# Build non-relocatable macOS .pkg installer targeting /Applications/Melos.app
ditto "$APP_BUNDLE" "$PKG_ROOT/${APP_NAME}.app"
pkgbuild --analyze --root "$PKG_ROOT" "$WORK_DIR/components.plist"
/usr/libexec/PlistBuddy -c "Set :0:BundleIsRelocatable false" "$WORK_DIR/components.plist" 2>/dev/null \
  || /usr/libexec/PlistBuddy -c "Add :0:BundleIsRelocatable bool false" "$WORK_DIR/components.plist"
pkgbuild \
  --root "$PKG_ROOT" \
  --component-plist "$WORK_DIR/components.plist" \
  --identifier "$BUNDLE_ID" \
  --version "$VERSION" \
  --install-location /Applications \
  "$COMP_PKG"

BIN_ARCHS="$(lipo -archs "$BIN_PATH" 2>/dev/null | tr ' ' ',' | sed 's/,$//')"
HOST_ARCHS="${BIN_ARCHS:-$(uname -m)}"

cat > "$WORK_DIR/distribution.xml" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
  <title>${APP_NAME} ${VERSION}</title>
  <options customize="never" require-scripts="false" hostArchitectures="${HOST_ARCHS}"/>
  <domains enable_anywhere="false" enable_currentUserHome="false" enable_localSystem="true"/>
  <choices-outline>
    <line choice="default">
      <line choice="${BUNDLE_ID}"/>
    </line>
  </choices-outline>
  <choice id="default"/>
  <choice id="${BUNDLE_ID}" visible="false">
    <pkg-ref id="${BUNDLE_ID}"/>
  </choice>
  <pkg-ref id="${BUNDLE_ID}" version="${VERSION}" onConclusion="none">${APP_NAME}-component.pkg</pkg-ref>
</installer-gui-script>
EOF

productbuild \
  --distribution "$WORK_DIR/distribution.xml" \
  --package-path "$WORK_DIR" \
  "$PKG_WORK"
cp -f "$PKG_WORK" "$PKG_OUT"

if [[ "${INSTALL_TO_APPLICATIONS:-0}" == "1" ]]; then
  rm -rf "/Applications/${APP_NAME}.app"
  ditto "$APP_BUNDLE" "/Applications/${APP_NAME}.app"
  echo "Installed: /Applications/${APP_NAME}.app"
fi

echo "Built DMG: $DMG_OUT ($(du -h "$DMG_OUT" | awk '{print $1}'))"
echo "Built PKG: $PKG_OUT ($(du -h "$PKG_OUT" | awk '{print $1}'))"
