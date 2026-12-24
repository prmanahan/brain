# The leak check the test-*.sh suites share. SOURCED, never executed (100644, like hooks-path.sh);
# the hooks do not source it. Needs $here (the directory of the suite) set by the sourcing suite.
#
# What it guards: a suite seeds fake secrets and asserts that the output it judges prints no
# 8-character window of one. Which secrets a call judges is the caller's: out_clean judges the
# whole set, and the suite helpers built on it do too; refuse_secret and check (the suites' own
# helpers, not this file's) judge only the one `secret` argument they are passed, through
# leaks_window, so a different seeded secret printed there is not seen by them. Every status
# here is three-valued, and a caller passes ONLY on the helper's explicit "clean" (1):
#   0 = a leak, 1 = clean, 2 = cannot judge (empty output, an empty set, a secret under 8 characters).
# A helper that is undefined (127) or crashes is therefore a failure, not a pass. The one exception is
# out_clean, which passes an EMPTY output, and only when leaks_any ran and said 2 (printing nothing
# is clean; an undefined helper still says 127 and fails).
#
# The secret set is built by construction, never by scanning the suite's text: every seeded secret is
# declared through `seed NAME VALUE`, which validates both and adds the value to SECRETS in the same
# step, so nothing a suite seeds sits outside the set. The one exemption (AWS's documented example
# key, which a clean commit may print) goes through `seed_exempt`, which does not add it and proves
# it is the hook's own exemption. The sourcing suite then calls `leak_controls`, before its first
# scenario, and ends with `verdicts_end`.

SECRETS=""          # the seeded secrets, one per line
SEED_NAMES=" "      # every declared name, seeded or exempt, space-delimited
SEED_COUNT=0
EXEMPT_COUNT=0
V_RUN=0             # incremented by every verdict helper in a suite; compared by verdicts_end
# What the table's one scrub (secret_scrub, in secret-patterns.sh) writes in place of the exemption.
EXEMPT_MARKER='<exempt-aws-example>'

# leaks_window OUT SECRET : 0 = an 8-character window of SECRET appears in OUT (a leak); 1 = none
# does (clean); 2 = cannot judge (OUT empty, or SECRET shorter than 8 characters). The whole secret
# is not the only breach: a refusal that printed a masked or truncated preview leaks too, and one
# 8-character window of it is enough to show that.
leaks_window() {
  [ -n "$1" ] || return 2
  _r=$2
  [ "${#_r}" -ge 8 ] || return 2
  while [ "${#_r}" -ge 8 ]; do
    _rest=${_r#????????}
    _w=${_r%"$_rest"}
    case "$1" in *"$_w"*) return 0 ;; esac
    _r=${_r#?}
  done
  return 1
}
# leaks_any OUT : leaks_window over every secret in SECRETS. 0 = some secret leaks; 1 = none does;
# 2 = cannot judge (OUT empty, SECRETS empty, or a member could not be judged).
leaks_any() {
  [ -n "$1" ] && [ -n "$SECRETS" ] || return 2
  while IFS= read -r _s; do
    leaks_window "$1" "$_s"; _lw=$?
    [ "$_lw" -eq 1 ] || return "$_lw"
  done <<EOF_SECRETS
$SECRETS
EOF_SECRETS
  return 1
}
# leak_ok WHAT STATUS : the verdict on a leak helper's status. Only 1 (clean) passes: 0 is a leak and
# anything else (2, 127, a crash) is a check that did not run, which is a failure and is said so.
leak_ok() {
  case $2 in
    1) return 0 ;;
    0) echo "      ! $1 PRINTED part of a seeded secret (an 8-character window)" ;;
    *) echo "      ! $1: the leak check could not judge (status $2), which counts as a failure" ;;
  esac
  return 1
}
# out_clean WHAT OUT : OUT is judged against every seeded secret. An empty OUT printed nothing, so it
# is clean, but only when leaks_any ran and said 2: an undefined helper (127) still fails.
out_clean() {
  leaks_any "$2"; _oc=$?
  if [ "$_oc" -eq 2 ] && [ -z "$2" ]; then return 0; fi
  leak_ok "$1" "$_oc"
}

# seed_bad WHAT WHY : a declaration that cannot be accepted ends the suite with status 2.
seed_bad() { echo "FAIL  declaring $1: $2"; exit 2; }
# seed_valid NAME VALUE : NAME is S_ then letters, digits or underscores (any such name, underscores
# and lowercase included) and not yet declared; VALUE is one line of at least 8 characters.
seed_valid() {
  case $1 in S_*) ;; *) seed_bad "'$1'" "the name must start with S_" ;; esac
  case ${1#S_} in ""|*[!A-Za-z0-9_]*) seed_bad "'$1'" "the name holds characters outside A-Z a-z 0-9 _" ;; esac
  case "$SEED_NAMES" in *" $1 "*) seed_bad "$1" "already declared" ;; esac
  [ -n "$2" ] || seed_bad "$1" "the value is empty"
  case $2 in *"
"*) seed_bad "$1" "the value holds a newline (the set is one secret per line)" ;; esac
  [ "${#2}" -ge 8 ] || seed_bad "$1" "the value is under 8 characters, so the leak check cannot judge it"
}
# seed NAME VALUE : declare a secret. Sets NAME to VALUE and adds VALUE to SECRETS, in one step.
seed() {
  [ $# -eq 2 ] || seed_bad "a secret" "seed takes exactly NAME VALUE"
  seed_valid "$1" "$2"
  eval "$1=\$2"
  SECRETS=${SECRETS:+$SECRETS
}$2
  SEED_NAMES="$SEED_NAMES$1 "
  SEED_COUNT=$((SEED_COUNT + 1))
}
# seed_exempt NAME VALUE : declare the one exemption. Sets NAME to VALUE and does NOT add it to the
# set. Two proofs, both from the table in $here, which is sourced in a subshell so its TAB variable
# and functions never reach the suite: the RAW value matches a table pattern (so it would be refused
# but for the scrub), and `secret_scrub` turns it into exactly EXEMPT_MARKER. The first stops the
# marker literal being declared as the exemption (the scrub leaves it unchanged, and it matches no
# pattern). At most one per suite, and the suite pins the count in leak_controls. No new exemption
# is added here: the table's scrub defines it.
seed_exempt() {
  [ $# -eq 2 ] || seed_bad "an exemption" "seed_exempt takes exactly NAME VALUE"
  [ "$EXEMPT_COUNT" -eq 0 ] || seed_bad "$1" "a second exemption; the table has exactly one"
  seed_valid "$1" "$2"
  [ -r "$here/secret-patterns.sh" ] || seed_bad "$1" "the pattern table $here/secret-patterns.sh cannot be read, so the exemption cannot be proven"
  _hit=$( ( . "$here/secret-patterns.sh" || exit 1
    secret_patterns | while IFS="$TAB" read -r _n _re; do
      printf '%s\n' "$2" | grep -Eq -e "$_re" && { printf '%s' "$_n"; break; }
    done ) 2>/dev/null )
  [ -n "$_hit" ] || seed_bad "$1" "the raw value matches no pattern in the table (or the table did not load), so the scrub is not what stops it being refused, and it is not the hook's exemption"
  _ex=$( ( . "$here/secret-patterns.sh" && printf '%s' "$2" | secret_scrub ) 2>/dev/null )
  [ "$_ex" = "$EXEMPT_MARKER" ] || seed_bad "$1" "the table loaded, but its scrub does not turn the value into exactly $EXEMPT_MARKER (or secret_scrub is not defined), so it is not the hook's exemption"
  eval "$1=\$2"
  SEED_NAMES="$SEED_NAMES$1 "
  EXEMPT_COUNT=$((EXEMPT_COUNT + 1))
}

# ctl_bad WHY : a positive control that did not read as wanted ends the suite with status 2.
ctl_bad() { echo "FAIL  control: $1; the suite cannot tell a leak from a pass"; exit 2; }
# ctl_is WHAT WANT GOT : the status of a helper run on a known input is the wanted one.
ctl_is() { [ "$3" -eq "$2" ] || ctl_bad "$1 returned $3, wanted $2"; }
# leak_uses : the USE side of the declared set. Reads the sourcing suite's own text ($here/${0##*/}:
# $0 is the suite, and the suite has cd'd, so $here is the stable half) and checks it AGAINST the
# declared SEED_NAMES; it never derives the set from it. Every `$S_NAME` and `${S_NAME` use (NAME
# as in seed: S_ then A-Za-z0-9_) must name a declared member (seeded or the exempt one), else a
# misspelt name expands to nothing and an accept scenario passes on an empty string. Every `S_NAME=`
# assignment outside a seed or seed_exempt line bypasses seed and is refused. Positive control: the
# scan must find at least one use, or it is not reading the suite. A bare read of the suite is all
# this does; it is not a parse of the shell, so `read S_X`, eval and a name built by concatenation
# are not seen. No `set -u`: on the macOS /bin/sh a violation under an EXIT trap exits 0.
leak_uses() {
  _suite="$here/${0##*/}"
  [ -r "$_suite" ] || ctl_bad "the sourcing suite $_suite cannot be read, so the uses of seeded names cannot be reconciled"
  _uses=$(grep -oE '\$\{?S_[A-Za-z0-9_]+' "$_suite"); _grc=$?
  [ "$_grc" -le 1 ] || ctl_bad "reading the uses of seeded names in $_suite failed (grep status $_grc)"
  [ -n "$_uses" ] || ctl_bad "the scan found no use of a seeded name in $_suite, so it is not reading the suite"
  _nuse=0
  while IFS= read -r _u; do
    _u=${_u#\$}
    _u=${_u#\{}
    _nuse=$((_nuse + 1))
    case "$SEED_NAMES" in *" $_u "*) ;; *) ctl_bad "the suite uses \$$_u, which is not a declared name (a misspelling expands to nothing)" ;; esac
  done <<EOF_USES
$_uses
EOF_USES
  [ "$_nuse" -ge 1 ] || ctl_bad "the loop over the uses of seeded names ran on none"
  _nonseed=$(grep -vE '^[[:space:]]*seed(_exempt)?[[:space:]]' "$_suite"); _grc=$?
  [ "$_grc" -le 1 ] || ctl_bad "reading the non-seed lines of $_suite failed (grep status $_grc)"
  _asg=$(printf '%s\n' "$_nonseed" | grep -E '(^|[^A-Za-z0-9_$])S_[A-Za-z0-9_]+='); _grc=$?
  [ "$_grc" -le 1 ] || ctl_bad "scanning $_suite for a raw S_ assignment failed (grep status $_grc)"
  [ -z "$_asg" ] || ctl_bad "the suite assigns an S_ name outside seed or seed_exempt (it would sit outside the leak set)"
}
# leak_controls WANT-SECRETS WANT-EXEMPT : the pinned counts, then the helpers run on known inputs.
# The counts are literals in the suite, so a deleted seed line fails here and not as a quiet loss of
# coverage. The helpers are judged against EVERY member (not the first), at every position in a set,
# and on both sides of the 8-character boundary, so a leaks_any that judged one line, or a
# leaks_window that matched only the whole secret, exits 2. Call it before the first scenario.
leak_controls() {
  [ $# -eq 2 ] || ctl_bad "leak_controls takes the pinned secret count and exempt count"
  [ "$SEED_COUNT" -eq "$1" ] || ctl_bad "$SEED_COUNT secrets seeded, the suite pins $1"
  [ "$EXEMPT_COUNT" -eq "$2" ] || ctl_bad "$EXEMPT_COUNT exemptions declared, the suite pins $2"
  [ "$SEED_COUNT" -ge 1 ] && [ -n "$SECRETS" ] || ctl_bad "the secret set is empty"
  _lines=$(printf '%s\n' "$SECRETS" | wc -l | tr -d ' ')
  [ "$_lines" -eq "$SEED_COUNT" ] || ctl_bad "the set holds $_lines lines for $SEED_COUNT seeded secrets"
  _pad1="#pad-one#pad#"
  _pad2="#pad-two#pad#"
  _clean="a clean line with no secret in it"
  _nm=0
  _noff=0
  _ntail=0
  while IFS= read -r _m; do
    _nm=$((_nm + 1))
    _p8=${_m%"${_m#????????}"}
    _p7=${_m%"${_m#???????}"}
    leaks_any "#${_m}#"; ctl_is "leaks_any on member $_nm of the set" 0 $?
    ( SECRETS="$_pad1
$_m"; leaks_any "#${_m}#" ); ctl_is "leaks_any with member $_nm after a non-matching one" 0 $?
    ( SECRETS="$_m
$_pad2"; leaks_any "#${_m}#" ); ctl_is "leaks_any with member $_nm before a non-matching one" 0 $?
    leaks_window "#${_p8}#" "$_m"; ctl_is "leaks_window on an 8-character prefix of member $_nm" 0 $?
    leaks_window "#${_p7}#" "$_m"; ctl_is "leaks_window on a 7-character prefix of member $_nm" 1 $?
    # A window that is neither the prefix nor 8-aligned: a leaks_window that tries only the prefix,
    # or steps by 8, reads these wrong. The 8 characters at offset 1 are a leak, the 7 are not.
    if [ "${#_m}" -ge 9 ]; then
      _o=${_m#?}
      _o8=${_o%"${_o#????????}"}
      _o7=${_o%"${_o#???????}"}
      leaks_window "#${_o8}#" "$_m"; ctl_is "leaks_window on the 8 characters at offset 1 of member $_nm" 0 $?
      leaks_window "#${_o7}#" "$_m"; ctl_is "leaks_window on the 7 characters at offset 1 of member $_nm" 1 $?
      _noff=$((_noff + 1))
    fi
    # The last 8 characters of a member whose length is not a multiple of 8 sit at an offset that
    # stepping by 8 from the start never reaches.
    if [ "${#_m}" -ge 9 ] && [ $((${#_m} % 8)) -ne 0 ]; then
      _l8=${_m#"${_m%????????}"}
      leaks_window "#${_l8}#" "$_m"; ctl_is "leaks_window on the last 8 characters of member $_nm (length not a multiple of 8)" 0 $?
      _ntail=$((_ntail + 1))
    fi
    leaks_window "$_clean" "$_m"; ctl_is "leaks_window on a clean string against member $_nm" 1 $?
    leaks_window "" "$_m"; ctl_is "leaks_window on empty input against member $_nm" 2 $?
  done <<EOF_CTL
$SECRETS
EOF_CTL
  [ "$_nm" -eq "$SEED_COUNT" ] || ctl_bad "the loop over the set ran $_nm members, not $SEED_COUNT"
  [ "$_noff" -ge 1 ] || ctl_bad "no member was long enough (9 or more characters) for the offset-1 window control"
  [ "$_ntail" -ge 1 ] || ctl_bad "no member has a length that is not a multiple of 8, so the last-window control did not run"
  leak_uses
  _first=${SECRETS%%"
"*}
  _last=${SECRETS##*"
"}
  leaks_any "$_clean"; ctl_is "leaks_any on a clean string" 1 $?
  leaks_any ""; ctl_is "leaks_any on empty input" 2 $?
  ( SECRETS=""; leaks_any "$_clean" ); ctl_is "leaks_any over an empty set" 2 $?
  leaks_window "x" "short"; ctl_is "leaks_window against a 5-character secret" 2 $?
  leak_ok ctl 1 >/dev/null; ctl_is "leak_ok on 1" 0 $?
  leak_ok ctl 0 >/dev/null; ctl_is "leak_ok on 0" 1 $?
  leak_ok ctl 2 >/dev/null; ctl_is "leak_ok on 2" 1 $?
  leak_ok ctl 127 >/dev/null; ctl_is "leak_ok on 127" 1 $?
  out_clean ctl "$_clean" >/dev/null; ctl_is "out_clean on a clean string" 0 $?
  out_clean ctl "" >/dev/null; ctl_is "out_clean on empty output" 0 $?
  out_clean ctl "#${_first}#" >/dev/null; ctl_is "out_clean on a string leaking the first member" 1 $?
  out_clean ctl "#${_last}#" >/dev/null; ctl_is "out_clean on a string leaking the last member" 1 $?
  ( unset -f leaks_any; out_clean ctl "" ) >/dev/null 2>&1; ctl_is "out_clean on empty output when leaks_any is undefined" 1 $?
  echo "PASS  control: the leak helpers read each of $SEED_COUNT seeded secrets as a leak (alone and in a set), the 8/7-character boundary, a clean line as clean and empty input as undecidable; $EXEMPT_COUNT exemption pinned"
}

# verdicts_end WANT : every verdict helper of a suite increments V_RUN; WANT is the number of verdicts
# the suite pins. A verdict helper that is undefined or misspelt at a call site returns 127, prints
# no PASS or FAIL and sets nothing, so the count comes up short: status 1, which the suite takes as a
# failure. A scenario added without the new pin fails the same way.
verdicts_end() {
  if [ "$V_RUN" -eq "$1" ]; then
    echo "PASS  control: $V_RUN verdicts ran, as pinned"
  else
    echo "FAIL  control: $V_RUN verdicts ran but the suite pins $1; a verdict helper call did not run (undefined or misspelt: status 127, no PASS or FAIL), or a scenario was added or removed without the pin"
    return 1
  fi
}
