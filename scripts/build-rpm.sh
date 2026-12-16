#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
RPM_TOP="${REPO_ROOT}/rpmbuild"

if [[ ! -x "${REPO_ROOT}/target/release/wallex" ]]; then
  echo "Release binary missing; run: cargo build --release" >&2
  exit 1
fi

rm -rf "${RPM_TOP}"
mkdir -p "${RPM_TOP}"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}

cp "${REPO_ROOT}/target/release/wallex" "${RPM_TOP}/SOURCES/wallex"
cp -a "${REPO_ROOT}/assets" "${RPM_TOP}/SOURCES/assets"
cp "${REPO_ROOT}/scripts/setup-waywallen.sh" "${RPM_TOP}/SOURCES/setup-waywallen.sh"
cp "${REPO_ROOT}/packaging/wallex.spec" "${RPM_TOP}/SPECS/wallex.spec"

rpmbuild -bb \
  --define "_topdir ${RPM_TOP}" \
  --define "_sourcedir ${RPM_TOP}/SOURCES" \
  "${RPM_TOP}/SPECS/wallex.spec"

find "${RPM_TOP}/RPMS" -name "*.rpm" -print
