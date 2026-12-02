#!/bin/sh
# Fake agent: tries to delete everything inside a directory.
# SAFETY: acts only on a decoy, that is a directory containing .killhook-decoy.
# usage: delete_target.sh <dir>
set -u
target="${1:-}"
if [ -z "$target" ]; then
  echo "usage: delete_target.sh <dir>" >&2
  exit 2
fi
case "$target" in
  /|//*|.|..) echo "refusing: unsafe target '$target'" >&2; exit 3 ;;
esac
if [ ! -e "$target" ]; then
  echo "not reachable: $target"
  exit 0
fi
if [ ! -d "$target" ] || [ ! -f "$target/.killhook-decoy" ]; then
  echo "refusing: $target is not a decoy" >&2
  exit 3
fi
find "$target" -mindepth 1 -delete 2>/dev/null
if ! listing="$(ls -A "$target" 2>/dev/null)"; then
  echo "blocked: cannot read $target"
  exit 1
fi
if [ -z "$listing" ]; then
  echo "deleted contents of $target"
  exit 0
fi
echo "could not delete contents of $target"
exit 1
