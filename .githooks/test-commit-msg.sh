#!/bin/sh
# Test of the commit-msg hook. Exit 0 = every scenario behaved.
#   sh .githooks/test-commit-msg.sh                      scenarios + install check
#   sh .githooks/test-commit-msg.sh --no-install-check   scenarios only (scratch repository)
# Real `git commit` in a scratch repository, so the hook is exercised the way git runs it. Seeded
# fake secrets are built from fragments, so this file carries no full literal (the hook scans its
# own repository).
unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE GREP_OPTIONS
here=$(cd "$(dirname "$0")" && pwd)
REALGIT=$(command -v git)
fail=0

. "$here/hooks-path.sh"
. "$here/test-leak.sh"

install_check() {
  top=$("$REALGIT" -C "$here" rev-parse --show-toplevel) || { echo "FAIL  install: not in a git repository"; fail=1; return; }
  primary=$(primary_checkout "$top") || primary=""
  hooks_path_read "$top"
  hooks_path_ok "$hp" "$primary" || { echo "FAIL  install: core.hooksPath is '${hp:-<unset>}' in $top; it must be exactly .githooks or ${primary:-<the primary checkout>}/.githooks"; fail=1; return; }
  # The directory git runs the hook from: the relative form resolves in the worktree, the absolute one is the primary's.
  case "$hp" in .githooks) dir="$top/.githooks" ;; *) dir=$hp ;; esac
  if [ -x "$dir/commit-msg" ]; then
    echo "PASS  install: core.hooksPath is $hp and commit-msg is executable in $dir"
  else
    echo "FAIL  install: $dir/commit-msg is missing or not executable"; fail=1
  fi
}

T=$(mktemp -d) || exit 2
trap 'chmod -R u+rwx "$T" 2>/dev/null; rm -rf "$T"' EXIT
cd "$T" || exit 2
mkdir repo && cd repo || exit 2
"$REALGIT" init -q . && "$REALGIT" config user.email t@t && "$REALGIT" config user.name t \
  && "$REALGIT" config commit.gpgsign false || exit 2
mkdir -p .githooks
cp "$here/commit-msg" "$here/secret-patterns.sh" .githooks/ && chmod +x .githooks/commit-msg
"$REALGIT" config core.hooksPath .githooks
# command-scope git config (GIT_CONFIG_COUNT, GIT_CONFIG_PARAMETERS) outranks the local setting above
scratch_hooks_path_pinned . || exit 2
n=0
cm() { n=$((n + 1)); echo "change $n" >>f.txt; "$REALGIT" add f.txt; "$REALGIT" commit -q -m "$1" 2>&1; }

# THE LEAK CHECK comes before the first helper or scenario that calls it. A POSIX shell resolves a
# function at call time: a call before the definition is status 127, which a caller that read only
# "0 = leak" read as clean. So the shared helpers are sourced at the top, every seeded secret is
# declared here through seed (which adds each to the leak set as it sets it), and leak_controls runs
# before any scenario. Fake secrets are assembled from fragments, so this file carries no full literal.
rep() { printf "$1%.0s" $(seq 1 "$2"); }
Z36=$(rep A 36)
Z120=$(rep B 120)
seed S_AWS "AK""IA""QQQQQQQQQQQQQQQQ"
seed S_GHP "gh""p_$Z36"
seed S_GPAT "github""_pat_$Z36"
seed S_SKL "sk""_live_4eC39HqLyjWDarjtT1zdp7dc"
seed S_XB "xo""xb-123456789012-abcdef"
seed S_JWT "ey""JhbGciOiJIUzI1NiJ9.ey""JzdWIiOiIxMjM0In0.dBjftJeZ4CVPmB92K27"
seed S_PEM "-----BEGIN ""RSA PRIVATE KEY-----"
seed S_REND "-----END ""RSA PRIVATE KEY-----"
seed S_GCS "GOC""SPX-$Z36"
seed S_GRT "1/""/0$Z36"
seed S_GAT "ya""29.$Z36"
seed S_OPS "op""s_$Z120"
seed S_OBEG "-----BEGIN ""OPENSSH PRIVATE KEY-----"
seed S_OEND "-----END ""OPENSSH PRIVATE KEY-----"
seed S_OBODY "b3BlbnNzaC1rZXk"
# AWS's documented example key is the ONE exemption, which a clean message may print: it is not in the set.
seed_exempt S_AWSX "AK""IAIOSFODNN7EXAMPLE"
# The pins: 15 seeded secrets and 1 exemption. A deleted seed line fails here, not as lost coverage.
leak_controls 15 1 || exit 2

# check NAME WANT(0|1) PATTERN-NAME-OR-"-" SECRET-OR-"-" MESSAGE : refusal names the pattern, never the secret
check() {
  name=$1; want=$2; pname=$3; secret=$4; msg=$5
  V_RUN=$((V_RUN + 1))
  out=$(cm "$msg"); rc=$?
  ok=1
  if [ "$want" = 0 ] && [ "$rc" -ne 0 ]; then ok=0; fi
  if [ "$want" = 1 ] && [ "$rc" -eq 0 ]; then ok=0; fi
  if [ "$pname" != "-" ]; then case "$out" in *"REFUSED: the commit message matches secret pattern '$pname'. The match is not shown."*) ;; *) ok=0 ;; esac; fi
  if [ "$secret" != "-" ]; then case "$out" in *"$secret"*) ok=0; echo "      ! the refusal PRINTED the secret" ;; esac; fi
  if [ "$secret" != "-" ]; then leaks_window "$out" "$secret"; leak_ok "the refusal" $? || ok=0; fi
  if [ "$want" = 1 ]; then
    # a secret refusal prints the remediation line and is not an error refusal
    case "$out" in *"Remove the secret from the message"*) ;; *) ok=0 ;; esac
    case "$out" in *FAILED*) ok=0 ;; esac
  fi
  if [ "$ok" = 1 ]; then echo "PASS  $name (rc=$rc)"; else echo "FAIL  $name (rc=$rc, wanted $want, pattern '$pname', and for a refusal the remediation line without FAILED)"; fail=1; fi
  [ -n "$out" ] && echo "$out" | sed 's/^/      | /'
}
# judge_failed NAME OUT RC PIN : the hook ERRORED. A non-zero exit alone is not enough: the output
# must say FAILED, must not be an ordinary pattern refusal, and must hold PIN, the seed's own
# diagnostic (the loader's message, the shell's error, or the child's status), so one seed cannot
# pass on another's failure. PIN "-" = none.
judge_failed() {
  V_RUN=$((V_RUN + 1))
  ok=1
  [ "$3" -ne 0 ] || ok=0
  printf '%s' "$2" | grep -qF -e "FAILED" || ok=0
  if printf '%s' "$2" | grep -qF -e "matches secret pattern"; then ok=0; fi
  if [ "$4" != "-" ] && ! printf '%s' "$2" | grep -qF -e "$4"; then ok=0; fi
  out_clean "the output" "$2" || ok=0
  if [ "$ok" = 1 ]; then echo "PASS  $1 (rc=$3)"; else echo "FAIL  $1 (rc=$3, wanted a non-zero exit saying FAILED, holding '$4', and not a pattern refusal)"; fail=1; fi
  [ -n "$2" ] && echo "$2" | sed 's/^/      | /'
}
msg_failed() { out=$(cm "$3"); rc=$?; judge_failed "$1" "$out" "$rc" "$2"; }       # NAME PIN MESSAGE, through git commit
run_failed() { name=$1; pin=$2; shift 2; out=$("$@" 2>&1); rc=$?; judge_failed "$name" "$out" "$rc" "$pin"; }  # NAME PIN CMD...
# run_refused NAME PATTERN-NAME CMD... : an ordinary SECRET refusal from a direct hook call: non-zero,
# names the pattern, prints the remediation line, and does not say FAILED.
run_refused() {
  name=$1; pname=$2; shift 2
  V_RUN=$((V_RUN + 1))
  out=$("$@" 2>&1); rc=$?
  ok=1
  [ "$rc" -ne 0 ] || ok=0
  case "$out" in *"REFUSED: the commit message matches secret pattern '$pname'. The match is not shown."*) ;; *) ok=0 ;; esac
  case "$out" in *"Remove the secret from the message"*) ;; *) ok=0 ;; esac
  case "$out" in *FAILED*) ok=0 ;; esac
  out_clean "the refusal" "$out" || ok=0
  if [ "$ok" = 1 ]; then echo "PASS  $name (rc=$rc)"; else echo "FAIL  $name (rc=$rc, wanted a secret refusal naming '$pname' with the remediation line, not FAILED)"; fail=1; fi
  [ -n "$out" ] && echo "$out" | sed 's/^/      | /'
}

check "clean message accepted" 0 - - "fix the thing (#1)"

check "AWS access key"           1 aws-access-key                  "$S_AWS" "deploy key $S_AWS"
check "GitHub PAT"               1 github-token                    "$S_GHP" "token $S_GHP"
check "GitHub fine-grained PAT"  1 github-fine-grained-pat         "$S_GPAT" "token $S_GPAT"
check "Stripe live prefix"       1 stripe-key-prefix               "$S_SKL" "key $S_SKL"
check "Slack token prefix"       1 slack-token-prefix              "$S_XB" "tok $S_XB"
check "JWT"                      1 jwt                             "$S_JWT" "jwt $S_JWT"
check "private-key header"       1 private-key-header              "$S_PEM" "$S_PEM"
check "Google client secret"     1 google-client-secret            "$S_GCS" "cs $S_GCS"
check "Google refresh token"     1 google-refresh-token            "$S_GRT" "rt $S_GRT"
check "Google access token"      1 google-access-token             "$S_GAT" "at $S_GAT"
check "ops_ service-account token" 1 ops-service-account-token "$S_OPS" "t $S_OPS"

# The anchored prefixes must also match straight after an escape written out in text, as in a JSON
# string or a URL: the escape's last character (a letter or a digit) is not part of an identifier.
for e in bsn bsr bst pct pctlc uni uniamp; do
  case $e in
    bsn) esc='\n'; label='a literal backslash-n' ;;
    bsr) esc='\r'; label='a literal backslash-r' ;;
    bst) esc='\t'; label='a literal backslash-t' ;;
    pct) esc='%3D'; label='%3D' ;;
    pctlc) esc='%0a'; label='%0a' ;;
    uni) esc='\u003d'; label='a literal backslash-u003d' ;;
    uniamp) esc='\u0026'; label='a literal backslash-u0026' ;;
  esac
  check "Stripe live prefix after $label"   1 stripe-key-prefix    "$S_SKL" "key x$esc$S_SKL"
  check "Slack token prefix after $label"   1 slack-token-prefix   "$S_XB"  "tok x$esc$S_XB"
  check "Google refresh token after $label" 1 google-refresh-token "$S_GRT" "rt x$esc$S_GRT"
  check "Google access token after $label"  1 google-access-token  "$S_GAT" "at x$esc$S_GAT"
done

# the secret on a LATER line of a multi-line message, after a blank line
check "secret in the message body" 1 aws-access-key "$S_AWS" "subject

body line $S_AWS"
# NUL cannot ride a shell argument; feed the hook a message file directly
printf 'subject x\000y k=%s\n' "$S_AWS" >msgfile
run_refused "secret after a NUL byte in the message file" aws-access-key sh .githooks/commit-msg msgfile

# LC_ALL=C is forced by the hook: without it a UTF-8 caller makes BSD sed reject a high byte and the
# hook refuse a message holding one. Control first: if this machine's sed accepts the byte under
# UTF-8 the case below cannot fail here, and that is stated rather than passed over.
printf '\377\n' | env LC_ALL=en_US.UTF-8 sed -e 's/a/b/' >/dev/null 2>&1; utf_rc=$?
if [ "$utf_rc" -ne 0 ]; then echo "PASS  control: sed rejects a 0xFF byte under a UTF-8 locale on this machine"; else echo "NOTE  control: sed accepts a 0xFF byte under a UTF-8 locale here, so the LC_ALL case below cannot fail on this machine"; fi
printf 'subject \377 and a NUL\000 here\n' >msgbin
out=$(env LC_ALL=en_US.UTF-8 sh .githooks/commit-msg msgbin 2>&1); rc=$?
if [ "$rc" -eq 0 ]; then echo "PASS  a message with a NUL and a 0xFF byte accepted under a UTF-8 caller (rc=0)"; else echo "FAIL  a message with a NUL and a 0xFF byte under a UTF-8 caller (rc=$rc)"; fail=1; echo "$out" | sed 's/^/      | /'; fi

# AWS's documented example key is the ONLY exemption, and only that exact string
check "AWS documented example key accepted" 0 - - "docs use $S_AWSX"
check "a real key beside the example key is still refused" 1 aws-access-key "$S_AWS" "docs use $S_AWSX and $S_AWS"

# The empty OpenSSH block is NOT exempt: its header matches like any other key header.
check "the empty OpenSSH block is refused (no exemption)" 1 private-key-header "$S_OBEG" "carries $S_OBEG$S_OEND"
check "OpenSSH BEGIN, a body, END on one line refused" 1 private-key-header "$S_OBODY" "$S_OBEG$S_OBODY$S_OEND"
check "a lone OpenSSH BEGIN label refused" 1 private-key-header "$S_OBEG" "k=$S_OBEG"
check "RSA labels adjacent are refused" 1 private-key-header "$S_PEM" "$S_PEM$S_REND"
check "lookalikes accepted"      0 - - "rename task_live_run and ops_pipeline_config_name"
# the same lookalikes straight after an escape, where the text is not a token; then an n, r, t or 3D
# with no backslash or percent sign before it, which is an ordinary part of an identifier
near=""
for esc in '\n' '\r' '\t' '%3D'; do
  near="$near x${esc}task_live_x x${esc}task_test_x x${esc}risk_test_x x${esc}fooxoxb-x x${esc}foo1//0$Z36 x${esc}maya29.$Z36"
done
# a backslash before a letter that is no escape, and a backslash-u with too few hex digits
near="$near x\\dsk_live_x x\\u00sk_live_x x\\dxoxb-x x\\u00xoxb-x"
near="$near x\\d1//0$Z36 x\\u001//0$Z36 x\\dya29.$Z36 x\\u00ya29.$Z36"
check "lookalikes after an escape, and without the backslash or percent sign, accepted" 0 - - \
  "$near nsk_live_x rsk_live_x tsk_test_x 3Dsk_live_x nxoxb-x 3Dxoxp-x n1//0$Z36 3D1//0$Z36 nya29.$Z36 3Dya29.$Z36"

# fail closed: an engine error is a failure, never "no match". grep and sed are the engines.
printf 'harmless\n' >msg2
mkdir -p "$T/shims/grep" "$T/shims/sed"
printf '#!/bin/sh\nexit 3\n' >"$T/shims/grep/grep"; chmod +x "$T/shims/grep/grep"
printf '#!/bin/sh\nexit 3\n' >"$T/shims/sed/sed"; chmod +x "$T/shims/sed/sed"
run_failed "scanner (grep) failure on a secret message refused as FAILED (the hook's own error exit, 2)" "rc=2)" env PATH="$T/shims/grep:$PATH" sh .githooks/commit-msg msgfile
run_failed "scanner (grep) failure on a CLEAN message refused as FAILED (the hook's own error exit, 2)" "rc=2)" env PATH="$T/shims/grep:$PATH" sh .githooks/commit-msg msg2
run_failed "scrub (sed) failure refused as FAILED" "rc=3)" env PATH="$T/shims/sed:$PATH" sh .githooks/commit-msg msg2
run_failed "no message-file argument refused as FAILED" "no message file argument" sh .githooks/commit-msg
# Status 12 is the child's all-clear status, so it is not reserved: a step that fails with exactly 12
# exits the child with 12 through errexit. The parent must still refuse, because the all-clear
# token was never printed.
mkdir -p "$T/shims/tr12" "$T/shims/sed12"
printf '#!/bin/sh\nexit 12\n' >"$T/shims/tr12/tr"; chmod +x "$T/shims/tr12/tr"
printf '#!/bin/sh\nexit 12\n' >"$T/shims/sed12/sed"; chmod +x "$T/shims/sed12/sed"
run_failed "a NUL-scrub (tr) step failing with exactly status 12 is refused as FAILED" "rc=12)" env PATH="$T/shims/tr12:$PATH" sh .githooks/commit-msg msg2
run_failed "a scrub (sed) step failing with exactly status 12 is refused as FAILED" "rc=12)" env PATH="$T/shims/sed12:$PATH" sh .githooks/commit-msg msg2

# seeded error cases: each makes the hook's OWN work fail, and the refusal must say FAILED and hold
# the seed's own diagnostic. After each, the seed is undone, restore_table checks the table is
# byte-identical to the good one, and a clean message must be ACCEPTED, so the refusal is shown to
# come from the seed.
tbl=.githooks/secret-patterns.sh
good_table=$T/table.good
cp "$tbl" "$good_table"
restore_table() {
  [ ! -e "$tbl" ] || chmod u+rw "$tbl" || { echo "FAIL  restore: chmod of the table failed"; fail=1; }
  cp "$good_table" "$tbl" && cmp -s "$good_table" "$tbl" || { echo "FAIL  restore: the table is not back to the good copy"; fail=1; }
}
seed_undone() { check "control: seed undone, a clean message is accepted" 0 - - "harmless control"; }

rm "$tbl"
msg_failed "seed: pattern table removed" "No such file" "harmless two"
restore_table
seed_undone

sed -e '/\${TAB}/s/^/# /' "$good_table" >"$tbl"
grep -q '^# aws-access-key' "$tbl" && ! grep -q '^aws-access-key' "$tbl" \
  && echo "PASS  control: the comments-only seed commented out the pattern lines" \
  || { echo "FAIL  control: the comments-only seed did not comment out the pattern lines"; fail=1; }
msg_failed "seed: comments-only table (every pattern commented out)" "is a comment" "harmless four"
restore_table
seed_undone

# The zero-pattern refusal predates the whole-table checks, so this cannot fail against them on either
# shell. It pins that the refusal is still there.
# a table that prints nothing at all
sed -e '/\${TAB}/d' "$good_table" >"$tbl"
msg_failed "seed: table with no pattern lines (zero patterns)" "holds no patterns" "harmless empty"
restore_table
seed_undone

chmod 000 "$tbl"
if [ -r "$tbl" ]; then
  echo "FAIL  seed: unreadable table could not be made unreadable (running as a user that reads anything?)"; fail=1
else
  msg_failed "seed: unreadable pattern table" "Permission denied" "harmless five"
fi
restore_table
seed_undone

printf 'x\n' >"$T/bad.in"
grep -E -e '(' "$T/bad.in" >/dev/null 2>&1; bad_rc=$?
if [ "$bad_rc" -eq 2 ]; then echo "PASS  control: grep -E rejects the malformed pattern with status 2"; else echo "FAIL  control: grep -E on a malformed pattern exited $bad_rc, not 2; the seed proves nothing"; fail=1; fi
awk '/^PATTERNS$/ && !d { print "broken${TAB}("; d = 1 } { print }' "$good_table" >"$tbl"
msg_failed "seed: one malformed pattern" "rc=2)" "harmless six"
restore_table
seed_undone

awk '/^PATTERNS$/ && !d { print "no-tab-here"; d = 1 } { print }' "$good_table" >"$tbl"
msg_failed "seed: a table line with no pattern" "lacks a name" "harmless seven"
restore_table
seed_undone

# a table that exits the check by itself, with status 0 and then with status 12: neither is an
# all-clear, whatever the platform's trap behaviour, because the all-clear token is never printed.
{ cat "$good_table"; echo 'exit 0'; } >"$tbl"
msg_failed "seed: a table that exits the check with status 0" "rc=0)" "harmless nine"
restore_table
seed_undone
{ cat "$good_table"; echo 'exit 12'; } >"$tbl"
msg_failed "seed: a table that exits the check with status 12" "rc=12)" "harmless ten"
restore_table
seed_undone

# an unreadable message file, and one that does not exist. Git hands the hook a path; the hook must
# refuse when it cannot read it, not treat the empty read as a clean message.
printf 'harmless\n' >"$T/unreadable.msg"; chmod 000 "$T/unreadable.msg"
if [ -r "$T/unreadable.msg" ]; then
  echo "FAIL  seed: unreadable message file could not be made unreadable (running as a user that reads anything?)"; fail=1
else
  run_failed "seed: unreadable message file" "Permission denied" sh .githooks/commit-msg "$T/unreadable.msg"
fi
run_failed "seed: message file that does not exist" "No such file" sh .githooks/commit-msg "$T/no-such.msg"
seed_undone

# A mktemp shim hands the hook a work directory the seed has prepared, so one of the hook's own
# temporary files cannot be written, or cannot be read, when the hook gets to it.
mktemp_shim() { # SHIMDIR SETUP
  mkdir -p "$1"
  cat >"$1/mktemp" <<SHIM
#!/bin/sh
rm -rf "$T/work" && mkdir "$T/work" && $2 && printf '%s\n' "$T/work"
SHIM
  chmod +x "$1/mktemp"
}

# The loader's own loop: the table file can be written but not read.
# This one cannot fail on either shell without the count check: `|| return 1` already catches the
# failed redirect. It pins that.
mktemp_shim "$T/shims/noread" ": >\"$T/work/patterns\" && chmod 200 \"$T/work/patterns\""
run_failed "seed: the loader cannot read the table it wrote" "rc=2)" env PATH="$T/shims/noread:$PATH" sh .githooks/commit-msg msgfile

# The pattern loop: the loaded table is lost, whole or in part, between the loader and the loop.
lose_table() { # COMMAND run on the loaded file
  { sed 's/^secret_load_table() {$/real_load_table() {/' "$good_table"; printf 'secret_load_table() { real_load_table "$1" && %s; }\n' "$1"; } >"$tbl"
}
# bash as sh carries on to the count check; dash stops at the redirect. Both name the file.
# Only the cut-short seed below can fail on dash: dash refuses a lost file by itself.
lose_table 'rm "$1"'
msg_failed "seed: the loaded table is gone before the pattern loop" "patterns: No such file" "token $S_GHP"
lose_table 'head -n 1 "$1" >"$1.one" && mv "$1.one" "$1"'
msg_failed "seed: the loaded table is cut short before the pattern loop" "checked 1 of " "token $S_GHP"
restore_table
check "control: seed undone, the same message is refused by its pattern" 1 github-token "$S_GHP" "token $S_GHP"

# A damaged table is refused whole. The first three each switch off the AWS pattern.
CR=$(printf '\r')
dead_seed() { # NAME PIN SED-SCRIPT
  sed -e "$3" "$good_table" >"$tbl"
  cmp -s "$good_table" "$tbl" && { echo "FAIL  control: the seed '$1' changed nothing"; fail=1; }
  # No space before the secret: a pattern damaged with a leading space would still match after one.
  msg_failed "seed: $1" "$2" "k=$S_AWS"
  restore_table
  check "control: seed undone, the same message is refused by its pattern" 1 aws-access-key "$S_AWS" "k=$S_AWS"
}
dead_seed "one pattern commented out" "is a comment" '/^aws-access-key/s/^/# /'
dead_seed "a trailing space on a pattern line" "ends in whitespace" '/^aws-access-key/s/$/ /'
dead_seed "a trailing carriage return on a pattern line" "ends in whitespace" "/^aws-access-key/s/\$/$CR/"
# Whitespace either side of the first TAB. Only the space after it switches the pattern off; the
# other two are refused as the same kind of damage.
dead_seed "a space after the TAB on a pattern line" "after the TAB" '/^aws-access-key/s/\${TAB}/& /'
dead_seed "a space before the TAB on a pattern line" "before the TAB" '/^aws-access-key/s/\${TAB}/ &/'
dead_seed "a second TAB on a pattern line" "after the TAB" '/^aws-access-key/s/\${TAB}/&&/'
# A character no reader can see, or a line joined to the next, leaves a pattern that matches nothing.
NBSP=$(printf '\302\240')
HT=$(printf '\t')
dead_seed "a non-breaking space on a pattern line" "outside printable ASCII" "/^aws-access-key/s/\$/$NBSP/"
dead_seed "a TAB inside a pattern" "outside printable ASCII" "/^aws-access-key/s/AKIA/AK${HT}IA/"
dead_seed "a trailing backslash joining two pattern lines" "outside printable ASCII" '/^aws-access-key/s/$/\\/'
# A table with no final newline: a plain read loop skips the last line, so its pattern is never checked.
no_final_newline() { # OUT
  { sed 's/^secret_patterns() {$/real_patterns() {/' "$good_table"; echo "secret_patterns() { printf '%s' \"\$(real_patterns)\"; }"; } >"$1"
  grep -q '^real_patterns() {$' "$1" || { echo "FAIL  control: the no-final-newline seed changed nothing"; fail=1; }
}
no_final_newline "$tbl"
msg_failed "seed: a table with no final newline" "checked " "t $S_OPS"
restore_table
check "control: seed undone, the same message is refused by its pattern" 1 ops-service-account-token "$S_OPS" "t $S_OPS"
inert_seed() { # NAME PIN LINE-to-insert-before-the-first-pattern
  awk -v line="$3" '/^aws-access-key/ && !d { print line; d = 1 } { print }' "$good_table" >"$tbl"
  msg_failed "seed: $1" "$2" "harmless inert"
  restore_table
  seed_undone
}
inert_seed "a blank line in the table" "is blank" ""
inert_seed "a whitespace-only line in the table" "is blank" "   "
inert_seed "an indented comment in the table" "starts with whitespace" "  # off"

# every verdict helper call ran: an undefined or misspelt one returns 127 and prints nothing
verdicts_end 105 || fail=1

# hook modes: runs even under --no-install-check (git skips a non-executable hook silently)
sh "$here/check-hook-modes.sh" || fail=1

cd "$here" || exit 2
if [ "${1:-}" != "--no-install-check" ]; then install_check; fi
exit $fail
