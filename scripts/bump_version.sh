#!/usr/bin/env bash
# Bump the version in Cargo.toml and Cargo.lock.
#   scripts/bump_version.sh patch|minor|major|X.Y.Z
# Prints the new version.
set -euo pipefail
cd "$(dirname "$0")/.."

cur=$(sed -n 's/^version = "\([0-9]*\.[0-9]*\.[0-9]*\)"$/\1/p' Cargo.toml | head -1)
[ -n "$cur" ] || { echo "no version in Cargo.toml" >&2; exit 1; }
IFS=. read -r major minor patch <<<"$cur"

case "${1:-}" in
  patch) new=$major.$minor.$((patch + 1)) ;;
  minor) new=$major.$((minor + 1)).0 ;;
  major) new=$((major + 1)).0.0 ;;
  *)
    [[ "${1:-}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "usage: $0 patch|minor|major|X.Y.Z" >&2; exit 2; }
    new=$1
    ;;
esac
[ "$new" != "$cur" ] || { echo "already $cur" >&2; exit 1; }

# The first version line in Cargo.toml, and the one after our name in the lock.
awk -v new="$new" '!done && /^version = / { $0 = "version = \"" new "\""; done = 1 } 1' Cargo.toml > Cargo.toml.new
awk -v new="$new" 'ours && /^version = / { $0 = "version = \"" new "\"" } { ours = ($0 == "name = \"p2cli\"") } 1' Cargo.lock > Cargo.lock.new
mv Cargo.toml.new Cargo.toml
mv Cargo.lock.new Cargo.lock
echo "$new"
