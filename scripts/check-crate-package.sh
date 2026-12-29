#!/usr/bin/env bash
# The crate published to crates.io must hold every tracked file the build reads.
# An `exclude` pattern without a leading slash matches at any depth: "docs/"
# also left out src/storage/docs/, which only `cargo publish` noticed.
set -euo pipefail
export LC_ALL=C # one order for sort and comm
cd "$(dirname "$0")/.."

packaged="$(cargo package --list --allow-dirty)"
# Not inside the process substitution below: its failure would go unnoticed
# there, and an empty list has nothing missing.
tracked="$(git ls-files -- src templates README.md Cargo.lock)"
if [ -z "$tracked" ]; then
  echo "error: git lists no source file here; nothing was checked." >&2
  exit 1
fi
missing="$(comm -23 \
  <(printf '%s\n' "$tracked" | sort) \
  <(printf '%s\n' "$packaged" | tr '\\' '/' | sort))"

if [ -n "$missing" ]; then
  echo "error: Cargo.toml excludes files the crate needs:" >&2
  printf '%s\n' "$missing" >&2
  exit 1
fi
echo "OK: the crate package holds every source file."
