#!/usr/bin/env bash
# CI: fails when a tracked file holds a name that must not appear in this public repository
# (third-party organizations and projects, a personal handle). Text files only; lockfiles
# are skipped (they hold only package names and hashes).
#   scripts/check-names.sh
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

# Spelled in pieces so this file never holds the names itself (it is also excluded below).
# Each is matched case-insensitively as a whole word.
names=(
  "g""ol"
  "site""-b2c"
  "bff""-flight"
  "g2""s"
  "gol""hub"
  "voe""gol"
  "smi""les"
  "prevent""senior"
  "prevent""\\s+senior"
  "phc""ferreira"
  "github\\.com""-gol"
)
pattern="\\b($(IFS='|'; printf '%s' "${names[*]}"))\\b"

status=0
git grep -I -n -i -P -e "$pattern" -- . \
  ':(exclude)scripts/check-names.sh' \
  ':(exclude,glob)**/Cargo.lock' \
  ':(exclude,glob)**/pnpm-lock.yaml' \
  ':(exclude,glob)**/package-lock.json' \
  || status=$?

case "$status" in
  0)
    echo "::error title=check-names::the lines above hold a name that must not be in this repository"
    exit 1
    ;;
  1)
    echo "check-names: no listed name in tracked files"
    ;;
  *)
    echo "check-names: git grep failed ($status); does this git support -P (PCRE)?" >&2
    exit "$status"
    ;;
esac
