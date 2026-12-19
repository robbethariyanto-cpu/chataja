#!/usr/bin/env bash
set -euo pipefail

EXPECTED_WBG_VERSION="0.2.100"

if ! command -v wasm-bindgen >/dev/null 2>&1; then
  echo "ERROR: wasm-bindgen CLI tidak ditemukan. Instal versi yang di-pin:" >&2
  echo "  cargo install wasm-bindgen-cli --version ${EXPECTED_WBG_VERSION} --locked" >&2
  exit 1
fi

ACTUAL_WBG_VERSION="$(wasm-bindgen --version | awk '{print $2}')"
if [[ "${ACTUAL_WBG_VERSION}" != "${EXPECTED_WBG_VERSION}" ]]; then
  echo "ERROR: Versi wasm-bindgen CLI (${ACTUAL_WBG_VERSION}) tidak cocok dengan Cargo.lock (${EXPECTED_WBG_VERSION})." >&2
  echo "Jalankan: cargo install wasm-bindgen-cli --version ${EXPECTED_WBG_VERSION} --locked" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
FRONTEND_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
WORKSPACE_ROOT="$(cd "${FRONTEND_DIR}/.." && pwd)"

RAW_STAGING="${TRUNK_STAGING_DIR:-${FRONTEND_DIR}/dist}"
# Windows Trunk passes verbatim path prefix `\\?\C:\...`
RAW_STAGING="${RAW_STAGING#\\\\?\\}"
if command -v cygpath >/dev/null 2>&1; then
  STAGING_DIR="$(cygpath -u "${RAW_STAGING}")"
else
  STAGING_DIR="${RAW_STAGING}"
fi

OUT_DIR="${STAGING_DIR}/workers/matrix_engine"
mkdir -p "${OUT_DIR}"

PROFILE="${TRUNK_PROFILE:-release}"
if [[ "${PROFILE}" == "release" ]]; then
  CARGO_PROFILE_ARGS=("--release")
  TARGET_SUBDIR="release"
else
  CARGO_PROFILE_ARGS=()
  TARGET_SUBDIR="debug"
fi

echo "[build-worker] Membangun matrix-engine (${PROFILE}) untuk wasm32-unknown-unknown..."
cargo build \
  --manifest-path "${WORKSPACE_ROOT}/Cargo.toml" \
  -p matrix-engine \
  --target wasm32-unknown-unknown \
  "${CARGO_PROFILE_ARGS[@]}"

WASM_INPUT="${WORKSPACE_ROOT}/target/wasm32-unknown-unknown/${TARGET_SUBDIR}/matrix_engine.wasm"
if [[ ! -f "${WASM_INPUT}" ]]; then
  echo "ERROR: File WASM worker tidak ditemukan di ${WASM_INPUT}" >&2
  exit 1
fi

echo "[build-worker] Menjalankan wasm-bindgen (${EXPECTED_WBG_VERSION})..."
wasm-bindgen \
  --target web \
  --no-typescript \
  --out-dir "${OUT_DIR}" \
  --out-name matrix_engine \
  "${WASM_INPUT}"

WASM_OUT="${OUT_DIR}/matrix_engine_bg.wasm"
if [[ "${PROFILE}" == "release" ]] && command -v wasm-opt >/dev/null 2>&1; then
  echo "[build-worker] Mengoptimalkan worker WASM dengan wasm-opt -Oz..."
  wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int \
  "${WASM_OUT}" -o "${WASM_OUT}.opt"
  mv "${WASM_OUT}.opt" "${WASM_OUT}"
fi

cat > "${OUT_DIR}/boot.js" <<'EOF'
import init from "./matrix_engine.js";

const pendingEvents = [];
let initialized = false;

self.onmessage = (evt) => {
  if (!initialized) {
    pendingEvents.push(evt);
  }
};

init()
  .then(() => {
    initialized = true;
    const rustHandler = self.onmessage;
    if (typeof rustHandler === "function") {
      for (const evt of pendingEvents.splice(0, pendingEvents.length)) {
        rustHandler(evt);
      }
    }
  })
  .catch((err) => {
    console.error("Gagal menginisialisasi Web Worker matrix-engine:", err);
    self.postMessage({
      json: JSON.stringify({
        id: null,
        event: "SYNC_STATUS",
        payload: {
          state: "stopped",
          retry_in_ms: null,
          message: "Gagal memuat modul E2EE Web Worker: " + String(err),
        },
      }),
    });
  });
EOF

RAW_BYTES=$(wc -c < "${WASM_OUT}" | tr -d ' ')
GZIP_BYTES=$(gzip -c "${WASM_OUT}" | wc -c | tr -d ' ')
echo "[build-worker] Selesai: ${WASM_OUT} (raw=${RAW_BYTES} bytes, gzip=${GZIP_BYTES} bytes)"
