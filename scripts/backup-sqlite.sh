#!/usr/bin/env bash
# Hot-backup script for the Observatory SQLite WAL database on the droplet.
#
# Uses SQLite's online `.backup` API (safe while `we_hodl_btc` is running in WAL
# mode — never `cp` a live WAL database), compresses with zstd (or gzip fallback),
# retains 7 daily + 4 weekly (Sunday) snapshots, and optionally rsyncs to offsite
# home storage over WireGuard.
#
# Example droplet systemd setup:
#   /etc/systemd/system/wehodlbtc-backup.service:
#     [Unit]
#     Description=Hot backup of Observatory SQLite database
#     [Service]
#     Type=oneshot
#     User=wehodlbtc
#     Environment=DB_PATH=/opt/wehodlbtc/data/bitcoin_stats.db
#     Environment=BACKUP_DIR=/opt/wehodlbtc/backups
#     # Tip: set KEEP_DAILY=2 KEEP_WEEKLY=1 on small droplet disks if syncing offsite.
#     # Optional offsite sync over WireGuard:
#     # Environment=BACKUP_RSYNC_DEST=user@home-wg-ip:/path/to/wehodlbtc-backups/
#     ExecStart=/opt/wehodlbtc/app/scripts/backup-sqlite.sh
#
#   /etc/systemd/system/wehodlbtc-backup.timer:
#     [Unit]
#     Description=Daily Observatory SQLite backup
#     [Timer]
#     # 04:30 UTC avoids overlapping DigitalOcean's 00:00-04:00 UTC snapshot window.
#     OnCalendar=*-*-* 04:30:00 UTC
#     Persistent=true
#     [Install]
#     WantedBy=timers.target

set -euo pipefail

DB_PATH="${DB_PATH:-/opt/wehodlbtc/data/bitcoin_stats.db}"
BACKUP_DIR="${BACKUP_DIR:-/opt/wehodlbtc/backups}"
KEEP_DAILY="${KEEP_DAILY:-7}"
KEEP_WEEKLY="${KEEP_WEEKLY:-4}"
BACKUP_RSYNC_DEST="${BACKUP_RSYNC_DEST:-}"
HEALTHCHECK_PING_URL="${HEALTHCHECK_PING_URL:-}"

log() { echo "[$(date -u +%Y-%m-%dT%H:%M:%SZ)] $*"; }
die() { echo "[$(date -u +%Y-%m-%dT%H:%M:%SZ)] ERROR: $*" >&2; exit 1; }

command -v sqlite3 >/dev/null 2>&1 || die "sqlite3 is required"
[ -f "${DB_PATH}" ] || die "database not found at ${DB_PATH}"

mkdir -p "${BACKUP_DIR}/daily" "${BACKUP_DIR}/weekly"

STAMP="$(date -u +%Y-%m-%d)"
DOW="$(date -u +%u)" # 7 = Sunday
TMP_DB="$(mktemp "${BACKUP_DIR}/.backup-${STAMP}.XXXXXX.db")"
trap 'rm -f "${TMP_DB}"' EXIT

run_low_prio() {
    if command -v ionice >/dev/null 2>&1; then
        ionice -c 3 nice -n 19 "$@"
    else
        nice -n 19 "$@"
    fi
}

log "Starting online SQLite backup of ${DB_PATH}"
run_low_prio sqlite3 "${DB_PATH}" ".timeout 15000" ".backup '${TMP_DB}'"

if command -v zstd >/dev/null 2>&1; then
    OUT_FILE="${BACKUP_DIR}/daily/bitcoin_stats-${STAMP}.db.zst"
    run_low_prio zstd -T1 -3 --rm -f "${TMP_DB}" -o "${OUT_FILE}"
else
    OUT_FILE="${BACKUP_DIR}/daily/bitcoin_stats-${STAMP}.db.gz"
    run_low_prio gzip -f "${TMP_DB}"
    mv "${TMP_DB}.gz" "${OUT_FILE}"
fi
log "Created ${OUT_FILE} ($(du -h "${OUT_FILE}" | cut -f1))"

if [ "${DOW}" = "7" ]; then
    WEEKLY_FILE="${BACKUP_DIR}/weekly/$(basename "${OUT_FILE}")"
    ln -f "${OUT_FILE}" "${WEEKLY_FILE}"
    log "Linked weekly snapshot ${WEEKLY_FILE}"
fi

# Prune old daily & weekly archives beyond retention count.
{ ls -1t "${BACKUP_DIR}/daily"/bitcoin_stats-*.db.* 2>/dev/null || true; } | tail -n +"$((KEEP_DAILY + 1))" | xargs -r rm -f
{ ls -1t "${BACKUP_DIR}/weekly"/bitcoin_stats-*.db.* 2>/dev/null || true; } | tail -n +"$((KEEP_WEEKLY + 1))" | xargs -r rm -f

if [ -n "${BACKUP_RSYNC_DEST}" ]; then
    log "Syncing backups to ${BACKUP_RSYNC_DEST}"
    rsync -az --delete "${BACKUP_DIR}/daily/" "${BACKUP_RSYNC_DEST%/}/daily/"
    rsync -az --delete "${BACKUP_DIR}/weekly/" "${BACKUP_RSYNC_DEST%/}/weekly/"
fi

if [ -n "${HEALTHCHECK_PING_URL}" ] && command -v curl >/dev/null 2>&1; then
    curl -fsS -m 10 "${HEALTHCHECK_PING_URL}" >/dev/null || log "Warning: healthcheck ping failed"
fi

log "Backup complete"
