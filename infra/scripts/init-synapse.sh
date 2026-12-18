#!/usr/bin/env bash
# Bootstrap Synapse configuration & signing key from backend/homeserver.yaml.tmpl
set -euo pipefail
umask 077

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INFRA_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${INFRA_DIR}/.." && pwd)"

ENV_FILE="${INFRA_DIR}/.env"
TMPL_FILE="${REPO_ROOT}/backend/homeserver.yaml.tmpl"
LOG_CONFIG_SRC="${REPO_ROOT}/backend/log.config"
DATA_DIR="${INFRA_DIR}/synapse-data"

if [[ ! -f "${ENV_FILE}" ]]; then
  echo "Error: ${ENV_FILE} not found. Copy infra/.env.example to infra/.env and fill your domain/values first." >&2
  exit 1
fi

set -a
# shellcheck source=/dev/null
source "${ENV_FILE}"
set +a

: "${MATRIX_SERVER_NAME:?MATRIX_SERVER_NAME is required in infra/.env}"
: "${MATRIX_DOMAIN:?MATRIX_DOMAIN is required in infra/.env}"
: "${FRONTEND_ORIGIN:?FRONTEND_ORIGIN is required in infra/.env}"
: "${POSTGRES_USER:?POSTGRES_USER is required in infra/.env}"
: "${POSTGRES_PASSWORD:?POSTGRES_PASSWORD is required in infra/.env}"
: "${POSTGRES_DB:?POSTGRES_DB is required in infra/.env}"
: "${SYNAPSE_IMAGE_TAG:=v1.121.0}"
: "${FEDERATION_WHITELIST:=[]}"

if [[ "${POSTGRES_PASSWORD}" == CHANGE_ME* ]]; then
  echo "Error: Replace CHANGE_ME placeholders in infra/.env (POSTGRES_PASSWORD) before initializing." >&2
  exit 1
fi

generate_secret() {
  if command -v openssl >/dev/null 2>&1; then
    openssl rand -hex 32
  else
    python3 -c 'import secrets; print(secrets.token_hex(32))'
  fi
}

if [[ "${SYNAPSE_REGISTRATION_SECRET:-CHANGE_ME}" == CHANGE_ME* ]]; then
  SYNAPSE_REGISTRATION_SECRET="$(generate_secret)"
  echo "Generated ephemeral SYNAPSE_REGISTRATION_SECRET (save it in infra/.env if you need CLI backups)."
fi
if [[ "${SYNAPSE_MACAROON_SECRET:-CHANGE_ME}" == CHANGE_ME* ]]; then
  SYNAPSE_MACAROON_SECRET="$(generate_secret)"
fi
if [[ "${SYNAPSE_FORM_SECRET:-CHANGE_ME}" == CHANGE_ME* ]]; then
  SYNAPSE_FORM_SECRET="$(generate_secret)"
fi

mkdir -p "${DATA_DIR}/media_store"
cp "${LOG_CONFIG_SRC}" "${DATA_DIR}/log.config"

if [[ -f "${DATA_DIR}/homeserver.yaml" ]]; then
  echo "Notice: ${DATA_DIR}/homeserver.yaml already exists; refusing to overwrite."
  echo "Delete it manually only if you intend to regenerate configuration."
else
  # Safe placeholder substitution via Python (no shell eval injection).
  export MATRIX_SERVER_NAME MATRIX_DOMAIN FRONTEND_ORIGIN
  export POSTGRES_USER POSTGRES_PASSWORD POSTGRES_DB
  export SYNAPSE_REGISTRATION_SECRET SYNAPSE_MACAROON_SECRET SYNAPSE_FORM_SECRET
  export FEDERATION_WHITELIST

  python3 - "${TMPL_FILE}" "${DATA_DIR}/homeserver.yaml" <<'PY'
import os, sys, re
src, dst = sys.argv[1], sys.argv[2]
with open(src, "r", encoding="utf-8") as f:
    text = f.read()
allowed = {
    "MATRIX_SERVER_NAME",
    "MATRIX_DOMAIN",
    "FRONTEND_ORIGIN",
    "POSTGRES_USER",
    "POSTGRES_PASSWORD",
    "POSTGRES_DB",
    "SYNAPSE_REGISTRATION_SECRET",
    "SYNAPSE_MACAROON_SECRET",
    "SYNAPSE_FORM_SECRET",
    "FEDERATION_WHITELIST",
}
def replace(match):
    key = match.group(1)
    if key not in allowed:
        return match.group(0)
    return os.environ[key]
rendered = re.sub(r"\$\{([A-Z0-9_]+)\}", replace, text)
with open(dst, "w", encoding="utf-8") as f:
    f.write(rendered)
PY
  echo "Rendered ${DATA_DIR}/homeserver.yaml"
fi

# Generate signing key if absent
SIGNING_KEY="${DATA_DIR}/${MATRIX_SERVER_NAME}.signing.key"
if [[ ! -f "${SIGNING_KEY}" ]]; then
  echo "Generating Synapse signing key via Docker..."
  docker run --rm \
    -v "${DATA_DIR}:/data" \
    -e SYNAPSE_CONFIG_PATH=/data/homeserver.yaml \
    "matrixdotorg/synapse:${SYNAPSE_IMAGE_TAG}" \
    generate --generate-keys
fi

# Synapse container runs as UID/GID 991 by default
if [[ "$(id -u)" -eq 0 ]]; then
  chown -R 991:991 "${DATA_DIR}"
else
  echo "Note: Run 'sudo chown -R 991:991 ${DATA_DIR}' if Synapse reports permission errors."
fi

echo "Synapse initialization complete."
echo "Next step: cd infra && docker compose up -d"
