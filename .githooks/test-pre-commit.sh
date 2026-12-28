#!/bin/sh
# Test of the pre-commit hook. Exit 0 = every scenario behaved.
#   sh .githooks/test-pre-commit.sh                      scenarios + install check
#   sh .githooks/test-pre-commit.sh --no-install-check   scenarios only (scratch repositories)
# Real `git commit` in scratch repositories, so the hook is exercised the way git runs it. The
# install check fails when the repository holding this script does not resolve core.hooksPath to
# the hooks directory: git offers no auto-install, so this is the detector. Seeded fake secrets are
# assembled from fragments, so this file carries no full literal (the hook scans its own repo).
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
  if [ -x "$dir/pre-commit" ]; then
    echo "PASS  install: core.hooksPath is $hp and pre-commit is executable in $dir"
  else
    echo "FAIL  install: $dir/pre-commit is missing or not executable"; fail=1
  fi
}

T=$(mktemp -d) || exit 2
trap 'chmod -R u+rwx "$T" 2>/dev/null; rm -rf "$T"' EXIT

# The accepted forms of core.hooksPath, against scratch repositories only.
top0=$("$REALGIT" -C "$here" rev-parse --show-toplevel) || top0=""
primary0=""
[ -z "$top0" ] || primary0=$(primary_checkout "$top0") || primary0=""
hooks_path_selftest "${primary0:-/no-primary}"

cd "$T" || exit 2
mkdir repo && cd repo || exit 2
"$REALGIT" init -q . && "$REALGIT" config user.email t@t && "$REALGIT" config user.name t \
  && "$REALGIT" config commit.gpgsign false || exit 2
mkdir -p .githooks src
cp "$here"/* .githooks/ && chmod +x .githooks/pre-commit .githooks/commit-msg
"$REALGIT" config core.hooksPath .githooks
# Only pre-commit is live here: with commit-msg executable too, a refusal could come from either hook.
chmod -x .githooks/commit-msg
# command-scope git config (GIT_CONFIG_COUNT, GIT_CONFIG_PARAMETERS) outranks the local setting above
scratch_hooks_path_pinned . || exit 2

# THE LEAK CHECK comes before the first helper or scenario that calls it. A POSIX shell resolves a
# function at call time: a call before the definition is status 127, which a caller that read only
# "0 = leak" read as clean. So the shared helpers are sourced at the top of this file, the
# seeded secrets are declared below through seed (which adds each to the leak set as it sets it), and
# leak_controls runs before any scenario. Fake secrets are assembled from fragments, so this file
# carries no full literal.
rep() { printf "$1%.0s" $(seq 1 "$2"); }
Z36=$(rep A 36)
Z120=$(rep B 120)
seed S_AWS "AK""IA""$(rep Q 16)"
seed S_GHP "gh""p_$Z36"
seed S_GHO "gh""o_$Z36"
seed S_SKL "sk""_live_""4eC39HqLyjWDarjtT1zdp7dc"
seed S_SKT "sk""_test_""4eC39HqLyjWDarjtT1zdp7dc"
seed S_XB "xo""xb-""123456789012-abcdefABCDEF"
seed S_XP "xo""xp-""123456789012-abcdefABCDEF"
seed S_JWT "ey""JhbGciOiJIUzI1NiJ9.ey""JzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk"
seed S_PEM "-----BEGIN ""RSA PRIVATE KEY-----"
seed S_PEMP "-----BEGIN ""PGP PRIVATE KEY BLOCK-----"
seed S_OPS "op""s_$Z120"
seed S_GCS "GOC""SPX-$Z36"
seed S_GRT "1/""/0$Z36"
seed S_GAT "ya""29.$Z36"
seed S_GPAT "github""_pat_$Z36"
seed S_PEMD "-----BEGIN ""DSA PRIVATE KEY-----"
seed S_PEME "-----BEGIN ""ENCRYPTED PRIVATE KEY-----"
seed S_OBEG "-----BEGIN ""OPENSSH PRIVATE KEY-----"
seed S_OEND "-----END ""OPENSSH PRIVATE KEY-----"
seed S_REND "-----END ""RSA PRIVATE KEY-----"
seed S_OBODY "b3BlbnNzaC1rZXktdjEAAAAA"
# AWS's documented example key is the ONE exemption, which a clean commit may print: it is not in the set.
seed_exempt S_AWSX "AK""IAIOSFODNN7EXAMPLE"
# The pins: 21 seeded secrets and 1 exemption. A deleted seed line fails here, not as lost coverage.
leak_controls 21 1 || exit 2

# expect NAME WANT(0|1) PATTERN CMD... : run CMD, compare exit status, and require PATTERN in its
# output (PATTERN "-" = none).
expect() {
  name=$1; want=$2; pat=$3; shift 3
  V_RUN=$((V_RUN + 1))
  out=$("$@" 2>&1); rc=$?
  ok=1
  if [ "$want" = 0 ] && [ "$rc" -ne 0 ]; then ok=0; fi
  if [ "$want" = 1 ] && [ "$rc" -eq 0 ]; then ok=0; fi
  if [ "$pat" != "-" ] && ! printf '%s' "$out" | grep -qF -e "$pat"; then ok=0; fi
  out_clean "the output" "$out" || ok=0
  if [ "$ok" = 1 ]; then echo "PASS  $name (rc=$rc)"; else echo "FAIL  $name (rc=$rc, wanted $want, pattern '$pat', and no part of a seeded secret printed)"; fail=1; fi
  [ -n "$out" ] && echo "$out" | sed 's/^/      | /'
}
# expect_failed NAME PIN CMD... : the hook ERRORED. A non-zero exit alone is not enough: the output
# must say FAILED, must not be an ordinary pattern refusal, and must hold PIN, the seed's own
# diagnostic (the loader's message, the shell's error, or the child's status), so one seed cannot
# pass on another's failure. PIN "-" = none.
expect_failed() {
  name=$1; pin=$2; shift 2
  V_RUN=$((V_RUN + 1))
  out=$("$@" 2>&1); rc=$?
  ok=1
  [ "$rc" -ne 0 ] || ok=0
  printf '%s' "$out" | grep -qF -e "FAILED" || ok=0
  if printf '%s' "$out" | grep -qF -e "matching secret pattern"; then ok=0; fi
  if [ "$pin" != "-" ] && ! printf '%s' "$out" | grep -qF -e "$pin"; then ok=0; fi
  out_clean "the output" "$out" || ok=0
  if [ "$ok" = 1 ]; then echo "PASS  $name (rc=$rc)"; else echo "FAIL  $name (rc=$rc, wanted a non-zero exit saying FAILED, holding '$pin', not a pattern refusal, and no part of a seeded secret printed)"; fail=1; fi
  [ -n "$out" ] && echo "$out" | sed 's/^/      | /'
}
# expect_refused NAME PIN CMD... : an ordinary SECRET refusal. Non-zero, names a pattern, holds PIN,
# prints the remediation line, and does NOT say FAILED, so an error refusal cannot pass as one.
expect_refused() {
  name=$1; pin=$2; shift 2
  V_RUN=$((V_RUN + 1))
  out=$("$@" 2>&1); rc=$?
  ok=1
  [ "$rc" -ne 0 ] || ok=0
  printf '%s' "$out" | grep -qF -e "matching secret pattern" || ok=0
  printf '%s' "$out" | grep -qF -e "Remove the secret from the staged change" || ok=0
  if printf '%s' "$out" | grep -qF -e "FAILED"; then ok=0; fi
  if [ "$pin" != "-" ] && ! printf '%s' "$out" | grep -qF -e "$pin"; then ok=0; fi
  out_clean "the refusal" "$out" || ok=0
  if [ "$ok" = 1 ]; then echo "PASS  $name (rc=$rc)"; else echo "FAIL  $name (rc=$rc, wanted a secret refusal holding '$pin' and the remediation line, not FAILED, without a seeded secret)"; fail=1; fi
  [ -n "$out" ] && echo "$out" | sed 's/^/      | /'
}
commit() { "$REALGIT" commit -q -m "$1"; }
reset() { "$REALGIT" reset -q --hard HEAD; "$REALGIT" clean -qfd; mkdir -p src; }
add() { "$REALGIT" add -A; }
n=0
stage_harmless() { n=$((n + 1)); echo "harmless $n" >"src/h$n.txt"; add; }

# 0 seed, WITH THE HOOK LIVE and including every hook file and suite, so a hook that refuses its
# own source (or a suite that trips its own scan) fails here.
add; expect "seed commit (hook live, with the hooks and suites themselves) accepted" 0 - commit seed

# 1 clean commit
echo "a note with no secret" >src/note.md
add; expect "clean commit accepted" 0 - commit clean

# 2 secret check. The seeded secrets are declared at the top of this file and the leak helpers are
# sourced from test-leak.sh there.
# refuse_secret NAME FILE PATTERN-NAME SECRET: the commit is refused, the output names FILE and
# PATTERN-NAME, and the output never contains SECRET.
refuse_secret() {
  name=$1; file=$2; pname=$3; secret=$4
  V_RUN=$((V_RUN + 1))
  out=$("$REALGIT" commit -q -m "$name" 2>&1); rc=$?
  ok=1
  [ "$rc" -ne 0 ] || ok=0
  case "$out" in *"REFUSED: $file adds text matching secret pattern '$pname'"*) ;; *) ok=0 ;; esac
  case "$out" in *"$secret"*) ok=0; echo "      ! the refusal PRINTED the secret" ;; esac
  leaks_window "$out" "$secret"; leak_ok "the refusal" $? || ok=0
  case "$out" in *"Remove the secret from the staged change"*) ;; *) ok=0 ;; esac
  case "$out" in *FAILED*) ok=0 ;; esac
  if [ "$ok" = 1 ]; then echo "PASS  $name (rc=$rc)"; else echo "FAIL  $name (rc=$rc, wanted a secret refusal naming '$file' and '$pname', the remediation line, no FAILED, without the secret)"; fail=1; fi
  [ -n "$out" ] && echo "$out" | sed 's/^/      | /'
}
secret_case() { # NAME PATTERN-NAME SECRET FILE
  printf 'config line %s end\n' "$3" >"$4"; add
  refuse_secret "secret refused: $1" "$4" "$2" "$3"; reset
}
secret_case "AWS access key"         aws-access-key                  "$S_AWS" src/aws.rs
secret_case "GitHub PAT (ghp_)"      github-token                    "$S_GHP" src/gh.md
secret_case "GitHub token (gho_)"    github-token                    "$S_GHO" src/gho.md
secret_case "sk-live prefix"         stripe-key-prefix               "$S_SKL" src/sk1.rs
secret_case "sk-test prefix"         stripe-key-prefix               "$S_SKT" src/sk2.rs
secret_case "Slack xoxb prefix"      slack-token-prefix              "$S_XB"  src/sl1.rs
secret_case "Slack xoxp prefix"      slack-token-prefix              "$S_XP"  src/sl2.rs
secret_case "JWT"                    jwt                             "$S_JWT" src/jwt.md
secret_case "private-key header"     private-key-header              "$S_PEM" src/key.pem
secret_case "PGP private-key block"  private-key-header              "$S_PEMP" src/pgp.asc
secret_case "ops_ service-account token" ops-service-account-token "$S_OPS" src/ops.md
secret_case "Google client secret (GOCSPX-)" google-client-secret    "$S_GCS" src/gcs.md
secret_case "Google refresh token (1//0)"    google-refresh-token    "$S_GRT" src/grt.md
secret_case "Google access token (ya29.)"    google-access-token     "$S_GAT" src/gat.md
secret_case "GitHub fine-grained PAT"        github-fine-grained-pat "$S_GPAT" src/gpat.md
secret_case "DSA private-key header"         private-key-header      "$S_PEMD" src/dsa.pem
secret_case "ENCRYPTED private-key header"   private-key-header      "$S_PEME" src/enc.pem
# the service-account prefix has no left anchor: it must match after a JSON newline escape and after %3D
secret_case "ops_ after a literal backslash-n" ops-service-account-token "x\\n$S_OPS" src/ops2.md
secret_case "ops_ after %3D"                 ops-service-account-token "t%3D$S_OPS" src/ops3.md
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
  secret_case "sk-live after $label"             stripe-key-prefix    "x$esc$S_SKL" "src/sk-$e.md"
  secret_case "Slack xoxb after $label"          slack-token-prefix   "x$esc$S_XB"  "src/sl-$e.md"
  secret_case "Google refresh token after $label" google-refresh-token "x$esc$S_GRT" "src/grt-$e.md"
  secret_case "Google access token after $label" google-access-token  "x$esc$S_GAT" "src/gat-$e.md"
done
# file names that git quotes or that are not ASCII print intact
secret_case "non-ASCII file name"            aws-access-key "$S_AWS" "src/caf$(printf '\303\251').md"
secret_case "file name holding a newline"    aws-access-key "$S_AWS" "src/a
b.md"

# AWS's documented example key is the ONLY exemption, and only that exact string
printf 'k=%s\n' "$S_AWSX" >src/example.md; add
expect "AWS documented example key accepted" 0 - commit example
printf 'k=%s and %s\n' "$S_AWSX" "$S_AWS" >src/example2.md; add
refuse_secret "a real key beside the example key is still refused" src/example2.md aws-access-key "$S_AWS"; reset

# The empty OpenSSH block is NOT exempt: its header matches like any other key header.
printf 'x %s%s y\n' "$S_OBEG" "$S_OEND" >src/oempty.md; add
refuse_secret "the empty OpenSSH block is refused (no exemption)" src/oempty.md private-key-header "$S_OBEG"; reset
printf 'k=%s%s%s\n' "$S_OBEG" "$S_OBODY" "$S_OEND" >src/obody.md; add
refuse_secret "OpenSSH BEGIN, a body, END on one line refused" src/obody.md private-key-header "$S_OBODY"; reset
printf 'k=%s\n' "$S_OBEG" >src/olone.md; add
refuse_secret "a lone OpenSSH BEGIN label refused" src/olone.md private-key-header "$S_OBEG"; reset
printf '%s%s\n' "$S_PEM" "$S_REND" >src/rsa-adj.md; add
refuse_secret "RSA labels adjacent are refused" src/rsa-adj.md private-key-header "$S_PEM"; reset

# NUL byte earlier on the same line: macOS awk truncates a line at a NUL
printf 'x\000y k=%s\n' "$S_AWS" >src/nul.bin; add
refuse_secret "secret after a NUL byte on the same line" src/nul.bin aws-access-key "$S_AWS"; reset

# typechange: a tracked symlink replaced by a regular file holding a secret (status T)
ln -s note.md src/lnk; add
expect "symlink fixture commit accepted" 0 - commit lnk
rm src/lnk; printf 'k=%s\n' "$S_AWS" >src/lnk; add
refuse_secret "typechange symlink-to-file holding a secret" src/lnk aws-access-key "$S_AWS"; reset

# a -diff / binary attribute must not hide the content (kills a hook that drops --text)
printf '*.md -diff\n' >.gitattributes; printf 'k=%s\n' "$S_AWS" >src/attr.md; add
refuse_secret "secret under a -diff attribute" src/attr.md aws-access-key "$S_AWS"; reset
printf '*.md binary\n' >.gitattributes; printf 'k=%s\n' "$S_AWS" >src/attr.md; add
refuse_secret "secret under a binary attribute" src/attr.md aws-access-key "$S_AWS"; reset

# the refusal names EVERY offending file, and a secret in one file of several is still found
printf 'fine\n' >src/fine.md
printf 'k=%s\n' "$S_AWS" >src/one.rs
printf 'k=%s\n' "$S_GHP" >src/two.rs
add; refuse_secret "second file of three is named" src/two.rs github-token "$S_GHP"
out=$("$REALGIT" commit -q -m e 2>&1)
printf '%s' "$out" | grep -qF "src/one.rs" && printf '%s' "$out" | grep -qF "aws-access-key" && out_clean "the output" "$out" \
  && echo "PASS  every offending file is named, and no seeded secret is printed" || { echo "FAIL  every offending file is named, and no seeded secret is printed"; fail=1; }
reset

# a secret on a line the commit does not ADD is not a new secret: deleting one must be possible.
# The seed commit goes in with --no-verify on purpose: it is the leak being removed.
printf 'k=%s\n' "$S_AWS" >src/old.md; add; "$REALGIT" commit -q -m leak --no-verify
printf 'k=removed\n' >src/old.md; add
expect "removing a committed secret is accepted" 0 - commit unleak
printf 'k=removed\nnew line\n' >src/old.md; add
expect "context/removed secret lines are not rescanned: edit nearby accepted" 0 - commit nearby

# near-misses that must NOT trip: identifier boundary, short key, short ops_ word
printf 'task_live_run xoxo-ish ops_pipeline_config_name AKIA-short ghp_short\n' >src/near.md; add
expect "lookalikes (task_live_, short ops_ identifier) accepted" 0 - commit near

# the same lookalikes straight after an escape, where the text is not a token; then an n, r, t or 3D
# with no backslash or percent sign before it, which is an ordinary part of an identifier
{
  for esc in '\n' '\r' '\t' '%3D'; do
    printf 'x%stask_live_x x%stask_test_x x%srisk_test_x\n' "$esc" "$esc" "$esc"
    printf 'x%sfooxoxb-x x%sfoo1//0%s x%smaya29.%s\n' "$esc" "$esc" "$Z36" "$esc" "$Z36"
  done
  printf 'nsk_live_x rsk_live_x tsk_test_x 3Dsk_live_x nxoxb-x 3Dxoxp-x\n'
  printf 'n1//0%s 3D1//0%s nya29.%s 3Dya29.%s\n' "$Z36" "$Z36" "$Z36" "$Z36"
  # a backslash before a letter that is no escape, and a backslash-u with too few hex digits
  printf '%s\n' 'x\dsk_live_x x\u00sk_live_x' 'x\dxoxb-x x\u00xoxb-x'
  printf '%s\n' "x\\d1//0$Z36 x\\u001//0$Z36" "x\\dya29.$Z36 x\\u00ya29.$Z36"
} >src/near-esc.md; add
expect "lookalikes after an escape, and without the backslash or percent sign, accepted" 0 - commit near-esc

# environment perturbations that must not open the gate
printf 'k=%s\n' "$S_AWS" >src/env.md; add
expect_refused "GREP_OPTIONS=-v does not invert the check" "aws-access-key" env GREP_OPTIONS=-v "$REALGIT" commit -q -m e
reset
# The file's first path component is `b/`, so a hook that dropped --src-prefix/--dst-prefix would
# strip it under diff.noprefix (naming env.md) or leave an i/ prefix under diff.mnemonicPrefix.
mkdir -p b; printf 'k=%s\n' "$S_AWS" >b/env.md; add
expect_refused "diff.noprefix keeps the full file name in the message" "REFUSED: b/env.md adds" "$REALGIT" -c diff.noprefix=true commit -q -m e
expect_refused "diff.mnemonicPrefix keeps the full file name in the message" "REFUSED: b/env.md adds" "$REALGIT" -c diff.mnemonicPrefix=true commit -q -m e
reset

# LC_ALL=C is forced by the hook: without it a UTF-8 caller makes BSD sed reject a high byte and the
# hook refuse binary content. Control first: if this machine's sed accepts the byte under UTF-8 the
# case below cannot fail here, and that is stated rather than passed over.
printf '\377\n' | env LC_ALL=en_US.UTF-8 sed -e 's/a/b/' >/dev/null 2>&1; utf_rc=$?
if [ "$utf_rc" -ne 0 ]; then echo "PASS  control: sed rejects a 0xFF byte under a UTF-8 locale on this machine"; else echo "NOTE  control: sed accepts a 0xFF byte under a UTF-8 locale here, so the LC_ALL case below cannot fail on this machine"; fi
printf 'x\000y\377 fine\n' >src/bin.dat; add
expect "binary content (a NUL and a 0xFF byte) accepted under a UTF-8 caller" 0 - env LC_ALL=en_US.UTF-8 "$REALGIT" commit -q -m bin
reset

# 3 fail closed: an error INSIDE the secret check refuses and says FAILED (grep is the scanner)
stage_harmless
mkdir -p "$T/shims/grep" "$T/shims/cat"; printf '#!/bin/sh\nexit 3\n' >"$T/shims/grep/grep"; chmod +x "$T/shims/grep/grep"
expect_failed "scanner (grep) failure refused as FAILED (the hook's own error exit, 2)" "rc=2)" env PATH="$T/shims/grep:$PATH" "$REALGIT" commit -q -m e
# the pattern loader failing must refuse too (cat is the loader's one external command)
printf '#!/bin/sh\nexit 3\n' >"$T/shims/cat/cat"; chmod +x "$T/shims/cat/cat"
expect_failed "pattern-loader (cat) failure refused as FAILED (the hook's own error exit, 2)" "rc=2)" env PATH="$T/shims/cat:$PATH" "$REALGIT" commit -q -m e
# the scrub (sed) failing must refuse too: `|| true` on the scrub call would hand the scanner an empty
# file and pass the commit. The shim fails only on the scrub's own expression.
mkdir -p "$T/shims/scrub"
printf '#!/bin/sh\ncase "$*" in *"exempt-aws-example"*) exit 3 ;; esac\nexec %s "$@"\n' "$(command -v sed)" >"$T/shims/scrub/sed"; chmod +x "$T/shims/scrub/sed"
expect_failed "scrub (sed) failure refused as FAILED" "rc=3)" env PATH="$T/shims/scrub:$PATH" "$REALGIT" commit -q -m e
# (A git shim would be bypassed: git prepends its own exec-path to the hook's PATH. awk is not.)
# Each shim fails ONLY when the command's arguments hold its marker, then defers to the real
# command, so each step's own failure path is pinned and one step's failure cannot mask another's.
step_shim() { # DIR COMMAND MARKER EXIT-STATUS
  mkdir -p "$1"
  printf '#!/bin/sh\ncase "$*" in *"%s"*) exit %s ;; esac\nexec %s "$@"\n' "$3" "$4" "$(command -v "$2")" >"$1/$2"
  chmod +x "$1/$2"
}
step_shim "$T/shims/extract" awk "OWNER" 3
expect_failed "extraction awk failure refused as FAILED" "rc=3)" env PATH="$T/shims/extract:$PATH" "$REALGIT" commit -q -m e
step_shim "$T/shims/join" awk "want[" 3
reset
printf 'k=%s\n' "$S_AWS" >src/j.md; add
expect_failed "join awk failure (on a real hit) refused as FAILED" "rc=3)" env PATH="$T/shims/join:$PATH" "$REALGIT" commit -q -m e
reset
# Status 12 is the child's all-clear status, so it is not reserved: a step that fails with exactly 12
# exits the child with 12 through errexit. The parent must still refuse, because the all-clear
# token was never printed.
stage_harmless
step_shim "$T/shims/extract12" awk "OWNER" 12
expect_failed "the extraction awk step failing with exactly status 12 is refused as FAILED" "rc=12)" env PATH="$T/shims/extract12:$PATH" "$REALGIT" commit -q -m e
step_shim "$T/shims/scrub12" sed "exempt-aws-example" 12
expect_failed "the scrub (sed) step failing with exactly status 12 is refused as FAILED" "rc=12)" env PATH="$T/shims/scrub12:$PATH" "$REALGIT" commit -q -m e
reset
# The token must come after the LAST step that can fail with a pass-through status, and the steps
# after the scrub run only on a real hit, so each is seeded with 12 on one: a token printed any
# earlier would let a secret through when one of these fails with 12.
printf 'k=%s\n' "$S_AWS" >src/j12.md; add
step_shim "$T/shims/join12" awk "want[" 12
expect_failed "the join awk step failing with exactly status 12 (on a real hit) is refused as FAILED" "rc=12)" env PATH="$T/shims/join12:$PATH" "$REALGIT" commit -q -m e
step_shim "$T/shims/cut12" cut "-f1" 12
expect_failed "the cut step failing with exactly status 12 (on a real hit) is refused as FAILED" "rc=12)" env PATH="$T/shims/cut12:$PATH" "$REALGIT" commit -q -m e
step_shim "$T/shims/sort12" sort "-u" 12
expect_failed "the sort step failing with exactly status 12 (on a real hit) is refused as FAILED" "rc=12)" env PATH="$T/shims/sort12:$PATH" "$REALGIT" commit -q -m e
step_shim "$T/shims/tr12" tr "001" 12
expect_failed "the file-name tr step failing with exactly status 12 (on a real hit) is refused as FAILED" "rc=12)" env PATH="$T/shims/tr12:$PATH" "$REALGIT" commit -q -m e
reset

# 4 seeded error cases: each makes the hook's OWN work fail, and the commit must be refused with
# FAILED and the seed's own diagnostic. After each, the seed is undone, restore_table checks the
# table is byte-identical to the good one, and the same staged change must be ACCEPTED, so the
# refusal is shown to come from the seed and not from the setup.
pc_table=.githooks/secret-patterns.sh
good_table=$T/table.good
cp "$pc_table" "$good_table"
restore_table() {
  [ ! -e "$pc_table" ] || chmod u+rw "$pc_table" || { echo "FAIL  restore: chmod of the table failed"; fail=1; }
  cp "$good_table" "$pc_table" && cmp -s "$good_table" "$pc_table" || { echo "FAIL  restore: the table is not back to the good copy"; fail=1; }
}
seed_undone() { expect "control: seed undone, the same staged change is accepted" 0 - commit control; }

rm "$pc_table"
stage_harmless
expect_failed "seed: pattern table removed" "No such file" "$REALGIT" commit -q -m e
restore_table
seed_undone

# a table whose every pattern line is commented out: a comment line is refused
sed -e '/\${TAB}/s/^/# /' "$good_table" >"$pc_table"
grep -q '^# aws-access-key' "$pc_table" && ! grep -q '^aws-access-key' "$pc_table" \
  && echo "PASS  control: the comments-only seed commented out the pattern lines" \
  || { echo "FAIL  control: the comments-only seed did not comment out the pattern lines"; fail=1; }
stage_harmless
expect_failed "seed: comments-only table (every pattern commented out)" "is a comment" "$REALGIT" commit -q -m e
restore_table
seed_undone

# a table that prints nothing at all
sed -e '/\${TAB}/d' "$good_table" >"$pc_table"
stage_harmless
expect_failed "seed: table with no pattern lines (zero patterns)" "holds no patterns" "$REALGIT" commit -q -m e
restore_table
seed_undone

stage_harmless   # before the chmod: `git add -A` cannot read an unreadable tracked file
chmod 000 "$pc_table"
if [ -r "$pc_table" ]; then
  echo "FAIL  seed: unreadable table could not be made unreadable (running as a user that reads anything?)"; fail=1
else
  expect_failed "seed: unreadable pattern table" "Permission denied" "$REALGIT" commit -q -m e
fi
restore_table
seed_undone

# one malformed pattern among valid ones. Control first: this machine's grep must reject it, with
# status 2 even on an empty input, else the seed proves nothing.
printf 'x\n' >"$T/bad.in"
grep -E -e '(' "$T/bad.in" >/dev/null 2>&1; bad_rc=$?
if [ "$bad_rc" -eq 2 ]; then echo "PASS  control: grep -E rejects the malformed pattern with status 2"; else echo "FAIL  control: grep -E on a malformed pattern exited $bad_rc, not 2; the seed proves nothing"; fail=1; fi
awk '/^PATTERNS$/ && !d { print "broken${TAB}("; d = 1 } { print }' "$good_table" >"$pc_table"
stage_harmless
expect_failed "seed: one malformed pattern" "rc=2)" "$REALGIT" commit -q -m e
restore_table
seed_undone

# a table line with no TAB, which would otherwise read as an empty pattern matching everything
awk '/^PATTERNS$/ && !d { print "no-tab-here"; d = 1 } { print }' "$good_table" >"$pc_table"
stage_harmless
expect_failed "seed: a table line with no pattern" "lacks a name" "$REALGIT" commit -q -m e
restore_table
seed_undone

# a table that exits the child by itself, with status 0 and then with status 12: neither is an
# all-clear, whatever the platform's trap behaviour, because the all-clear token is never printed.
{ cat "$good_table"; echo 'exit 0'; } >"$pc_table"
stage_harmless
expect_failed "seed: a table that exits the check with status 0" "rc=0)" "$REALGIT" commit -q -m e
restore_table
seed_undone
{ cat "$good_table"; echo 'exit 12'; } >"$pc_table"
stage_harmless
expect_failed "seed: a table that exits the check with status 12" "rc=12)" "$REALGIT" commit -q -m e
restore_table
seed_undone

# a staged-diff read that fails. diff.orderFile is read only by a diff, not by commit itself, so it
# fails the hook's git diff alone. With `set -e` removed the failed diff would leave empty input and
# the hook would ALLOW: this kills that.
stage_harmless
expect_failed "seed: failing staged-diff read" "rc=128)" "$REALGIT" -c diff.orderFile=/nonexistent/x commit -q -m e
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

# A redirect that fails is not "no match". $tmp/hit is a directory, so nothing can be written to it.
mktemp_shim "$T/shims/hit" "mkdir \"$T/work/hit\""
# Each staged secret gets its own file, so a commit that wrongly goes through leaves the next seed
# with something to commit. Only that file is staged: a damaged table must not be.
lost=0
unstage() { "$REALGIT" reset -q; rm -f "src/lost$lost.md"; }
stage_lost() { lost=$((lost + 1)); printf 'k=%s\n' "$1" >"src/lost$lost.md"; "$REALGIT" add "src/lost$lost.md"; }
# On dash this seed cannot fail: a failed redirect there returns 2, which was already refused.
stage_lost "$S_GHP"
expect_failed "seed: the hit file cannot be written, on a real hit" "rc=2)" env PATH="$T/shims/hit:$PATH" "$REALGIT" commit -q -m e
unstage
stage_harmless
expect "control: the hit file cannot be written, a clean change is accepted (no write without a match)" 0 - env PATH="$T/shims/hit:$PATH" "$REALGIT" commit -q -m control

# The loader's own loop: the table file can be written but not read.
# This one cannot fail on either shell without the count check: `|| return 1` already catches the
# failed redirect. It pins that.
mktemp_shim "$T/shims/noread" ": >\"$T/work/patterns\" && chmod 200 \"$T/work/patterns\""
stage_lost "$S_GHP"
expect_failed "seed: the loader cannot read the table it wrote" "rc=2)" env PATH="$T/shims/noread:$PATH" "$REALGIT" commit -q -m e

# The pattern loop: the loaded table is lost, whole or in part, between the loader and the loop.
lose_table() { # COMMAND run on the loaded file
  { sed 's/^secret_load_table() {$/real_load_table() {/' "$good_table"; printf 'secret_load_table() { real_load_table "$1" && %s; }\n' "$1"; } >"$pc_table"
}
# bash as sh carries on to the count check; dash stops at the redirect. Both name the file.
# Only the cut-short seed below can fail on dash: dash refuses a lost file by itself.
lose_table 'rm "$1"'
expect_failed "seed: the loaded table is gone before the pattern loop" "patterns: No such file" "$REALGIT" commit -q -m e
unstage; stage_lost "$S_GHP"
lose_table 'head -n 1 "$1" >"$1.one" && mv "$1.one" "$1"'
expect_failed "seed: the loaded table is cut short before the pattern loop" "checked 1 of " "$REALGIT" commit -q -m e
restore_table
expect_refused "control: seed undone, the same staged change is refused by its pattern" "github-token" "$REALGIT" commit -q -m control

# The loop that names the offending files: its input is lost after it is sorted.
unstage; stage_lost "$S_GHP"
# On dash this seed cannot fail either: the failed redirect ends the check by itself.
mktemp_shim "$T/shims/nowho" ":"
printf '#!/bin/sh\n%s "$@" && rm "%s"\n' "$(command -v sort)" "$T/work/who" >"$T/shims/nowho/sort"; chmod +x "$T/shims/nowho/sort"
expect_failed "seed: the list of offending files is gone before it is read" "rc=2)" env PATH="$T/shims/nowho:$PATH" "$REALGIT" commit -q -m e
unstage

# A damaged table is refused whole. The first three each switch off the AWS pattern.
CR=$(printf '\r')
dead_seed() { # NAME PIN SED-SCRIPT
  sed -e "$3" "$good_table" >"$pc_table"
  cmp -s "$good_table" "$pc_table" && { echo "FAIL  control: the seed '$1' changed nothing"; fail=1; }
  stage_lost "$S_AWS"
  expect_failed "seed: $1" "$2" "$REALGIT" commit -q -m e
  restore_table
  expect_refused "control: seed undone, the same staged change is refused by its pattern" "aws-access-key" "$REALGIT" commit -q -m control
  unstage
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
no_final_newline "$pc_table"
stage_lost "$S_OPS"
expect_failed "seed: a table with no final newline" "checked " "$REALGIT" commit -q -m e
restore_table
expect_refused "control: seed undone, the same staged change is refused by its pattern" "ops-service-account-token" "$REALGIT" commit -q -m control
unstage
inert_seed() { # NAME PIN LINE-to-insert-before-the-first-pattern
  awk -v line="$3" '/^aws-access-key/ && !d { print line; d = 1 } { print }' "$good_table" >"$pc_table"
  stage_harmless
  expect_failed "seed: $1" "$2" "$REALGIT" commit -q -m e
  restore_table
  seed_undone
}
inert_seed "a blank line in the table" "is blank" ""
inert_seed "a whitespace-only line in the table" "is blank" "   "
inert_seed "an indented comment in the table" "starts with whitespace" "  # off"

# 5 the mode guard, against scratch repositories: git silently skips a hook that is not executable.
mk_modes() { # DIR PRE-MODE(+x|-x|none) MSG-MODE(+x|-x|none) EXTRA(yes|no)
  rm -rf "$1"; mkdir -p "$1/.githooks"
  "$REALGIT" -C "$1" init -q .
  for h in pre-commit:"$2" commit-msg:"$3"; do
    name=${h%%:*}; mode=${h#*:}
    [ "$mode" = none ] && continue
    printf '#!/bin/sh\nexit 0\n' >"$1/.githooks/$name"
    "$REALGIT" -C "$1" add ".githooks/$name"
    "$REALGIT" -C "$1" update-index --chmod="$mode" ".githooks/$name"
  done
  printf 'x\n' >"$1/.githooks/secret-patterns.sh"; "$REALGIT" -C "$1" add .githooks/secret-patterns.sh
  if [ "$4" = yes ]; then printf 'x\n' >"$1/.githooks/stray"; "$REALGIT" -C "$1" add .githooks/stray; fi
}
mk_modes "$T/m1" +x +x no
expect "mode guard: both hooks 100755 passes" 0 "PASS  index mode of pre-commit" sh "$here/check-hook-modes.sh" "$T/m1"
mk_modes "$T/m2" -x +x no
expect "mode guard: pre-commit at 100644 fails" 1 "FAIL  index mode of pre-commit is 100644" sh "$here/check-hook-modes.sh" "$T/m2"
mk_modes "$T/m3" +x -x no
expect "mode guard: commit-msg at 100644 fails" 1 "FAIL  index mode of commit-msg is 100644" sh "$here/check-hook-modes.sh" "$T/m3"
mk_modes "$T/m4" +x none no
expect "mode guard: an untracked commit-msg fails" 1 "FAIL  commit-msg is not tracked" sh "$here/check-hook-modes.sh" "$T/m4"
mk_modes "$T/m5" +x +x yes
expect "mode guard: an unclassified tracked file fails" 1 "FAIL  unclassified tracked file" sh "$here/check-hook-modes.sh" "$T/m5"
rm -rf "$T/m6"; mkdir "$T/m6"; "$REALGIT" -C "$T/m6" init -q .
expect "mode guard: no tracked files under the hooks directory fails" 1 "FAIL  hook modes: no tracked files" sh "$here/check-hook-modes.sh" "$T/m6"
# 6 drift: SECURITY.md lists the table's families as the covered ones, a closed list. The names in
# the pattern table (the text before the TAB marker inside the heredoc) must equal the backticked
# names between the "What the table covers" line and the "Every other credential class" line. Zero
# names on either side is a failure, so a moved marker or a missing file cannot pass as equal.
drift_check() { # TABLE SECURITY-DOC
  t_names=$(awk '/^PATTERNS$/ { on = 0 } on { i = index($0, "${TAB}"); if (i > 1) print substr($0, 1, i - 1) } /cat <<PATTERNS$/ { on = 1 }' "$1" 2>/dev/null | sort)
  d_names=$(awk '/What the table covers/ { on = 1; next } /Every other credential class/ { on = 0 } on' "$2" 2>/dev/null | grep -o '`[a-z0-9-]*`' | tr -d '`' | sort)
  if [ -z "$t_names" ] || [ -z "$d_names" ]; then
    echo "FAIL  drift: extracted no names (table: $(printf '%s' "$t_names" | wc -l | tr -d ' ') newline(s), document: $(printf '%s' "$d_names" | wc -l | tr -d ' ') newline(s)); the markers or a file are missing"; fail=1
  elif [ "$t_names" = "$d_names" ]; then
    echo "PASS  drift: the table's families equal SECURITY.md's covered list ($(printf '%s\n' "$t_names" | wc -l | tr -d ' ') names)"
  else
    echo "FAIL  drift: the table and SECURITY.md's covered list differ"; fail=1
    printf '%s\n' "$t_names" >"$T/drift.table"; printf '%s\n' "$d_names" >"$T/drift.doc"
    diff "$T/drift.table" "$T/drift.doc" | sed 's/^/      | /'
  fi
}
drift_check "$here/secret-patterns.sh" "$here/../SECURITY.md"

# every verdict helper call ran: an undefined or misspelt one returns 127 and prints nothing
verdicts_end 139 || fail=1

# the hooks as shipped: runs even under --no-install-check (git skips a non-executable hook silently)
sh "$here/check-hook-modes.sh" || fail=1

cd "$here" || exit 2
if [ "${1:-}" != "--no-install-check" ]; then install_check; fi
exit $fail
