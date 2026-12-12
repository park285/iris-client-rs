#!/usr/bin/env bash
set -euo pipefail
unset CDPATH

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${ROOT_DIR}"

unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX

if [[ "${FULL_PRE_PUSH:-false}" != "true" && -n "${BASE_SHA:-}" && -n "${HEAD_SHA:-}" ]]; then
  base_commit="$(git rev-parse --verify --end-of-options "${BASE_SHA}^{commit}")"
  head_commit="$(git rev-parse --verify --end-of-options "${HEAD_SHA}^{commit}")"
  checkout_commit="$(git rev-parse --verify --end-of-options 'HEAD^{commit}')"
  if [[ "$head_commit" != "$checkout_commit" ]]; then
    echo '[pre-push] HEAD_SHA must resolve to the checkout HEAD' >&2
    exit 1
  fi
  source scripts/ci/select-packages.sh
  checkout_status="$(git status --porcelain --untracked-files=normal)"
  scope=all
  if [[ -z "$checkout_status" ]]; then
    scope="$(select_rust_scope "$base_commit" "$head_commit")"
  fi
  if [[ "$scope" == none ]]; then
    echo "[pre-push] documentation-only change; skipping Rust gate"
    exit 0
  fi
fi

bash scripts/ci/verify-tools.sh scan
bash scripts/ci/verify-tools.sh formal --require tla/ClientEpochRefresh --require tla/ClientShutdown --require lean/ReplyReissue
make rust
make rust-audit
echo "[pre-push] iris-client-rs gate passed"
