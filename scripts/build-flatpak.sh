#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
BUILD_DIR="${REPO_ROOT}/flatpakbuild"
REPO_DIR="${BUILD_DIR}/repo"
OUT_DIR="${REPO_ROOT}/dist"
MANIFEST="${REPO_ROOT}/packaging/flatpak/io.wallex.Desktop.yml"
LOCAL_MANIFEST="${BUILD_DIR}/io.wallex.Desktop.local.yml"

mkdir -p "${BUILD_DIR}" "${OUT_DIR}"

# Build from local checkout by substituting git source with local dir while keeping offline cargo-sources.json
python3 - "${MANIFEST}" "${LOCAL_MANIFEST}" "${REPO_ROOT}" <<'PY'
import sys, pathlib, re
src = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
repo_root = sys.argv[3]
local_src = f"""      - type: dir
        path: {repo_root}
        skip:
          - target
          - flatpakbuild
          - .flatpak-builder
          - rpmbuild
          - debbuild
          - appimagebuild
          - dist
          - .git
      - {repo_root}/packaging/flatpak/cargo-sources.json"""
out = re.sub(
    r"      - type: git\n        url: .*\n        (?:tag|commit): .*\n      - cargo-sources\.json",
    local_src,
    src,
)
pathlib.Path(sys.argv[2]).write_text(out, encoding="utf-8")
PY

flatpak-builder --user --force-clean --repo="${REPO_DIR}" "${BUILD_DIR}/build-dir" "${LOCAL_MANIFEST}"
flatpak build-bundle "${REPO_DIR}" "${OUT_DIR}/io.wallex.Desktop-2.0.0-x86_64.flatpak" io.wallex.Desktop
ls -lh "${OUT_DIR}/io.wallex.Desktop-2.0.0-x86_64.flatpak"
