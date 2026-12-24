#!/bin/sh
# The hook-installation check `just ci` runs after `puck floor check` (`ci` step 4).
# `ci` runs the hook suites with --no-install-check, so this is its only install check. It passes only when
#   1. `git config --get core.hooksPath` EXITS 0 (any other status, unset's 1 and a git error alike, fails
#      and is named; a value printed with a failing status is not a pass),
#   2. the value, read byte for byte, is `.githooks` or the primary checkout's absolute `.githooks`: the
#      two values .githooks/hooks-path.sh accepts, through its own verdict function, and
#   3. `pre-commit` and `commit-msg` are executable files in the directory git runs hooks from (the
#      worktree's `.githooks` for the relative form, the value itself for the absolute one), as the
#      suites' own install_check resolves it.
# The verdict is an affirmative match, never the absence of an error. Every failure names `hooks-installed`.
# Read-only; never sets core.hooksPath (it lives in config shared by every worktree).
# hooks_path_read in hooks-path.sh is not used here: its `$(git ...; printf x)` returns printf's status,
# so git's own is lost. Its contract is the suites'.
fail() { printf 'hooks-installed: %s\n' "$*" >&2; exit 1; }
REALGIT=$(command -v git) || fail "git not found"
here=$(cd "$(dirname "$0")" && pwd) || fail "cannot locate $0"
# shellcheck disable=SC1091
. "$here/../.githooks/hooks-path.sh" || fail "cannot read .githooks/hooks-path.sh"
top=$("$REALGIT" rev-parse --show-toplevel 2>/dev/null) || top=
primary=
[ -n "$top" ] && { primary=$(primary_checkout "$top" 2>/dev/null) || primary=; }
nopri=
[ -n "$primary" ] || nopri=" (primary checkout not found)"
# The value, then git's own status after a sentinel: ...<value>\nx<status>
raw=$("$REALGIT" config --get core.hooksPath; printf 'x%s' "$?")
rc=${raw##*x}
body=${raw%x*}
[ "$rc" = 0 ] || fail "git config --get core.hooksPath exited $rc (1 is unset, anything else is a git error)$nopri; run 'just install-hooks'"
case $body in
    *'
') hp=${body%?} ;;
    *) fail "git config --get core.hooksPath printed no newline-terminated value$nopri" ;;
esac
hooks_path_ok "$hp" "$primary" \
    || fail "core.hooksPath reads '$hp', expected .githooks or <primary checkout>/.githooks$nopri; run 'just install-hooks'"
[ -n "$top" ] || fail "not inside a git working tree, so the hooks directory cannot be resolved"
case "$hp" in .githooks) dir="$top/.githooks" ;; *) dir=$hp ;; esac
for hook in pre-commit commit-msg; do
    { [ -f "$dir/$hook" ] && [ -x "$dir/$hook" ]; } || fail "$dir/$hook is missing or not an executable file"
done
printf 'hooks-installed: core.hooksPath = %s, pre-commit and commit-msg executable in %s\n' "$hp" "$dir"
