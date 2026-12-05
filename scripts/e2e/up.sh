#!/usr/bin/env bash
set -euo pipefail

# Start a local Horizon Docker Compose stack in Mode A (inert model authority, zero API keys).
# Uses HORIZON_DIR (default: /tmp/persona) and PERSONA_REF (default: 73ff72b).

HORIZON_DIR="${HORIZON_DIR:-/tmp/persona}"
PERSONA_REF="${PERSONA_REF:-73ff72b}"
PROJECT_NAME="${COMPOSE_PROJECT_NAME:-hzx-horizon}"
OVERLAY_FILE="${HORIZON_OVERLAY:-/tmp/persona-hzx-overlay.yml}"
ORIGIN="${HZX_E2E_ORIGIN:-http://localhost:8240}"

if [[ "${HZX_E2E_REUSE:-0}" == "1" ]] && curl -fsS "$ORIGIN/api/health" >/dev/null 2>&1; then
  echo "Horizon is already healthy at $ORIGIN (HZX_E2E_REUSE=1)."
  exit 0
fi

if [[ ! -d "$HORIZON_DIR/.git" ]]; then
  if [[ -n "${HORIZON_REPO_URL:-}" ]]; then
    REPO_URL="$HORIZON_REPO_URL"
  elif [[ -n "${PERSONA_CLONE_TOKEN:-}" ]]; then
    REPO_URL="https://x-access-token:${PERSONA_CLONE_TOKEN}@github.com/sanity-labs/persona.git"
  else
    REPO_URL="https://github.com/sanity-labs/persona.git"
  fi
  git clone --branch main "$REPO_URL" "$HORIZON_DIR"
fi

cd "$HORIZON_DIR"
if ! git cat-file -e "${PERSONA_REF}^{commit}" 2>/dev/null; then
  git fetch origin "$PERSONA_REF"
fi
git checkout --detach "$PERSONA_REF"

cat > "$HORIZON_DIR/.env" <<EOF
COMPOSE_PROJECT_NAME=$PROJECT_NAME
PERSONA_INTERNAL_TOKEN=$(openssl rand -hex 32)
PERSONA_PUBLIC_ORIGIN=$ORIGIN
PERSONA_SHELL_DISPATCH=1
EOF

cat > "$OVERLAY_FILE" <<'EOF'
services:
  persona-bind-dirs-init:
    volumes: !override
      - persona_data:/persona-data
      - persona_config:/persona-config
  persona:
    volumes: !override
      - persona_data:/app/data
      - persona_config:/app/config
  persona-shell:
    volumes: !override
      - persona_data:/app/data
      - persona_config:/app/config
    environment:
      NODE_ENV: development
      DEV_LOGIN_ENABLED: "true"
      FULL_ACCESS_ENABLED: "true"
      BYOK_DISABLED: "true"
      PERSONA_LITELLM_MASTER_KEY: "inert-smoke-management-only"
      PERSONA_SECRET_KEY: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="

volumes:
  persona_data:
  persona_config:
EOF

docker compose -p "$PROJECT_NAME" \
  -f docker-compose.yml \
  -f docker-compose.ci-smoke.yml \
  -f "$OVERLAY_FILE" \
  build persona nuumaas

docker compose -p "$PROJECT_NAME" \
  -f docker-compose.yml \
  -f docker-compose.ci-smoke.yml \
  -f "$OVERLAY_FILE" \
  up -d --wait caddy persona-shell

curl -fsS "$ORIGIN/api/health" >/dev/null
echo "Horizon stack is up and healthy at $ORIGIN"
