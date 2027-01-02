#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
VERSION="$(grep '^version' "${REPO_ROOT}/Cargo.toml" | head -n1 | sed -E 's/.*"([^"]+)".*/\1/')"
ARCH="amd64"
OUT_DIR="${REPO_ROOT}/dist"
OUT_SNAP="${OUT_DIR}/wallex_${VERSION}_${ARCH}.snap"
SNAP_BUILD="${REPO_ROOT}/snapbuild"
PRIME_DIR="${SNAP_BUILD}/prime"

mkdir -p "${OUT_DIR}"

if command -v snapcraft >/dev/null 2>&1; then
  echo "Building Snap using snapcraft..."
  (cd "${REPO_ROOT}" && snapcraft pack --output "${OUT_SNAP}")
  ls -lh "${OUT_SNAP}"
  sha256sum "${OUT_SNAP}"
  exit 0
fi

echo "snapcraft not installed; building reproducible local Snap via cargo + snap pack..."
(cd "${REPO_ROOT}" && cargo build --release)

rm -rf "${SNAP_BUILD}"
mkdir -p \
  "${PRIME_DIR}/usr/bin" \
  "${PRIME_DIR}/usr/share/applications" \
  "${PRIME_DIR}/usr/share/metainfo" \
  "${PRIME_DIR}/usr/share/icons/hicolor/scalable/apps" \
  "${PRIME_DIR}/usr/share/icons/hicolor/symbolic/apps" \
  "${PRIME_DIR}/usr/share/licenses/io.wallex.Desktop" \
  "${PRIME_DIR}/usr/share/wallex/assets" \
  "${PRIME_DIR}/meta/gui" \
  "${PRIME_DIR}/gnome-platform" \
  "${PRIME_DIR}/gpu-2404" \
  "${PRIME_DIR}/ffmpeg-2404" \
  "${PRIME_DIR}/data-dir/themes" \
  "${PRIME_DIR}/data-dir/icons" \
  "${PRIME_DIR}/data-dir/sounds"

install -Dm0755 "${REPO_ROOT}/target/release/wallex" "${PRIME_DIR}/usr/bin/wallex"
install -Dm0644 "${REPO_ROOT}/assets/io.wallex.Desktop.desktop" "${PRIME_DIR}/usr/share/applications/io.wallex.Desktop.desktop"
install -Dm0644 "${REPO_ROOT}/assets/io.wallex.Desktop.metainfo.xml" "${PRIME_DIR}/usr/share/metainfo/io.wallex.Desktop.metainfo.xml"
install -Dm0644 "${REPO_ROOT}/data/icons/hicolor/scalable/apps/io.wallex.Desktop.svg" "${PRIME_DIR}/usr/share/icons/hicolor/scalable/apps/io.wallex.Desktop.svg"
install -Dm0644 "${REPO_ROOT}/data/icons/hicolor/symbolic/apps/io.wallex.Desktop-symbolic.svg" "${PRIME_DIR}/usr/share/icons/hicolor/symbolic/apps/io.wallex.Desktop-symbolic.svg"
install -Dm0644 "${REPO_ROOT}/LICENSE" "${PRIME_DIR}/usr/share/licenses/io.wallex.Desktop/LICENSE"
install -Dm0644 "${REPO_ROOT}/assets/licenses/WAYWALLEN-MIT.txt" "${PRIME_DIR}/usr/share/licenses/io.wallex.Desktop/WAYWALLEN-MIT.txt"
install -Dm0644 "${REPO_ROOT}/assets/licenses/WAYWALLEN-DISPLAY-MIT.txt" "${PRIME_DIR}/usr/share/licenses/io.wallex.Desktop/WAYWALLEN-DISPLAY-MIT.txt"

cp -a "${REPO_ROOT}/assets/." "${PRIME_DIR}/usr/share/wallex/assets/"
rm -f "${PRIME_DIR}/usr/share/wallex/assets/io.wallex.Desktop.desktop" "${PRIME_DIR}/usr/share/wallex/assets/io.wallex.Desktop.metainfo.xml"
rm -rf "${PRIME_DIR}/usr/share/wallex/assets/screenshots" "${PRIME_DIR}/usr/share/wallex/assets/demo"

# Desktop launcher & icon inside meta/gui (named <app>.desktop so snapd populates [Snap Info] DesktopFile)
cp "${REPO_ROOT}/assets/icons/hicolor/scalable/apps/io.wallex.Desktop.svg" "${PRIME_DIR}/meta/gui/io.wallex.Desktop.svg"
cp "${REPO_ROOT}/assets/io.wallex.Desktop.metainfo.xml" "${PRIME_DIR}/meta/gui/io.wallex.Desktop.metainfo.xml"
sed 's|^Icon=.*|Icon=${SNAP}/meta/gui/io.wallex.Desktop.svg|' \
  "${REPO_ROOT}/assets/io.wallex.Desktop.desktop" > "${PRIME_DIR}/meta/gui/wallex.desktop"

cat > "${PRIME_DIR}/usr/bin/wallex-snap-launch" <<'EOF'
#!/usr/bin/env bash
set -e
export SNAP_DESKTOP_RUNTIME="${SNAP}/gnome-platform"
export GTK_USE_PORTAL=1
export WALLEX_ASSETS_DIR="${SNAP}/usr/share/wallex/assets"
export PATH="${SNAP}/ffmpeg-2404/usr/bin:${PATH}"
export LD_LIBRARY_PATH="${SNAP}/ffmpeg-2404/usr/lib/x86_64-linux-gnu:${LD_LIBRARY_PATH:-}"

if [[ -x "${SNAP}/gpu-2404/bin/gpu-2404-provider-wrapper" ]]; then
  exec "${SNAP}/gpu-2404/bin/gpu-2404-provider-wrapper" \
    "${SNAP}/gnome-platform/command-chain/desktop-launch" \
    "${SNAP}/usr/bin/wallex" "$@"
fi
exec "${SNAP}/gnome-platform/command-chain/desktop-launch" "${SNAP}/usr/bin/wallex" "$@"
EOF
chmod 0755 "${PRIME_DIR}/usr/bin/wallex-snap-launch"

cat > "${PRIME_DIR}/meta/snap.yaml" <<EOF
name: wallex
version: '${VERSION}'
summary: Native Linux wallpaper studio
description: |
  Wallex is a fast, native Linux wallpaper studio built with Rust, GTK4, and
  Libadwaita. Browse curated, community, and live 4K wallpapers, organize
  collections by theme, preview artwork in full resolution, and apply desktop
  backgrounds cleanly through portals.
license: MIT
base: core24
grade: stable
confinement: strict
architectures:
  - ${ARCH}
apps:
  wallex:
    command: usr/bin/wallex-snap-launch
    common-id: io.wallex.Desktop
    environment:
      SNAP_DESKTOP_RUNTIME: \$SNAP/gnome-platform
      GTK_USE_PORTAL: '1'
      WALLEX_ASSETS_DIR: \$SNAP/usr/share/wallex/assets
    plugs:
      - desktop
      - desktop-legacy
      - wayland
      - x11
      - opengl
      - network
      - home
      - removable-media
      - password-manager-service
      - audio-playback
      - gnome-46-2404
      - mesa-2404
      - gtk-3-themes
      - icon-themes
      - sound-themes
      - ffmpeg-2404
plugs:
  gnome-46-2404:
    interface: content
    target: \$SNAP/gnome-platform
    default-provider: gnome-46-2404
  mesa-2404:
    interface: content
    content: gpu-2404
    target: \$SNAP/gpu-2404
    default-provider: mesa-2404
  gtk-3-themes:
    interface: content
    target: \$SNAP/data-dir/themes
    default-provider: gtk-common-themes
  icon-themes:
    interface: content
    target: \$SNAP/data-dir/icons
    default-provider: gtk-common-themes
  sound-themes:
    interface: content
    target: \$SNAP/data-dir/sounds
    default-provider: gtk-common-themes
  ffmpeg-2404:
    interface: content
    target: \$SNAP/ffmpeg-2404
    default-provider: ffmpeg-2404
EOF

snap pack --check-skeleton "${PRIME_DIR}"
test -f "${PRIME_DIR}/meta/gui/wallex.desktop" || { echo "Missing meta/gui/wallex.desktop" >&2; exit 1; }
test ! -e "${PRIME_DIR}/meta/gui/io.wallex.Desktop.desktop" || { echo "Unexpected duplicate desktop file in meta/gui" >&2; exit 1; }
! grep -qE '^\s+desktop:' "${PRIME_DIR}/meta/snap.yaml" || { echo "Invalid snapcraft-only 'desktop:' key in meta/snap.yaml" >&2; exit 1; }
snap pack "${PRIME_DIR}" --filename="${OUT_SNAP}"
ls -lh "${OUT_SNAP}"
sha256sum "${OUT_SNAP}"
