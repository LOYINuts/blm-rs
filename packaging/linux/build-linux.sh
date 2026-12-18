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
ARCH="$(uname -m)"
OUT_DIR="dist"
STAGE="target/pkg-linux/blm-rs-v${VERSION}-linux-${ARCH}"

echo "==> Building blm-rs v${VERSION} for Linux (${ARCH})..."
cargo build --release --locked

rm -rf "${STAGE}"
mkdir -p "${STAGE}/blm-data" "${OUT_DIR}"
touch "${STAGE}/.portable"

cp target/release/blm-rs "${STAGE}/blm-rs"
chmod +x "${STAGE}/blm-rs"
cp assets/icon.png "${STAGE}/blm-rs.png"
cp packaging/linux/blm-rs.desktop "${STAGE}/blm-rs.desktop"
cp README.md LICENSE THIRD-PARTY-NOTICES.md "${STAGE}/"
cp -R licenses "${STAGE}/licenses"

# Optional user-local desktop launcher installer (keeps blm-data portable beside binary)
cat > "${STAGE}/install-launcher.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "${HOME}/.local/share/applications" "${HOME}/.local/share/icons/hicolor/256x256/apps"
cp "${DIR}/blm-rs.png" "${HOME}/.local/share/icons/hicolor/256x256/apps/blm-rs.png"
# Escape the Exec path per the Desktop Entry spec (literal %, backslash, quote, $, backtick).
EXEC_PATH="${DIR}/blm-rs"
EXEC_PATH="${EXEC_PATH//%/%%}"
EXEC_PATH="${EXEC_PATH//\\/\\\\}"
EXEC_PATH="${EXEC_PATH//\"/\\\"}"
EXEC_PATH="${EXEC_PATH//\$/\\\$}"
EXEC_PATH="${EXEC_PATH//\`/\\\`}"
EXEC_LINE="Exec=\"${EXEC_PATH}\"" awk 'BEGIN{e=ENVIRON["EXEC_LINE"]} /^Exec=/{print e; next} {print}' "${DIR}/blm-rs.desktop" > "${HOME}/.local/share/applications/io.blmrs.blm-rs.desktop"
echo "Installed desktop launcher pointing to ${DIR}/blm-rs (portable data stays in ${DIR}/blm-data)."
EOF
chmod +x "${STAGE}/install-launcher.sh"

ARCHIVE="${OUT_DIR}/blm-rs-v${VERSION}-linux-${ARCH}-portable.tar.gz"
tar -C "target/pkg-linux" -czf "${ARCHIVE}" "blm-rs-v${VERSION}-linux-${ARCH}"
echo "==> Created ${ARCHIVE}"
