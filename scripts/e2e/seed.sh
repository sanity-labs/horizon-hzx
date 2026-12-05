#!/usr/bin/env bash
set -euo pipefail

# Headlessly seed fresh throwaway users, spaces, PATs, and a space access key
# against a local dev Horizon instance and emit `export HZX_E2E_*` lines on stdout.
# Usage: eval "$(./scripts/e2e/seed.sh)"

ORIGIN="${HZX_E2E_ORIGIN:-http://localhost:8240}"
SUFFIX="$(openssl rand -hex 4)"
TMPDIR_SEED="$(mktemp -d)"
trap 'rm -rf "$TMPDIR_SEED"' EXIT

ALICE_EMAIL="hzx-alice-${SUFFIX}@local.test"
BOB_EMAIL="hzx-bob-${SUFFIX}@local.test"

curl -fsS -c "$TMPDIR_SEED/alice.cookies" -X POST \
  -d "email=${ALICE_EMAIL}&display_name=Alice+E2E" \
  "$ORIGIN/auth/create" -o /dev/null

curl -fsS -c "$TMPDIR_SEED/bob.cookies" -X POST \
  -d "email=${BOB_EMAIL}&display_name=Bob+E2E" \
  "$ORIGIN/auth/create" -o /dev/null

SHARED_SPACE_NAME="E2E Shared ${SUFFIX}"
ALICE_PRIVATE_NAME="E2E Alice Private ${SUFFIX}"
BOB_PRIVATE_NAME="E2E Bob Private ${SUFFIX}"

SHARED_SPACE_ID=$(curl -fsS -b "$TMPDIR_SEED/alice.cookies" -X POST \
  -H "Content-Type: application/json" \
  -d "{\"name\":\"${SHARED_SPACE_NAME}\"}" \
  "$ORIGIN/api/spaces" | jq -r '.space_id')

ALICE_PRIVATE_ID=$(curl -fsS -b "$TMPDIR_SEED/alice.cookies" -X POST \
  -H "Content-Type: application/json" \
  -d "{\"name\":\"${ALICE_PRIVATE_NAME}\"}" \
  "$ORIGIN/api/spaces" | jq -r '.space_id')

BOB_PRIVATE_ID=$(curl -fsS -b "$TMPDIR_SEED/bob.cookies" -X POST \
  -H "Content-Type: application/json" \
  -d "{\"name\":\"${BOB_PRIVATE_NAME}\"}" \
  "$ORIGIN/api/spaces" | jq -r '.space_id')

curl -fsS -b "$TMPDIR_SEED/alice.cookies" -X POST \
  -H "Content-Type: application/json" \
  -d "{\"user_email\":\"${BOB_EMAIL}\",\"role\":\"member\"}" \
  "$ORIGIN/api/spaces/${SHARED_SPACE_ID}/members" >/dev/null

ALICE_PAT=$(curl -fsS -b "$TMPDIR_SEED/alice.cookies" -X POST \
  -H "Content-Type: application/json" \
  -d '{"name":"hzx-e2e-alice"}' \
  "$ORIGIN/api/user/tokens" | jq -r '.token')

BOB_PAT=$(curl -fsS -b "$TMPDIR_SEED/bob.cookies" -X POST \
  -H "Content-Type: application/json" \
  -d '{"name":"hzx-e2e-bob"}' \
  "$ORIGIN/api/user/tokens" | jq -r '.token')

SPACE_KEY=$(curl -fsS -b "$TMPDIR_SEED/alice.cookies" -X POST \
  -H "Content-Type: application/json" \
  -d '{"name":"hzx-e2e-space-key","level":"write"}' \
  "$ORIGIN/api/spaces/${SHARED_SPACE_ID}/access-keys" | jq -r '.token // .key // .secret')

printf 'export HZX_E2E_ORIGIN=%q\n' "$ORIGIN"
printf 'export HZX_E2E_ALICE_PAT=%q\n' "$ALICE_PAT"
printf 'export HZX_E2E_BOB_PAT=%q\n' "$BOB_PAT"
printf 'export HZX_E2E_SPACE_KEY=%q\n' "$SPACE_KEY"
printf 'export HZX_E2E_SHARED_SPACE=%q\n' "$SHARED_SPACE_ID"
printf 'export HZX_E2E_SHARED_SPACE_NAME=%q\n' "$SHARED_SPACE_NAME"
printf 'export HZX_E2E_ALICE_PRIVATE_SPACE=%q\n' "$ALICE_PRIVATE_ID"
printf 'export HZX_E2E_BOB_PRIVATE_SPACE=%q\n' "$BOB_PRIVATE_ID"
