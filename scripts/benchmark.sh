#!/usr/bin/env bash
# Compare Antara's store with Git LFS and plain Git on the history of a real repository.
#
#   scripts/benchmark.sh <git-repo> [<directory-in-repo>]
#
# Replays up to REVISIONS commits (default 20), spread evenly over those that touch the directory,
# into the three stores, packs each, and checks that Antara restores every revision byte-exact.
# GIT_GC=--aggressive makes Git pack as well as it can.
# Needs git, git-lfs and `antara` (ANTARA=<path>; default: the release build). Works in TMPDIR.
set -euo pipefail

[[ $# -ge 1 ]] || { sed -n '2,9s/^# \{0,1\}//p' "$0" >&2; exit 2; }
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source="$(git -C "$1" rev-parse --absolute-git-dir)"
dir="${2:-.}"
revisions="${REVISIONS:-20}"
antara="${ANTARA:-$root/target/release/antara}"
# CAD and binary files go to LFS. KiCad's text files stay in Git, as is usual.
lfs="${LFS_TRACK:-*.step *.stp *.stl *.3mf *.f3d *.f3z *.sc *.solidcraft *.wrl *.sldprt *.sldasm *.pdf *.png *.jpg *.jpeg *.gif *.zip *.rar *.7z *.xls *.xlsx *.bin}"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export GIT_CONFIG_GLOBAL="$work/gitconfig" GIT_CONFIG_NOSYSTEM=1 ANTARA_AUTHOR=bench
git config --global user.name bench
git config --global user.email bench@example.com
git config --global core.autocrlf false
git config --global gc.auto 0

mapfile -t all < <(git --git-dir="$source" rev-list --first-parent --reverse HEAD -- "$dir")
picked=()
n=${#all[@]}
if ((n <= revisions)); then picked=("${all[@]}"); else
  for ((i = 0; i < revisions; i++)); do picked+=("${all[i * (n - 1) / (revisions - 1)]}"); done
fi

# Put the files of a revision, and nothing else, into $work/tree.
export_tree() {
  rm -rf "$work/tree" && mkdir "$work/tree"
  git --git-dir="$source" archive "$1" -- "$dir" 2>/dev/null | tar -x -C "$work/tree"
  # Submodules come out as empty directories, which neither tool stores.
  find "$work/tree" -mindepth 1 -type d -empty -delete
}
# Make the working copy $1 hold exactly the exported files.
fill() {
  find "$1" -mindepth 1 -maxdepth 1 ! -name .git ! -name .antara ! -name .gitattributes ! -name .antaraignore -exec rm -rf {} +
  cp -a "$work/tree/." "$1/"
}
seconds() { date +%s.%N; }
add_time() { times[$1]=$(awk -v t="${times[$1]:-0}" -v a="$2" -v b="$(seconds)" 'BEGIN { print t + b - a }'); }

mkdir "$work/antara" "$work/lfs" "$work/git"
"$antara" -C "$work/antara" init >/dev/null
echo '!*' >"$work/antara/.antaraignore" # store everything, as Git does
git -C "$work/git" init -q
git -C "$work/lfs" init -q
git -C "$work/lfs" lfs install --local >/dev/null
for pattern in $lfs; do
  # LFS patterns are case-sensitive; hardware files often have upper-case extensions.
  insensitive="$(sed 's/[a-z]/[\U&\L&]/g' <<<"$pattern")"
  echo "$insensitive filter=lfs diff=lfs merge=lfs -text"
done >"$work/lfs/.gitattributes"

declare -A times
commits=()
raw=0
for rev in "${picked[@]}"; do
  export_tree "$rev"
  raw=$((raw + $(du -sb --apparent-size "$work/tree" | cut -f1)))
  fill "$work/antara"
  start=$(seconds)
  "$antara" -C "$work/antara" add .
  if "$antara" -C "$work/antara" commit -m "$rev" >/dev/null 2>&1; then commits+=("$rev"); fi
  add_time antara "$start"
  for store in git lfs; do
    fill "$work/$store"
    start=$(seconds)
    git -C "$work/$store" add -A -f
    git -C "$work/$store" commit -qm "$rev" || true
    add_time $store "$start"
  done
done

start=$(seconds)
"$antara" -C "$work/antara" gc >/dev/null
add_time antara_gc "$start"
"$antara" -C "$work/antara" fsck >/dev/null
for store in git lfs; do
  start=$(seconds)
  git -C "$work/$store" gc -q --prune=now ${GIT_GC:-}
  add_time ${store}_gc "$start"
done

exact=0
for ((i = ${#commits[@]} - 1, back = 0; i >= 0; i--, back++)); do
  "$antara" -C "$work/antara" switch --detach "main~$back" >/dev/null
  export_tree "${commits[i]}"
  diff -r --no-dereference -x .antara -x .antaraignore "$work/tree" "$work/antara" >/dev/null || {
    echo "NOT byte-exact: ${commits[i]}" >&2
    exit 1
  }
  exact=$((exact + 1))
done

mb() { awk -v b="$(du -sb "$1" | cut -f1)" 'BEGIN { printf "%.1f", b / 1e6 }'; }
echo "$(basename "${source%/.git}") $dir: ${#picked[@]} revisions, $(awk -v b=$raw 'BEGIN { printf "%.0f", b / 1e6 }') MB in total; Antara restored $exact of ${#commits[@]} byte-exact"
printf '%-12s %10s %11s %7s\n' store "size (MB)" "commit (s)" "gc (s)"
printf '%-12s %10s %11.1f %7.1f\n' \
  antara "$(mb "$work/antara/.antara")" "${times[antara]}" "${times[antara_gc]}" \
  "git + lfs" "$(mb "$work/lfs/.git")" "${times[lfs]}" "${times[lfs_gc]}" \
  git "$(mb "$work/git/.git")" "${times[git]}" "${times[git_gc]}"
