#!/usr/bin/env bash
set -euo pipefail

TARGET="${1:-x86_64-pc-windows-msvc}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

export RUSTFLAGS="-Zunstable-options -Cpanic=immediate-abort -Zlocation-detail=none -Zfmt-debug=none -Cllvm-args=-enable-ipra --cfg windows_slim_errors -Clink-arg=/OPT:REF -Clink-arg=/OPT:ICF -Clink-arg=/DEBUG:NONE -Clink-arg=/NOCOFFGRPINFO"

cargo +nightly build --release --target "${TARGET}" \
  -Z build-std=std,panic_abort \
  -Z build-std-features=optimize_for_size \
  -p velt-app

VELT_EXE="${ROOT_DIR}/target/${TARGET}/release/velt.exe"
VELT_PAYLOAD_PATH="${VELT_EXE}" \
  cargo +nightly build --release --target "${TARGET}" \
  -Z build-std=std,panic_abort \
  -Z build-std-features=optimize_for_size \
  -p velt-setup

ls -lh "${VELT_EXE}" "${ROOT_DIR}/target/${TARGET}/release/velt-setup.exe"
