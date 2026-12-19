#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"

echo "=== [Tahap 1C Check 1/3] Menjalankan unit test archive-parser di host ==="
cargo test \
  --manifest-path "${ROOT_DIR}/Cargo.toml" \
  -p archive-parser

echo ""
echo "=== [Tahap 1C Check 2/3] Cargo check seluruh workspace untuk wasm32-unknown-unknown ==="
cargo check \
  --manifest-path "${ROOT_DIR}/Cargo.toml" \
  -p worker-protocol \
  -p archive-parser \
  -p matrix-engine \
  -p import-worker \
  -p frontend \
  --target wasm32-unknown-unknown

echo ""
echo "=== [Tahap 1C Check 3/3] Trunk build release (UI + matrix-engine + import-worker) ==="
(
  cd "${ROOT_DIR}/frontend"
  trunk build --release
)

DIST_DIR="${ROOT_DIR}/frontend/dist"
echo ""
echo "=== Ringkasan Ukuran Artefak WASM ==="
for f in \
  $(find "${DIST_DIR}" -maxdepth 1 -name "*.wasm" | sort) \
  "${DIST_DIR}/workers/matrix_engine/matrix_engine_bg.wasm" \
  "${DIST_DIR}/workers/import_worker/import_worker_bg.wasm"; do
  if [[ -f "${f}" ]]; then
    RAW=$(wc -c < "${f}" | tr -d ' ')
    GZ=$(gzip -c "${f}" | wc -c | tr -d ' ')
    echo "$(basename "${f}") | raw=${RAW} bytes | gzip=${GZ} bytes"
  else
    echo "PERINGATAN: Artefak tidak ditemukan: ${f}" >&2
  fi
done
