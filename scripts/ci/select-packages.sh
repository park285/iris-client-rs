#!/usr/bin/env bash

select_rust_scope() {
  local base="$1" head="$2" path
  local changed=()
  mapfile -d '' -t changed < <(git diff --no-ext-diff --no-renames --name-only -z "$base" "$head" --) || return
  wait "$!" || return
  for path in "${changed[@]}"; do
    case "$path" in
      README.md | CHANGELOG.md | AGENTS.md | LICENSE | docs/*.md) continue ;;
    esac
    printf 'all\n'
    return
  done
  printf 'none\n'
}
