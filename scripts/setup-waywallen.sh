#!/usr/bin/env bash
set -euo pipefail

# Official Waywallen + waywallen-display installer for Wallex on Fedora GNOME Wayland.
# Preserves MIT licensing (Copyright (c) 2026 hypengw) and disables conflicting legacy extensions.

WAYWALLEN_VERSION="v0.6.3"
WAYWALLEN_APPIMAGE="waywallen-0.6.3-x86_64.AppImage"
DISPLAY_VERSION="v0.4.9"
DISPLAY_ZIP="waywallen-gnome-0.4.9-x86_64.zip"

DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/wallex/waywallen"
APPIMAGE_URL="https://github.com/waywallen/waywallen/releases/download/${WAYWALLEN_VERSION}/${WAYWALLEN_APPIMAGE}"
DISPLAY_URL="https://github.com/waywallen/waywallen-display/releases/download/${DISPLAY_VERSION}/${DISPLAY_ZIP}"

mkdir -p "$DATA_DIR"
cd "$DATA_DIR"

echo "[1/4] Fetching Waywallen ${WAYWALLEN_VERSION}..."
curl -fSL -C - --retry 3 -o "${WAYWALLEN_APPIMAGE}" "${APPIMAGE_URL}"
chmod +x "${WAYWALLEN_APPIMAGE}"

echo "[2/4] Extracting Waywallen runtime to ${DATA_DIR}/squashfs-root..."
rm -rf squashfs-root
"./${WAYWALLEN_APPIMAGE}" --appimage-extract >/dev/null

echo "[3/4] Fetching waywallen-gnome ${DISPLAY_VERSION}..."
curl -fSL -C - --retry 3 -o "${DISPLAY_ZIP}" "${DISPLAY_URL}"

echo "[4/4] Installing org.waywallen.gnome@waywallen.io and disabling legacy wallex extension..."
gnome-extensions disable wallex-live-wallpaper@wallex.io >/dev/null 2>&1 || true
gnome-extensions install --force "${DATA_DIR}/${DISPLAY_ZIP}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PATCH_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)/assets/waywallen-display-patches"
EXT_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/org.waywallen.gnome@waywallen.io"
if [[ -d "${PATCH_DIR}" && -d "${EXT_DIR}" ]]; then
  cp -f "${PATCH_DIR}/gnomeShellOverride.js" "${EXT_DIR}/gnomeShellOverride.js"
  cp -f "${PATCH_DIR}/wallpaper.js" "${EXT_DIR}/wallpaper.js"
  cp -f "${PATCH_DIR}/windowManager.js" "${EXT_DIR}/windowManager.js"
  cp -f "${PATCH_DIR}/pointerForwarder.js" "${EXT_DIR}/pointerForwarder.js"
  mkdir -p "${EXT_DIR}/renderer"
  cp -f "${PATCH_DIR}/renderer/renderer.js" "${EXT_DIR}/renderer/renderer.js"
  chmod +x "${EXT_DIR}/renderer/renderer.js"
fi
# Keep org.waywallen.gnome disabled while idle so GNOME static wallpapers stay visible;
# Wallex enables it automatically when a Live Wallpaper is applied and disables it on Stop.
gnome-extensions disable org.waywallen.gnome@waywallen.io >/dev/null 2>&1 || true

STATE=$(gnome-extensions info org.waywallen.gnome@waywallen.io 2>/dev/null | awk -F: '/State:/ {gsub(/^ +| +$/, "", $2); print $2}' || true)
echo "Waywallen runtime ready at: ${DATA_DIR}/squashfs-root"
if [[ -z "${STATE}" ]]; then
  echo "NOTE: GNOME Shell on Wayland needs one logout/login before loading newly installed extensions."
else
  echo "Extension state: ${STATE} (auto-activated by Wallex during Live Wallpaper playback)"
fi
