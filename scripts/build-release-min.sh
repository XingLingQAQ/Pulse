#!/usr/bin/env bash
set -euo pipefail

TARGET="${1:-x86_64-pc-windows-msvc}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

export RUSTFLAGS="-Zunstable-options -Cpanic=immediate-abort -Zlocation-detail=none -Zfmt-debug=none -Clink-arg=/OPT:REF -Clink-arg=/OPT:ICF -Clink-arg=/DEBUG:NONE"

cargo +nightly build --release --target "${TARGET}" \
  -Z build-std=std,panic_abort \
  -Z build-std-features=optimize_for_size \
  -p pulse-app

PULSE_EXE="${ROOT_DIR}/target/${TARGET}/release/pulse.exe"
PULSE_PAYLOAD_PATH="${PULSE_EXE}" \
  cargo +nightly build --release --target "${TARGET}" \
  -Z build-std=std,panic_abort \
  -Z build-std-features=optimize_for_size \
  -p pulse-setup

ls -lh "${PULSE_EXE}" "${ROOT_DIR}/target/${TARGET}/release/pulse-setup.exe"
