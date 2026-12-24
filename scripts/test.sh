#!/usr/bin/env bash
# Run the CI checks in an Ubuntu container: scripts/test.sh [lint|test|deny]...
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
uid="$(id -u)"
[[ "$uid" != 0 ]] || uid=1000
image="antara-test:$uid"

docker build --quiet --build-arg "UID=$uid" -t "$image" -f "$root/docker/test.Dockerfile" "$root" >/dev/null
exec docker run --rm --init \
  -v "$root:/src:ro" \
  -v "antara-test-cache-$uid:/cache" \
  "$image" "$@"
