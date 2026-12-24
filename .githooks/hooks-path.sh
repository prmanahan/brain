#!/bin/sh
# The install check the test-*.sh suites share. SOURCED, never executed (100644, like
# secret-patterns.sh); the suites call hooks_path_selftest and hooks_path_ok.
#
# core.hooksPath must be EXACTLY one of two values:
#   .githooks                           relative, resolved against the directory git runs the hook in
#   <primary checkout>/.githooks        absolute, the primary checkout's own hooks directory
# Anything else is not the control it claims to be and fails: a path into another clone, a
# trailing slash, a parent-relative spelling, an unset value.
#
# Why the absolute form is accepted and the worktree's own "$top/.githooks" is not: a tool that
# creates linked worktrees may rewrite a relative core.hooksPath, so the value a linked worktree
# sees is the PRIMARY checkout's absolute path. Every worktree therefore runs the primary
# checkout's copy of the hooks, and a hook change must reach main before a commit that needs it.
# The config is shared by all worktrees (it lives in the common git dir), so "the worktree's own
# directory" is never what it holds.

# primary_checkout TOP : the absolute top of the primary checkout of the repository TOP belongs to.
primary_checkout() {
  common=$("$REALGIT" -C "$1" rev-parse --git-common-dir) || return 1
  case "$common" in /*) ;; *) common="$1/$common" ;; esac
  (cd "$common/.." 2>/dev/null && pwd -P)
}

# hooks_path_read TOP : sets hp to core.hooksPath as git stores it in TOP's repository, byte for
# byte. `hp=$(git config --get ...)` would strip every trailing newline, so a value of `.githooks`
# plus a newline would read as `.githooks`, pass hooks_path_ok, and git would fire no hook (the
# directory it looks for does not exist). The sentinel `x` keeps the newlines through the command
# substitution; the one newline `config --get` itself appends is then removed, and any further one
# is left in hp for hooks_path_ok to refuse. An unset value leaves hp empty. Never use a bare
# `$(git config --get core.hooksPath)` for this check.
hooks_path_read() {
  hp=$("$REALGIT" -C "$1" config --get core.hooksPath; printf x)
  hp=${hp%x}
  case $hp in
    *'
') hp=${hp%?} ;;
  esac
}

# hooks_path_ok VALUE PRIMARY : succeeds for exactly the two accepted values. An empty PRIMARY
# accepts only the relative form, so a failure to find the primary checkout fails closed.
hooks_path_ok() {
  [ "$1" = ".githooks" ] && return 0
  [ -n "$2" ] && [ "$1" = "$2/.githooks" ]
}

# scratch_hooks_path_pinned REPO : succeeds only when git reads core.hooksPath in the scratch
# repository REPO at scope `local` with the value exactly `.githooks`. The suites set it with a
# local `git config`, which command-scope configuration (`GIT_CONFIG_PARAMETERS`,
# `GIT_CONFIG_COUNT` with `GIT_CONFIG_KEY_n` and `GIT_CONFIG_VALUE_n`) outranks, so an inherited
# variable could send every `git commit` of a suite to another hook directory while the suite
# reads green. The read is byte for byte (sentinel `x`, as hooks_path_read does).
scratch_hooks_path_pinned() {
  _v=$("$REALGIT" -C "$1" config --show-scope --get core.hooksPath; printf x)
  _t=$(printf '\t')
  if [ "$_v" = "local${_t}.githooks
x" ]; then
    echo "PASS  scratch repository: core.hooksPath reads scope local, value .githooks"
    return 0
  fi
  printf 'FAIL  scratch repository: core.hooksPath must read scope local and value .githooks, git read: %s\n' "$(printf '%s' "${_v%x}" | tr '\t' ' ')"
  return 1
}

# hooks_path_selftest PRIMARY : seeded cases for hooks_path_ok. Sets fail=1 on any wrong verdict.
hooks_path_selftest() {
  _p=$1
  _check() { # WANT(0|1) VALUE PRIMARY LABEL
    hooks_path_ok "$2" "$3"; _rc=$?
    if [ "$_rc" -eq "$1" ]; then echo "PASS  hooks path: $4"; else echo "FAIL  hooks path: $4 (value '$2', primary '$3', got $_rc)"; fail=1; fi
  }
  _check 0 ".githooks" "$_p" "the relative form is accepted"
  _check 0 "$_p/.githooks" "$_p" "the primary checkout's absolute form is accepted"
  _check 1 "" "$_p" "an unset value is refused"
  _check 1 ".githooks/" "$_p" "a trailing slash is refused"
  _check 1 "$_p/.githooks/" "$_p" "an absolute form with a trailing slash is refused"
  _check 1 "../.githooks" "$_p" "a parent-relative spelling is refused"
  _check 1 "$_p/../.githooks" "$_p" "an absolute form that climbs is refused"
  _check 1 "/elsewhere/.githooks" "$_p" "another clone's directory is refused"
  _check 1 "$_p/githooks" "$_p" "a different directory name is refused"
  _check 1 "$_p" "$_p" "the checkout's top without .githooks is refused"
  _check 1 "/.githooks" "" "an absolute form is refused when no primary checkout was found"
  _check 0 ".githooks" "" "the relative form is accepted when no primary checkout was found"
  hooks_path_read_selftest "$_p"
}

# hooks_path_read_selftest PRIMARY : hooks_path_read over real git config in a scratch repository
# (never this clone's). The seeded value is `.githooks` plus a newline, which a bare `$(...)` read
# strips to `.githooks`; the control proves that stripped read WOULD have passed.
hooks_path_read_selftest() {
  _s=$(mktemp -d) || { echo "FAIL  hooks path read: no scratch directory"; fail=1; return; }
  "$REALGIT" -C "$_s" init -q . || { echo "FAIL  hooks path read: scratch repository"; fail=1; rm -rf "$_s"; return; }
  hooks_path_read "$_s"
  if [ -z "$hp" ] && ! hooks_path_ok "$hp" "$1"; then echo "PASS  hooks path read: an unset value is refused"; else echo "FAIL  hooks path read: an unset value read as '$hp'"; fail=1; fi
  "$REALGIT" -C "$_s" config core.hooksPath ".githooks"
  hooks_path_read "$_s"
  if hooks_path_ok "$hp" "$1"; then echo "PASS  hooks path read: a plain .githooks is accepted"; else echo "FAIL  hooks path read: a plain .githooks read as '$hp'"; fail=1; fi
  "$REALGIT" -C "$_s" config core.hooksPath ".githooks
"
  _stripped=$("$REALGIT" -C "$_s" config --get core.hooksPath)
  if [ "$_stripped" = ".githooks" ]; then echo "PASS  hooks path read: control: a bare \$(...) read would have seen .githooks"; else echo "FAIL  hooks path read: control: the bare read gave '$_stripped', so the seed does not exercise the strip"; fail=1; fi
  hooks_path_read "$_s"
  if hooks_path_ok "$hp" "$1"; then echo "FAIL  hooks path read: .githooks plus a newline was accepted"; fail=1; else echo "PASS  hooks path read: .githooks plus a newline is refused"; fi
  rm -rf "$_s"
}
