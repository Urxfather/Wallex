#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

APP_ID="io.wallex.Desktop"
ICON_SRC="${REPO_ROOT}/data/icons/hicolor/scalable/apps/${APP_ID}.svg"
SYM_ICON_SRC="${REPO_ROOT}/data/icons/hicolor/symbolic/apps/${APP_ID}-symbolic.svg"
DESKTOP_SRC="${REPO_ROOT}/assets/${APP_ID}.desktop"

DATA_HOME="${XDG_DATA_HOME:-${HOME}/.local/share}"
ICON_DIR="${DATA_HOME}/icons/hicolor/scalable/apps"
SYM_ICON_DIR="${DATA_HOME}/icons/hicolor/symbolic/apps"
APP_DIR="${DATA_HOME}/applications"

WITH_SHORTCUT=0
for arg in "$@"; do
  case "${arg}" in
    --desktop-shortcut)
      WITH_SHORTCUT=1
      ;;
    -h|--help)
      echo "Usage: $(basename "$0") [--desktop-shortcut]"
      exit 0
      ;;
    *)
      echo "Unknown option: ${arg}" >&2
      exit 1
      ;;
  esac
done

if [[ ! -f "${ICON_SRC}" ]]; then
  echo "Missing icon file: ${ICON_SRC}" >&2
  exit 1
fi

if [[ ! -f "${DESKTOP_SRC}" ]]; then
  echo "Missing desktop file: ${DESKTOP_SRC}" >&2
  exit 1
fi

EXEC_BIN="wallex"
if [[ -x "${REPO_ROOT}/target/release/wallex" ]]; then
  EXEC_BIN="${REPO_ROOT}/target/release/wallex"
elif [[ -x "${REPO_ROOT}/target/debug/wallex" ]]; then
  EXEC_BIN="${REPO_ROOT}/target/debug/wallex"
elif command -v wallex >/dev/null 2>&1; then
  EXEC_BIN="$(command -v wallex)"
fi

mkdir -p "${ICON_DIR}" "${SYM_ICON_DIR}" "${APP_DIR}"
install -m 0644 "${ICON_SRC}" "${ICON_DIR}/${APP_ID}.svg"
if [[ -f "${SYM_ICON_SRC}" ]]; then
  install -m 0644 "${SYM_ICON_SRC}" "${SYM_ICON_DIR}/${APP_ID}-symbolic.svg"
fi

sed "s|^Exec=.*|Exec=${EXEC_BIN}|" "${DESKTOP_SRC}" > "${APP_DIR}/${APP_ID}.desktop"
chmod 0644 "${APP_DIR}/${APP_ID}.desktop"

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "${DATA_HOME}/icons/hicolor" >/dev/null 2>&1 || true
fi

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "${APP_DIR}" >/dev/null 2>&1 || true
fi

if [[ "${WITH_SHORTCUT}" -eq 1 ]]; then
  DESKTOP_DIR="$(xdg-user-dir DESKTOP 2>/dev/null || echo "${HOME}/Desktop")"
  mkdir -p "${DESKTOP_DIR}"
  cp "${APP_DIR}/${APP_ID}.desktop" "${DESKTOP_DIR}/${APP_ID}.desktop"
  chmod 0755 "${DESKTOP_DIR}/${APP_ID}.desktop"
  if command -v gio >/dev/null 2>&1; then
    gio set "${DESKTOP_DIR}/${APP_ID}.desktop" metadata::trusted true >/dev/null 2>&1 || true
  fi
fi

echo "Installed ${APP_ID} icon to ${ICON_DIR}/${APP_ID}.svg"
echo "Installed ${APP_ID}.desktop to ${APP_DIR}/${APP_ID}.desktop (Exec=${EXEC_BIN})"
