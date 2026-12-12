#!/usr/bin/env bash
set -euo pipefail
unset CDPATH

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${ROOT_DIR}"

unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX

if [[ "${FULL_PRE_PUSH:-false}" != "true" && -n "${BASE_SHA:-}" && -n "${HEAD_SHA:-}" ]]; then
  [[ "$(git rev-parse HEAD)" == "$HEAD_SHA" ]] || exit 1
  if git diff --quiet --no-renames --no-ext-diff "${BASE_SHA}" "${HEAD_SHA}" -- . ':(exclude)*.md'; then
    echo "[pre-push] documentation-only change; skipping Rust gate"
    exit 0
  else
    diff_status=$?
    [[ "${diff_status}" == 1 ]] || exit "${diff_status}"
  fi
fi

bash scripts/ci/verify-tools.sh scan
bash scripts/ci/verify-tools.sh formal --require tla/ClientEpochRefresh --require tla/ClientShutdown --require lean/ReplyReissue
make rust rust-audit
echo "[pre-push] iris-client-rs gate passed"
