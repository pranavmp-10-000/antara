#!/usr/bin/env bash
# Runs inside the test image: checks [lint|test|deny]... (default: all).
set -uo pipefail
cd /src

lint() {
  cargo fmt --all --check &&
    CARGO_TARGET_DIR=/cache/lint cargo clippy --workspace --all-targets --locked -- -D warnings
}
test() { CARGO_TARGET_DIR=/cache/test cargo test --workspace --locked; }
deny() { cargo deny --locked check; }

[[ $# -gt 0 ]] || set -- lint test deny
for name in "$@"; do
  case "$name" in
    lint | test | deny) ;;
    *) echo "unknown check: $name (use lint, test or deny)" >&2; exit 2 ;;
  esac
done

logs="$(mktemp -d)"
declare -A pids
for name in "$@"; do
  "$name" >"$logs/$name" 2>&1 &
  pids[$name]=$!
done

failed=0
for name in "$@"; do
  if wait "${pids[$name]}"; then result=passed; else result=FAILED failed=1; fi
  printf '\n===== %s: %s =====\n' "$name" "$result"
  cat "$logs/$name"
done
exit "$failed"
