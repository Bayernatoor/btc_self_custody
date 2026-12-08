#!/bin/bash
# Remote deploy script — runs on the droplet after CI has rsynced artifacts
# into /opt/wehodlbtc/staging/. Performs an atomic swap of the binary and
# site directory, restarts the service, and rolls back if the service fails
# to come up healthy.
#
# Invariants:
#   - Never modifies /opt/wehodlbtc/data/ (SQLite DBs)
#   - Never modifies /opt/wehodlbtc/.env (runtime config)
#   - Leaves systemd, nginx, wireguard alone
#   - On failure, restores the previous binary and site dir if they exist

set -euo pipefail

APP_DIR="/opt/wehodlbtc/app"
STAGING_DIR="/opt/wehodlbtc/staging"
BIN_PATH="${APP_DIR}/target/release/we_hodl_btc"
SITE_PATH="${APP_DIR}/target/site"
FAQS_PATH="${APP_DIR}/src/faqs"
TOOLS_PATH="${APP_DIR}/tools"

log() { echo "==> $*"; }
die() { echo "!! $*" >&2; exit 1; }

[ -f "${STAGING_DIR}/we_hodl_btc" ] || die "staging binary missing at ${STAGING_DIR}/we_hodl_btc"
[ -d "${STAGING_DIR}/site" ] || die "staging site dir missing at ${STAGING_DIR}/site"

log "Preparing target directory"
mkdir -p "${APP_DIR}/target/release" "${APP_DIR}/src"

log "Backing up current running artifacts"
if [ -f "${BIN_PATH}" ]; then
    mv "${BIN_PATH}" "${BIN_PATH}.prev"
fi
if [ -d "${SITE_PATH}" ]; then
    rm -rf "${SITE_PATH}.prev"
    mv "${SITE_PATH}" "${SITE_PATH}.prev"
fi
if [ -d "${STAGING_DIR}/faqs" ] && [ -d "${FAQS_PATH}" ]; then
    rm -rf "${FAQS_PATH}.prev"
    mv "${FAQS_PATH}" "${FAQS_PATH}.prev"
fi

log "Installing new artifacts"
mv "${STAGING_DIR}/we_hodl_btc" "${BIN_PATH}"
mv "${STAGING_DIR}/site" "${SITE_PATH}"
if [ -d "${STAGING_DIR}/faqs" ]; then
    mv "${STAGING_DIR}/faqs" "${FAQS_PATH}"
fi
chmod +x "${BIN_PATH}"

# One-shot maintenance utilities (rebuild_daily_blocks, backfill_missing_heights).
# Not part of the served release: no .prev copy and no rollback, because they
# only read the DB and rewrite derived tables, so an older app with a newer tool
# is harmless. Guarded on existence so this script still works against an
# artifact built before CI started shipping them.
if [ -d "${STAGING_DIR}/tools" ]; then
    log "Installing maintenance utilities"
    mkdir -p "${TOOLS_PATH}"
    for tool in "${STAGING_DIR}"/tools/*; do
        [ -f "$tool" ] || continue
        install -m 755 "$tool" "${TOOLS_PATH}/$(basename "$tool")"
    done
    rm -rf "${STAGING_DIR}/tools"
    ls -la "${TOOLS_PATH}"
fi

log "Restarting service"
sudo systemctl restart wehodlbtc

# Give systemd a moment to surface an immediate-startup crash
# (port-bind failure, config error) before we inspect state.
sleep 5

rollback() {
    log "$1 — rolling back"
    rm -f "${BIN_PATH}"
    rm -rf "${SITE_PATH}"
    [ -f "${BIN_PATH}.prev" ] && mv "${BIN_PATH}.prev" "${BIN_PATH}"
    [ -d "${SITE_PATH}.prev" ] && mv "${SITE_PATH}.prev" "${SITE_PATH}"
    if [ -d "${FAQS_PATH}.prev" ]; then
        rm -rf "${FAQS_PATH}"
        mv "${FAQS_PATH}.prev" "${FAQS_PATH}"
    fi
    sudo systemctl restart wehodlbtc
    die "rolled back to previous release; check: sudo journalctl -u wehodlbtc -n 50"
}

if ! sudo systemctl is-active wehodlbtc >/dev/null 2>&1; then
    rollback "Service failed to start"
fi

# HTTP health check with bounded retry. Server startup is not instant:
# RPC client init, ZMQ subscribe, mempool seed, and forward-ingestion
# catch-up all run before /  serves. A single shot gambled against
# variable startup time; previous deploys flagged a failure when the
# binary was simply still warming up. Poll up to ~60s before giving up.
#
# Sixty rather than thirty because a release that adds a column also
# repopulates it: the script-type value migration rebuilds every
# daily_blocks row before the listener binds, 5.7s on a desktop and
# several times that on two vCPUs. It runs once per migrating release,
# but a rollback triggered by a slow first boot reads as a broken deploy.
# Costs nothing on a healthy deploy, which passes on the first attempt.
if command -v curl >/dev/null 2>&1; then
    HEALTHY=0
    for attempt in $(seq 1 30); do
        if curl -fsS -o /dev/null -m 5 http://127.0.0.1:8000/ \
            && curl -fsS -o /dev/null -m 5 http://127.0.0.1:8000/api/stats/health; then
            HEALTHY=1
            log "Health check (/ and /api/stats/health) passed on attempt ${attempt}"
            break
        fi
        sleep 2
    done
    [ "${HEALTHY}" = "1" ] || rollback "HTTP health check failed after retries"
fi

# Retain .prev artifacts until the next deploy overwrites them so a post-deploy
# E2E failure or regression still has a 1-command rollback on the droplet.
log "Cleaning up staging directory (keeping .prev for rollback)"
rm -rf "${STAGING_DIR}"

log "Deploy successful"
