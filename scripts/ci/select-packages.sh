# shellcheck shell=bash

select_rust_scope() {
  if git diff --quiet --no-ext-diff --no-renames "$1" "$2" -- . \
    ':(exclude,glob)[R]EADME.md' ':(exclude,glob)[C]HANGELOG.md' \
    ':(exclude,glob)[A]GENTS.md' ':(exclude,glob)[L]ICENSE' ':(exclude,glob)docs/**/*.md'; then
    printf 'none\n'
  else
    [[ $? == 1 ]] || return 1
    printf 'all\n'
  fi
}
