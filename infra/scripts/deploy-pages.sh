#!/usr/bin/env bash
# Build Rust/WASM frontend with Trunk + wasm-opt and deploy to Cloudflare Pages.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INFRA_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${INFRA_DIR}/.." && pwd)"
FRONTEND_DIR="${REPO_ROOT}/frontend"
DIST_DIR="${FRONTEND_DIR}/dist"
ENV_FILE="${INFRA_DIR}/.env"

if [[ -f "${ENV_FILE}" ]]; then
  set -a
  # shellcheck source=/dev/null
  source "${ENV_FILE}"
  set +a
fi

CF_PAGES_PROJECT="${CF_PAGES_PROJECT:-matrix-archive-chat}"
CF_PAGES_BRANCH="${CF_PAGES_BRANCH:-main}"

for cmd in cargo trunk; do
  if ! command -v "${cmd}" >/dev/null 2>&1; then
    echo "Error: '${cmd}' is not installed. See docs/SETUP_VPS.md for build prerequisites." >&2
    exit 1
  fi
done

echo "Building Leptos WASM frontend (release profile, opt-level=z, lto=true)..."
(cd "${FRONTEND_DIR}" && trunk build --release)

if command -v wasm-opt >/dev/null 2>&1; then
  for wasm in "${DIST_DIR}"/*.wasm; do
    [[ -f "${wasm}" ]] || continue
    echo "Running wasm-opt -Oz on $(basename "${wasm}")..."
    wasm-opt -Oz --strip-debug "${wasm}" -o "${wasm}.opt"
    mv "${wasm}.opt" "${wasm}"
  done
else
  echo "Warning: wasm-opt (binaryen) not found; skipping extra WASM size optimization."
fi

echo "Bundle sizes (compressed gzip estimate):"
find "${DIST_DIR}" -maxdepth 1 \( -name '*.wasm' -o -name '*.js' -o -name '*.css' \) -print0 | while IFS= read -r -d '' f; do
  raw="$(du -h "${f}" | cut -f1)"
  gz="$(gzip -c "${f}" | wc -c | awk '{printf "%.1f KB", $1/1024}')"
  printf "  %-40s raw: %8s | gzip: %10s\n" "$(basename "${f}")" "${raw}" "${gz}"
done

if [[ "${1:-}" == "--build-only" ]]; then
  echo "Build-only mode complete. Output: ${DIST_DIR}"
  exit 0
fi

if ! command -v wrangler >/dev/null 2>&1; then
  echo "Error: 'wrangler' CLI not found. Install with 'npm i -g wrangler' or run with --build-only." >&2
  exit 1
fi

echo "Deploying ${DIST_DIR} to Cloudflare Pages project '${CF_PAGES_PROJECT}' (branch: ${CF_PAGES_BRANCH})..."
wrangler pages deploy "${DIST_DIR}" \
  --project-name "${CF_PAGES_PROJECT}" \
  --branch "${CF_PAGES_BRANCH}"

echo "Cloudflare Pages deployment complete."
