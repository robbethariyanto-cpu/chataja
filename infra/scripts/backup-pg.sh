#!/usr/bin/env bash
# Daily PostgreSQL + Synapse signing key backup with 7 daily + 4 weekly retention.
# Suggested crontab entry (runs daily at 03:15 UTC):
#   15 3 * * * /path/to/repo/infra/scripts/backup-pg.sh >> /var/log/matrix-backup.log 2>&1
set -euo pipefail
umask 077

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INFRA_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
ENV_FILE="${INFRA_DIR}/.env"
COMPOSE_FILE="${INFRA_DIR}/docker-compose.yml"

if [[ -f "${ENV_FILE}" ]]; then
  set -a
  # shellcheck source=/dev/null
  source "${ENV_FILE}"
  set +a
fi

: "${POSTGRES_USER:?POSTGRES_USER is required}"
: "${POSTGRES_DB:?POSTGRES_DB is required}"
: "${MATRIX_SERVER_NAME:?MATRIX_SERVER_NAME is required}"

BACKUP_DIR="${BACKUP_DIR:-/var/backups/matrix-archive-chat}"
KEEP_DAILY="${BACKUP_KEEP_DAILY:-7}"
KEEP_WEEKLY="${BACKUP_KEEP_WEEKLY:-4}"

DAILY_DIR="${BACKUP_DIR}/daily"
WEEKLY_DIR="${BACKUP_DIR}/weekly"
KEYS_DIR="${BACKUP_DIR}/keys"
mkdir -p "${DAILY_DIR}" "${WEEKLY_DIR}" "${KEYS_DIR}"

TIMESTAMP="$(date -u +%Y%m%dT%H%M%SZ)"
DAY_OF_WEEK="$(date -u +%u)" # 7 = Sunday

DUMP_FILE="${DAILY_DIR}/synapse_${TIMESTAMP}.dump"
DUMP_TMP="${DUMP_FILE}.tmp"

echo "[$(date -u +%FT%TZ)] Starting PostgreSQL backup for database '${POSTGRES_DB}'..."

docker compose -f "${COMPOSE_FILE}" --env-file "${ENV_FILE}" exec -T postgres \
  pg_dump -U "${POSTGRES_USER}" -d "${POSTGRES_DB}" -Fc --no-owner --no-acl \
  > "${DUMP_TMP}"

if [[ ! -s "${DUMP_TMP}" ]]; then
  rm -f "${DUMP_TMP}"
  echo "[$(date -u +%FT%TZ)] ERROR: Backup file is empty; aborting." >&2
  exit 1
fi

mv "${DUMP_TMP}" "${DUMP_FILE}"
sha256sum "${DUMP_FILE}" > "${DUMP_FILE}.sha256"
echo "[$(date -u +%FT%TZ)] Daily dump saved: ${DUMP_FILE} ($(du -h "${DUMP_FILE}" | cut -f1))"

# Promote Sunday's backup (or create initial weekly snapshot if none exist)
if [[ "${DAY_OF_WEEK}" == "7" ]] || [[ -z "$(ls -A "${WEEKLY_DIR}"/*.dump 2>/dev/null || true)" ]]; then
  WEEKLY_FILE="${WEEKLY_DIR}/synapse_weekly_${TIMESTAMP}.dump"
  cp -p "${DUMP_FILE}" "${WEEKLY_FILE}"
  cp -p "${DUMP_FILE}.sha256" "${WEEKLY_FILE}.sha256"
  echo "[$(date -u +%FT%TZ)] Weekly snapshot saved: ${WEEKLY_FILE}"
fi

# Back up Synapse signing key (critical for server identity; keep outside public storage)
SIGNING_KEY="${INFRA_DIR}/synapse-data/${MATRIX_SERVER_NAME}.signing.key"
if [[ -f "${SIGNING_KEY}" ]]; then
  cp -p "${SIGNING_KEY}" "${KEYS_DIR}/${MATRIX_SERVER_NAME}.signing.key"
fi

# Enforce retention: keep newest KEEP_DAILY daily dumps and KEEP_WEEKLY weekly dumps
prune_old_files() {
  local dir="$1"
  local keep="$2"
  mapfile -t files < <(ls -1t "${dir}"/*.dump 2>/dev/null || true)
  if (( ${#files[@]} > keep )); then
    for (( i=keep; i<${#files[@]}; i++ )); do
      rm -f "${files[i]}" "${files[i]}.sha256"
      echo "[$(date -u +%FT%TZ)] Pruned old backup: ${files[i]}"
    done
  fi
}

prune_old_files "${DAILY_DIR}" "${KEEP_DAILY}"
prune_old_files "${WEEKLY_DIR}" "${KEEP_WEEKLY}"

echo "[$(date -u +%FT%TZ)] Backup finished cleanly (keep ${KEEP_DAILY} daily, ${KEEP_WEEKLY} weekly)."
echo "Reminder: Back up ${INFRA_DIR}/synapse-data/media_store separately (e.g. rsync/restic)."
