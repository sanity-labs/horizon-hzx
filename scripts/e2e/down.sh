#!/usr/bin/env bash
set -euo pipefail

HORIZON_DIR="${HORIZON_DIR:-/tmp/persona}"
PROJECT_NAME="${COMPOSE_PROJECT_NAME:-hzx-horizon}"
OVERLAY_FILE="${HORIZON_OVERLAY:-/tmp/persona-hzx-overlay.yml}"

if [[ ! -d "$HORIZON_DIR" ]]; then
  echo "Horizon directory $HORIZON_DIR does not exist; nothing to tear down."
  exit 0
fi

cd "$HORIZON_DIR"
docker compose -p "$PROJECT_NAME" \
  -f docker-compose.yml \
  -f docker-compose.ci-smoke.yml \
  -f "$OVERLAY_FILE" \
  down "$@"
