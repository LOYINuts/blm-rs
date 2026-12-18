#!/usr/bin/env bash
set -euo pipefail

CARGO_VERSION="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -n1)"
if [[ -z "${CARGO_VERSION}" ]]; then
  echo "Could not parse package version from Cargo.toml" >&2
  exit 1
fi
VERSION="${1:-${CARGO_VERSION}}"
VERSION="${VERSION#v}"
if [[ "${VERSION}" != "${CARGO_VERSION}" ]]; then
  echo "Requested version '${VERSION}' does not match Cargo.toml version '${CARGO_VERSION}'" >&2
  exit 1
fi
TARGET="${2:-}"
ARCH="$(uname -m)"
if [[ -n "${TARGET}" ]]; then
  ARCH="${TARGET%%-*}"
  cargo build --release --locked --target "${TARGET}"
  BIN="target/${TARGET}/release/blm-rs"
else
  cargo build --release --locked
  BIN="target/release/blm-rs"
fi

OUT_DIR="dist"
STAGE="target/pkg-macos"
APP="${STAGE}/blm-rs.app"
ICONSET="${STAGE}/AppIcon.iconset"

rm -rf "${STAGE}"
mkdir -p "${APP}/Contents/MacOS" "${APP}/Contents/Resources" "${ICONSET}" "${OUT_DIR}"

cp "${BIN}" "${APP}/Contents/MacOS/blm-rs"
chmod +x "${APP}/Contents/MacOS/blm-rs"
cp packaging/macos/Info.plist "${APP}/Contents/Info.plist"
cp LICENSE THIRD-PARTY-NOTICES.md "${APP}/Contents/Resources/"
cp -R licenses "${APP}/Contents/Resources/licenses"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "${APP}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${VERSION}" "${APP}/Contents/Info.plist"

# Build macOS .icns from assets/icon.png using native macOS sips + iconutil
for sz in 16 32 128 256 512; do
  sips -z "${sz}" "${sz}" assets/icon.png --out "${ICONSET}/icon_${sz}x${sz}.png" >/dev/null
done
cp "${ICONSET}/icon_32x32.png" "${ICONSET}/icon_16x16@2x.png"
sips -z 64 64 assets/icon.png --out "${ICONSET}/icon_32x32@2x.png" >/dev/null
cp "${ICONSET}/icon_256x256.png" "${ICONSET}/icon_128x128@2x.png"
cp "${ICONSET}/icon_512x512.png" "${ICONSET}/icon_256x256@2x.png"
sips -z 1024 1024 assets/icon.png --out "${ICONSET}/icon_512x512@2x.png" >/dev/null
iconutil -c icns "${ICONSET}" -o "${APP}/Contents/Resources/AppIcon.icns"

# Create drag-to-Applications DMG
DMG_STAGE="${STAGE}/dmg-root"
mkdir -p "${DMG_STAGE}"
cp -R "${APP}" "${DMG_STAGE}/"
cp LICENSE THIRD-PARTY-NOTICES.md "${DMG_STAGE}/"
ln -s /Applications "${DMG_STAGE}/Applications"
DMG="${OUT_DIR}/blm-rs-v${VERSION}-macos-${ARCH}.dmg"
rm -f "${DMG}"
hdiutil create -volname "blm-rs ${VERSION}" -srcfolder "${DMG_STAGE}" -ov -format UDZO "${DMG}"
echo "==> Created ${DMG}"
