#!/usr/bin/env bash
# Build a Debian package for amd64 in an Ubuntu container, and test that it installs:
#
#   scripts/deb.sh [<output-directory>]        (default: target/deb)
#
# Needs only git and Docker. It is built on the oldest Ubuntu that it should run on, because a
# program needs at least the C library that it was built with.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${1:-$root/target/deb}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
releases=(22.04 24.04 26.04) # the first one builds

# The commit time makes later builds of main count as newer.
base="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n1)"
time="$(git -C "$root" show -s --format=%ct HEAD)"
version="$base+git$(date -u -d "@$time" +%Y%m%d.%H%M%S).$(git -C "$root" rev-parse --short=10 HEAD)"
[[ -z "$(git -C "$root" status --porcelain)" ]] || version+=".dirty"

docker run --rm --init --platform linux/amd64 \
  -e VERSION="$version" -e SOURCE_DATE_EPOCH="$time" -e OWNER="$(id -u):$(id -g)" \
  -v "$root:/src:ro" -v "$out:/out" \
  "ubuntu:${releases[0]}" bash /src/docker/deb.sh

deb="antara_${version}_amd64.deb"
for release in "${releases[@]}"; do
  echo "Installing on Ubuntu $release"
  docker run --rm --init --platform linux/amd64 -v "$out/$deb:/tmp/$deb:ro" "ubuntu:$release" bash -euc '
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "$1" >/dev/null 2>&1
    antara --version
    mkdir /tmp/try && cd /tmp/try && echo hello >file
    antara init && antara add . && antara commit -m first --author "Test <test@example.com>"
    antara fsck
  ' _ "/tmp/$deb"
done
echo "$out/$deb"
