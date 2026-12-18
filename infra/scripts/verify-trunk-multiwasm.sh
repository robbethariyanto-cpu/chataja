#!/usr/bin/env bash
# Build gate script to verify whether the local Trunk version cleanly supports
# multi-WASM (main UI bin + separate Web Worker bin) on wasm32-unknown-unknown.
# Safe to run anytime: works inside an isolated temp dir and cleans up on exit.
set -euo pipefail

echo "=== Trunk Multi-WASM Build Gate ==="

for cmd in rustc cargo trunk; do
  if ! command -v "${cmd}" >/dev/null 2>&1; then
    echo "ERROR: '${cmd}' not found in PATH." >&2
    exit 2
  fi
done

echo "rustc : $(rustc --version)"
echo "trunk : $(trunk --version)"
if command -v wasm-opt >/dev/null 2>&1; then
  echo "wasm-opt: $(wasm-opt --version)"
else
  echo "wasm-opt: not installed (recommended: binaryen)"
fi

if ! rustup target list --installed | grep -qx "wasm32-unknown-unknown"; then
  echo "ERROR: Rust target 'wasm32-unknown-unknown' is not installed." >&2
  echo "Run: rustup target add wasm32-unknown-unknown" >&2
  exit 2
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "${TMP_DIR}"
}
trap cleanup EXIT

mkdir -p "${TMP_DIR}/src/bin"

cat > "${TMP_DIR}/Cargo.toml" <<'EOF'
[package]
name = "trunk-multiwasm-gate"
version = "0.1.0"
edition = "2021"

[dependencies]
wasm-bindgen = "0.2"

[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
panic = "abort"
EOF

cat > "${TMP_DIR}/src/bin/ui_shell.rs" <<'EOF'
use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn main() {}
EOF

cat > "${TMP_DIR}/src/bin/crypto_worker.rs" <<'EOF'
use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn worker_main() {}
EOF

cat > "${TMP_DIR}/Trunk.toml" <<'EOF'
[build]
target = "index.html"
dist = "dist"
EOF

cat > "${TMP_DIR}/index.html" <<'EOF'
<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <title>Trunk Multi-WASM Gate</title>
    <link data-trunk rel="rust" data-bin="ui_shell" data-type="main" data-wasm-opt="z" />
    <link data-trunk rel="rust" data-bin="crypto_worker" data-type="worker" data-wasm-opt="z" />
  </head>
  <body></body>
</html>
EOF

echo "Running 'trunk build --release' in isolated gate project..."
if ! (cd "${TMP_DIR}" && trunk build --release); then
  echo ""
  echo "GATE RESULT: FAILED — Trunk could not build main + worker bins directly."
  echo "Fallback option A: Trunk builds ui_shell + pre_build/post_build hook builds worker via wasm-bindgen."
  echo "Fallback option B: Single WASM bundle with aggressive LTO/wasm-opt + JS lazy modules."
  exit 1
fi

WASM_COUNT="$(find "${TMP_DIR}/dist" -maxdepth 1 -name '*.wasm' | wc -l | tr -d ' ')"
echo ""
echo "=== Generated dist/ artifacts ==="
find "${TMP_DIR}/dist" -maxdepth 1 -type f -print0 | sort -z | while IFS= read -r -d '' f; do
  raw="$(du -h "${f}" | cut -f1)"
  gz="$(gzip -c "${f}" | wc -c | awk '{printf "%.1f KB", $1/1024}')"
  printf "  %-42s raw: %8s | gzip: %10s\n" "$(basename "${f}")" "${raw}" "${gz}"
done

if [[ "${WASM_COUNT}" -lt 2 ]]; then
  echo ""
  echo "GATE RESULT: FAILED — Expected >= 2 .wasm files in dist/, found ${WASM_COUNT}."
  exit 1
fi

echo ""
echo "=== Generated index.html ==="
cat "${TMP_DIR}/dist/index.html"
echo ""
echo "GATE RESULT: PASSED — Trunk produced ${WASM_COUNT} separate WASM bundles."
