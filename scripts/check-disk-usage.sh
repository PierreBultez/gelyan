#!/usr/bin/env bash
# Read-only report for the default Cargo target directory of each Git worktree.
set -euo pipefail

limit=${GELYAN_TARGET_WARN_GIB:-50}
reserve=${GELYAN_FREE_WARN_GIB:-50}
for threshold in "$limit" "$reserve"; do
  if [[ ! $threshold =~ ^[1-9][0-9]{0,8}$ ]]; then
    echo "Expected a positive whole number of GiB (up to nine digits)." >&2
    exit 2
  fi
done

gib=$((1024 ** 3))
total=0
status=0
# Preserve spaces and newlines in worktree paths, including detached checkouts.
inventory=$(mktemp)
trap 'rm -f -- "$inventory"' EXIT
git worktree list --porcelain -z > "$inventory"
printf '%12s %12s  %s\n' 'Target (GiB)' 'Free (GiB)' 'Worktree'
while IFS= read -r -d '' field; do
  [[ $field == 'worktree '* ]] || continue
  path=${field#worktree }
  if [[ ! -d $path ]]; then
    printf 'WARNING: missing worktree %q\n' "$path" >&2
    status=1
    continue
  fi

  size=0
  if [[ -d $path/target ]]; then
    if ! usage=$(du -s -B1 -- "$path/target"); then
      status=1
      continue
    fi
    size=${usage%%[[:space:]]*}
  fi
  free=$(df -B1 --output=avail -- "$path" | tail -1)
  total=$((total + size))
  printf '%12s %12s  %q\n' "$(numfmt --to-unit=Gi --format='%.1f' "$size")" "$((free / gib))" "$path"
  if (( size >= limit * gib )); then
    printf 'WARNING: target at or above %s GiB in %q\n' "$limit" "$path" >&2
  fi
  if (( free < reserve * gib )); then
    printf 'WARNING: less than %s GiB free on the filesystem of %q\n' "$reserve" "$path" >&2
  fi
done < "$inventory"
printf 'Total target usage: %s bytes (%s GiB)\n' "$total" "$(numfmt --to-unit=Gi --format='%.1f' "$total")"
exit "$status"
