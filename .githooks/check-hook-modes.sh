#!/bin/sh
# Index-mode guard for .githooks/. Exit 0 = every hook is 100755 in the index.
#   sh .githooks/check-hook-modes.sh [REPO-TOP]     (default: the repository holding this script)
# Why it exists: git silently SKIPS a hook that is not executable (a hint, rc 0), so a 100644
# hook is a control that reads as installed and does nothing.
# Run by test-pre-commit.sh and test-commit-msg.sh on every run, --no-install-check included.
# Polarity: the hook list is enumerated, and any other tracked entry must be classified below --
# an unclassified file FAILS, so a new hook cannot be added at 100644 and go unchecked.
unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE GREP_OPTIONS
here=$(cd "$(dirname "$0")" && pwd)
REALGIT=$(command -v git)
top=${1:-$("$REALGIT" -C "$here" rev-parse --show-toplevel)} || { echo "FAIL  hook modes: not in a git repository"; exit 1; }
HOOKS="pre-commit commit-msg"
fail=0

listing=$("$REALGIT" -C "$top" ls-files -s .githooks/) || { printf 'FAIL  hook modes: git ls-files failed in %s\n' "$top"; exit 1; }
[ -n "$listing" ] || { printf 'FAIL  hook modes: no tracked files under .githooks/ in %s\n' "$top"; exit 1; }

for h in $HOOKS; do
  line=$(printf '%s\n' "$listing" | awk -F'\t' -v p=".githooks/$h" '$2 == p { print $1 }')
  case "$line" in
    100755*) echo "PASS  index mode of $h is 100755" ;;
    "")      echo "FAIL  $h is not tracked under .githooks/"; fail=1 ;;
    *)       echo "FAIL  index mode of $h is ${line%% *}, not 100755 (git skips a non-executable hook): git update-index --chmod=+x .githooks/$h"; fail=1 ;;
  esac
done

# Every other tracked entry must be a known non-hook. secret-patterns.sh is SOURCED, never
# executed, so it stays 100644, and so do hooks-path.sh and test-leak.sh, which the test suites
# source; the test-*.sh suites and this checker are run via `sh`.
# (A path with whitespace splits into non-matching words and so fails: fail closed.)
for path in $(printf '%s\n' "$listing" | awk -F'\t' '{ print $2 }'); do
  name=${path#.githooks/}
  case " $HOOKS " in *" $name "*) continue ;; esac
  case "$name" in
    secret-patterns.sh|hooks-path.sh|check-hook-modes.sh|test-*.sh) ;;
    *) printf 'FAIL  unclassified tracked file %s: add it to HOOKS (and make it 100755) or classify it in check-hook-modes.sh\n' "$path"; fail=1 ;;
  esac
done
exit $fail
