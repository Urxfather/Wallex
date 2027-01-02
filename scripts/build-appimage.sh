#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
VERSION="$(grep '^version' "${REPO_ROOT}/Cargo.toml" | head -n1 | sed -E 's/.*"([^"]+)".*/\1/')"
ARCH="x86_64"
BUILD_ROOT="${REPO_ROOT}/appimagebuild"
APPDIR="${BUILD_ROOT}/Wallex.AppDir"
OUT_DIR="${REPO_ROOT}/dist"
OUT_APPIMAGE="${OUT_DIR}/Wallex-${VERSION}-${ARCH}.AppImage"

if [[ ! -x "${REPO_ROOT}/target/release/wallex" ]]; then
  echo "Release binary missing; run: cargo build --release" >&2
  exit 1
fi

LINUXDEPLOY=""
for cand in \
  "$(command -v linuxdeploy 2>/dev/null || true)" \
  "${HOME}/.cache/tauri/linuxdeploy-07333c6-x86_64.AppImage" \
  "$(find "${HOME}/.cache" -maxdepth 3 -name 'linuxdeploy*.AppImage' 2>/dev/null | head -n1 || true)"
do
  if [[ -n "${cand}" && -x "${cand}" ]]; then
    LINUXDEPLOY="${cand}"
    break
  fi
done

if [[ -z "${LINUXDEPLOY}" ]]; then
  echo "linuxdeploy not found; cannot assemble AppImage" >&2
  exit 1
fi

rm -rf "${BUILD_ROOT}"
mkdir -p \
  "${APPDIR}/usr/bin" \
  "${APPDIR}/usr/libexec/wallex" \
  "${APPDIR}/usr/share/wallex/assets" \
  "${APPDIR}/usr/share/applications" \
  "${APPDIR}/usr/share/icons/hicolor/scalable/apps" \
  "${APPDIR}/usr/share/licenses/wallex" \
  "${OUT_DIR}"

install -Dm0755 "${REPO_ROOT}/target/release/wallex" "${APPDIR}/usr/bin/wallex"
install -Dm0755 "${REPO_ROOT}/scripts/setup-waywallen.sh" "${APPDIR}/usr/libexec/wallex/setup-waywallen.sh"
install -Dm0644 "${REPO_ROOT}/assets/licenses/WAYWALLEN-MIT.txt" "${APPDIR}/usr/share/licenses/wallex/WAYWALLEN-MIT.txt"
install -Dm0644 "${REPO_ROOT}/assets/licenses/WAYWALLEN-DISPLAY-MIT.txt" "${APPDIR}/usr/share/licenses/wallex/WAYWALLEN-DISPLAY-MIT.txt"
install -Dm0644 "${REPO_ROOT}/assets/io.wallex.Desktop.desktop" "${APPDIR}/usr/share/applications/io.wallex.Desktop.desktop"
install -Dm0644 "${REPO_ROOT}/assets/io.wallex.Desktop.desktop" "${APPDIR}/io.wallex.Desktop.desktop"
install -Dm0644 "${REPO_ROOT}/data/icons/hicolor/scalable/apps/io.wallex.Desktop.svg" "${APPDIR}/usr/share/icons/hicolor/scalable/apps/io.wallex.Desktop.svg"
install -Dm0644 "${REPO_ROOT}/data/icons/hicolor/symbolic/apps/io.wallex.Desktop-symbolic.svg" "${APPDIR}/usr/share/icons/hicolor/symbolic/apps/io.wallex.Desktop-symbolic.svg"
install -Dm0644 "${REPO_ROOT}/data/icons/hicolor/scalable/apps/io.wallex.Desktop.svg" "${APPDIR}/io.wallex.Desktop.svg"

cp -a "${REPO_ROOT}/assets/." "${APPDIR}/usr/share/wallex/assets/"
rm -f "${APPDIR}/usr/share/wallex/assets/io.wallex.Desktop.desktop"
rm -rf "${APPDIR}/usr/share/wallex/assets/screenshots" "${APPDIR}/usr/share/wallex/assets/demo"

cat > "${APPDIR}/AppRun" <<'EOF'
#!/usr/bin/env bash
set -e
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export WALLEX_ASSETS_DIR="${HERE}/usr/share/wallex/assets"
export XDG_DATA_DIRS="${HERE}/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
if [[ -d "${HERE}/usr/lib" ]]; then
  export LD_LIBRARY_PATH="${HERE}/usr/lib:${LD_LIBRARY_PATH:-}"
fi
exec "${HERE}/usr/bin/wallex" "$@"
EOF
chmod 0755 "${APPDIR}/AppRun"

# Extract linuxdeploy cleanly (works even without FUSE) and invoke its bundled appimagetool
(
  cd "${BUILD_ROOT}"
  "${LINUXDEPLOY}" --appimage-extract >/dev/null
)
APPIMAGETOOL="${BUILD_ROOT}/squashfs-root/plugins/linuxdeploy-plugin-appimage/bin/appimagetool"
if [[ ! -x "${APPIMAGETOOL}" ]]; then
  APPIMAGETOOL="$(find "${BUILD_ROOT}/squashfs-root" -name 'appimagetool*' -type f -executable | head -n1 || true)"
fi

if [[ -z "${APPIMAGETOOL}" || ! -x "${APPIMAGETOOL}" ]]; then
  # Fallback to linuxdeploy direct output
  NO_STRIP=1 VERSION="${VERSION}" OUTPUT="${OUT_APPIMAGE}" \
    "${LINUXDEPLOY}" --appdir "${APPDIR}" --output appimage
else
  ARCH="${ARCH}" VERSION="${VERSION}" "${APPIMAGETOOL}" --no-appstream "${APPDIR}" "${OUT_APPIMAGE}"
fi

chmod +x "${OUT_APPIMAGE}"
ls -lh "${OUT_APPIMAGE}"
