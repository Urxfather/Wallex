#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
VERSION="$(grep '^version' "${REPO_ROOT}/Cargo.toml" | head -n1 | sed -E 's/.*"([^"]+)".*/\1/')"
ARCH="amd64"
PKG_NAME="wallex_${VERSION}_${ARCH}"
DEB_TOP="${REPO_ROOT}/debbuild"
PKG_ROOT="${DEB_TOP}/${PKG_NAME}"
OUT_DIR="${REPO_ROOT}/dist"

if [[ ! -x "${REPO_ROOT}/target/release/wallex" ]]; then
  echo "Release binary missing; run: cargo build --release" >&2
  exit 1
fi

rm -rf "${DEB_TOP}"
mkdir -p \
  "${PKG_ROOT}/DEBIAN" \
  "${PKG_ROOT}/usr/bin" \
  "${PKG_ROOT}/usr/libexec/wallex" \
  "${PKG_ROOT}/usr/share/wallex/assets" \
  "${PKG_ROOT}/usr/share/applications" \
  "${PKG_ROOT}/usr/share/icons/hicolor/scalable/apps" \
  "${PKG_ROOT}/usr/share/doc/wallex" \
  "${OUT_DIR}"

install -Dm0755 "${REPO_ROOT}/target/release/wallex" "${PKG_ROOT}/usr/bin/wallex"
install -Dm0755 "${REPO_ROOT}/scripts/setup-waywallen.sh" "${PKG_ROOT}/usr/libexec/wallex/setup-waywallen.sh"
install -Dm0644 "${REPO_ROOT}/assets/licenses/WAYWALLEN-MIT.txt" "${PKG_ROOT}/usr/share/doc/wallex/WAYWALLEN-MIT.txt"
install -Dm0644 "${REPO_ROOT}/assets/licenses/WAYWALLEN-DISPLAY-MIT.txt" "${PKG_ROOT}/usr/share/doc/wallex/WAYWALLEN-DISPLAY-MIT.txt"
install -Dm0644 "${REPO_ROOT}/assets/io.wallex.Desktop.desktop" "${PKG_ROOT}/usr/share/applications/io.wallex.Desktop.desktop"
install -Dm0644 "${REPO_ROOT}/data/icons/hicolor/scalable/apps/io.wallex.Desktop.svg" "${PKG_ROOT}/usr/share/icons/hicolor/scalable/apps/io.wallex.Desktop.svg"
install -Dm0644 "${REPO_ROOT}/data/icons/hicolor/symbolic/apps/io.wallex.Desktop-symbolic.svg" "${PKG_ROOT}/usr/share/icons/hicolor/symbolic/apps/io.wallex.Desktop-symbolic.svg"

cp -a "${REPO_ROOT}/assets/." "${PKG_ROOT}/usr/share/wallex/assets/"
rm -f "${PKG_ROOT}/usr/share/wallex/assets/io.wallex.Desktop.desktop"
rm -rf "${PKG_ROOT}/usr/share/wallex/assets/screenshots" "${PKG_ROOT}/usr/share/wallex/assets/demo"

INSTALLED_SIZE="$(du -sk "${PKG_ROOT}/usr" | awk '{print $1}')"

cat > "${PKG_ROOT}/DEBIAN/control" <<EOF
Package: wallex
Version: ${VERSION}
Section: graphics
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: Wallex Contributors <noreply@github.com>
Homepage: https://github.com/Urxfather/Wallex
Depends: libgtk-4-1 (>= 4.10), libadwaita-1-0 (>= 1.4), libsqlite3-0, hicolor-icon-theme
Recommends: ffmpeg
Description: Native Linux GTK4 & Libadwaita wallpaper studio
 Wallex is a fast, native Linux desktop wallpaper application written in Rust
 with GTK4, Libadwaita, and SQLite. It features a live adaptive frosted-glass
 sidebar, Explore and Categories dashboards, Live Video Wallpapers, smart desktop
 audio controls, Community discovery, My Devices, and offline support.
EOF

cat > "${PKG_ROOT}/DEBIAN/postinst" <<'EOF'
#!/usr/bin/env bash
set -e
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
fi
EOF
chmod 0755 "${PKG_ROOT}/DEBIAN/postinst"

cat > "${PKG_ROOT}/DEBIAN/postrm" <<'EOF'
#!/usr/bin/env bash
set -e
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
fi
EOF
chmod 0755 "${PKG_ROOT}/DEBIAN/postrm"

OUT_DEB="${OUT_DIR}/${PKG_NAME}.deb"
dpkg-deb --build --root-owner-group "${PKG_ROOT}" "${OUT_DEB}"
ls -lh "${OUT_DEB}"
