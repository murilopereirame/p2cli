#!/usr/bin/env bash
# Check out p2f-lib (git submodule) and its own sources (mbedTLS, cJSON).
set -euo pipefail
cd "$(dirname "$0")/.."
git submodule update --init p2f-lib
p2f-lib/scripts/fetch_deps.sh
