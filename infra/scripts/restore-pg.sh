#!/usr/bin/env bash
# Restore PostgreSQL database from a backup dump created by backup-pg.sh.
# Usage:
#   ./infra/scripts/restore-pg.sh /var/backups/matrix-archive-chat/daily/synapse_YYYYMMDDTHHMMSSZ.dump --yes
set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <path-to-dump-file> [--yes]" >&2
  exit 1
fi

DUMP_FILE="$1"
AUTO_CONFIRM="${2:-}"

if [[ ! -f "${DUMP_FILE}" ]]; then
  echo "Error: Dump file not found: ${DUMP_FILE}" >&2
  exit 1
fi

if [[ -f "${DUMP_FILE}.sha256" ]]; then
  echo "Verifying SHA-256 checksum..."
  sha256sum -c "${DUMP_FILE}.sha256"
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INFRA_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
ENV_FILE="${INFRA_DIR}/.env"
COMPOSE_FILE="${INFRA_DIR}/docker-compose.yml"

set -a
# shellcheck source=/dev/null
source "${ENV_FILE}"
set +a

: "${POSTGRES_USER:?POSTGRES_USER is required}"
: "${POSTGRES_DB:?POSTGRES_DB is required}"

if [[ "${AUTO_CONFIRM}" != "--yes" ]]; then
  echo "WARNING: This will REPLACE database '${POSTGRES_DB}' using '${DUMP_FILE}'."
  read -r -p "Type 'RESTORE' to continue: " confirm
  if [[ "${confirm}" != "RESTORE" ]]; then
    echo "Restore cancelled."
    exit 0
  fi
fi

echo "[$(date -u +%FT%TZ)] Stopping Synapse..."
docker compose -f "${COMPOSE_FILE}" --env-file "${ENV_FILE}" stop synapse

echo "[$(date -u +%FT%TZ)] Recreating database '${POSTGRES_DB}' (UTF8 + C collation)..."
docker compose -f "${COMPOSE_FILE}" --env-file "${ENV_FILE}" exec -T postgres \
  psql -U "${POSTGRES_USER}" -d postgres -v ON_ERROR_STOP=1 <<SQL
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '${POSTGRES_DB}' AND pid <> pg_backend_pid();
DROP DATABASE IF EXISTS "${POSTGRES_DB}";
CREATE DATABASE "${POSTGRES_DB}" WITH ENCODING 'UTF8' LC_COLLATE 'C' LC_CTYPE 'C' TEMPLATE template0;
SQL

echo "[$(date -u +%FT%TZ)] Restoring dump..."
docker compose -f "${COMPOSE_FILE}" --env-file "${ENV_FILE}" exec -T postgres \
  pg_restore -U "${POSTGRES_USER}" -d "${POSTGRES_DB}" --no-owner --no-acl -v \
  < "${DUMP_FILE}"

echo "[$(date -u +%FT%TZ)] Starting Synapse..."
docker compose -f "${COMPOSE_FILE}" --env-file "${ENV_FILE}" start synapse

echo "[$(date -u +%FT%TZ)] Waiting for Synapse health check..."
for _ in $(seq 1 24); do
  if docker compose -f "${COMPOSE_FILE}" --env-file "${ENV_FILE}" exec -T synapse \
    curl -fsS http://localhost:8008/health >/dev/null 2>&1; then
    echo "[$(date -u +%FT%TZ)] Restore succeeded and Synapse is healthy."
    exit 0
  fi
  sleep 5
done

echo "[$(date -u +%FT%TZ)] ERROR: Synapse did not become healthy within 120s. Check: docker compose logs synapse" >&2
exit 1
