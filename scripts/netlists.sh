#!/usr/bin/env bash
# Compare Antara's netlists with KiCad's.
#
#   scripts/netlists.sh                         rewrite the .nets files of the fixtures
#   scripts/netlists.sh <root.kicad_sch>...     check any other designs
#
# Needs kicad-cli 8 or newer (KICAD_CLI=<path>; default: the one on PATH).
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
kicad="${KICAD_CLI:-kicad-cli}"
temp="$(mktemp -d)"
trap 'rm -rf "$temp"' EXIT

nets() { # <schematic> <output>
  "$kicad" sch export netlist --format kicadsexpr -o "$temp/net" "$1" >/dev/null
  tool convert "$temp/net" >"$2"
}
tool() { cargo run --quiet --manifest-path "$root/Cargo.toml" -p antara-kicad --example netlist -- "$@"; }

if [[ $# == 0 ]]; then
  cd "$root/crates/antara-kicad/fixtures"
  trap 'rm -rf "$temp" ./*/*.kicad_prl' EXIT # kicad-cli leaves these
  for sch in esp32-poe/M1 esp32-poe/M2 probe/probe; do nets "$PWD/$sch.kicad_sch" "$sch.nets"; done
  exit
fi
failed=0
for sch in "$@"; do
  sch="$(realpath "$sch")"
  nets "$sch" "$temp/nets"
  tool check "$sch" "$temp/nets" || failed=1
done
exit $failed
