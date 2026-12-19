#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"

echo "=== [Tahap 2 Check 1/3] Cargo check seluruh workspace untuk wasm32-unknown-unknown ==="
cargo check \
  --manifest-path "${ROOT_DIR}/Cargo.toml" \
  -p worker-protocol \
  -p matrix-engine \
  -p frontend \
  --target wasm32-unknown-unknown

echo ""
echo "=== [Tahap 2 Check 2/3] Trunk build release (UI Shell + post_build Worker WASM) ==="
(
  cd "${ROOT_DIR}/frontend"
  trunk build --release
)

echo ""
echo "=== [Tahap 2 Check 3/3] Laporan ukuran bundle ==="
DIST_DIR="${ROOT_DIR}/frontend/dist"
UI_WASM=$(find "${DIST_DIR}" -maxdepth 1 -name "*.wasm" | head -n 1 || true)
WORKER_WASM="${DIST_DIR}/workers/matrix_engine/matrix_engine_bg.wasm"

if [[ -n "${UI_WASM}" && -f "${UI_WASM}" ]]; then
  UI_RAW=$(wc -c < "${UI_WASM}" | tr -d ' ')
  UI_GZ=$(gzip -c "${UI_WASM}" | wc -c | tr -d ' ')
  echo "UI Shell WASM     : $(basename "${UI_WASM}") | raw=${UI_RAW} bytes | gzip=${UI_GZ} bytes"
else
  echo "PERINGATAN: UI Shell WASM tidak ditemukan di ${DIST_DIR}" >&2
fi

if [[ -f "${WORKER_WASM}" ]]; then
  W_RAW=$(wc -c < "${WORKER_WASM}" | tr -d ' ')
  W_GZ=$(gzip -c "${WORKER_WASM}" | wc -c | tr -d ' ')
  echo "Worker E2EE WASM  : matrix_engine_bg.wasm | raw=${W_RAW} bytes | gzip=${W_GZ} bytes"
else
  echo "ERROR: Worker WASM tidak ditemukan di ${WORKER_WASM}" >&2
  exit 1
fi

if [[ ! -f "${DIST_DIR}/workers/matrix_engine/boot.js" ]]; then
  echo "ERROR: boot.js worker tidak ditemukan di ${DIST_DIR}/workers/matrix_engine/boot.js" >&2
  exit 1
fi

echo ""
echo "Semua artefak Tahap 2 berhasil dibangun di ${DIST_DIR}."
