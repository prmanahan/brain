# The one pattern table for secret detection, sourced by the pre-commit and commit-msg hooks.
# Mode 100644 on purpose: sourced, never executed (the mode guard classifies it as such).
#
# Narrow on purpose: favour false negatives over false positives. Classes this table does NOT cover,
# named so the gap is visible: AWS keys other than the AKIA prefix (the AGPA, AIDA, AROA, AIPA,
# ANPA, ANVA and ASIA prefixes); Stripe restricted keys (rk_live_) and publishable keys (pk_ then
# live_ or test_); Anthropic keys (sk- then ant-); OpenAI keys (sk- then proj-, and the legacy sk-
# form); Google API keys (AIza); the xoxa, xoxo and xoxs Slack families and Slack app-level tokens
# (xapp then a hyphen); GitHub tokens of 30 to 35 characters; two-segment JWTs; crates.io publish
# tokens; GitLab personal access tokens (glpat then a hyphen); npm tokens (npm then an underscore);
# Hugging Face tokens (hf then an underscore); connection strings with embedded credentials;
# password, secret or token assignments; and anything without a fixed prefix (there is no entropy
# scan). The list is not complete: a class with no pattern below is uncovered. Only added lines are
# scanned, so a secret already committed is not found.
#
# Table format: name<TAB>ERE for `grep -E`. Regexes are written with groups and classes so this
# file does not match its own patterns. Body lengths in the token patterns are conservative
# floors, not the exact formats. The key-header class accepts any `[A-Z0-9 ]*` label (DSA,
# ENCRYPTED, PGP ... BLOCK). The Stripe, Slack and Google access and refresh token classes carry a
# left anchor so that an identifier such as `task_live_x` is not a Stripe prefix. The anchor is the
# start of the line, a non-identifier character, or a written-out escape: a backslash then n, r or t,
# a backslash then u and four hex digits, or a percent sign then two hex digits, whose last character
# would otherwise read as part of an identifier. So a prefix straight after one of those is flagged
# whatever it was meant as, a path segment after a backslash included. Other written-out forms are
# not covered, among them `\b`, `\f`, `\x3d`, quoted-printable `=3D` and double percent-encoding, and
# a percent-encoded Google refresh token (`1%2F%2F0`) is not covered. The service-account token class
# has no left anchor.
# The heredoc below is unquoted and turns each doubled backslash into one: four in the source load as
# the two that the ERE needs for one literal backslash.

TAB=$(printf '\t')

secret_patterns() {
  cat <<PATTERNS
aws-access-key${TAB}AKIA[0-9A-Z]{16}
github-token${TAB}gh[pousr]_[A-Za-z0-9]{36}
github-fine-grained-pat${TAB}github_pat_[A-Za-z0-9_]{30,}
stripe-key-prefix${TAB}(^|[^A-Za-z0-9_]|\\\\[nrt]|\\\\u[0-9A-Fa-f]{4}|%[0-9A-Fa-f]{2})sk_(live|test)_
slack-token-prefix${TAB}(^|[^A-Za-z0-9_]|\\\\[nrt]|\\\\u[0-9A-Fa-f]{4}|%[0-9A-Fa-f]{2})xox[bp]-
jwt${TAB}eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+
private-key-header${TAB}-----BEGIN [A-Z0-9 ]*PRIVATE KEY( BLOCK)?-----
google-client-secret${TAB}GOCSPX-[A-Za-z0-9_-]{20,}
google-refresh-token${TAB}(^|[^A-Za-z0-9_]|\\\\[nrt]|\\\\u[0-9A-Fa-f]{4}|%[0-9A-Fa-f]{2})1//0[A-Za-z0-9_-]{30,}
google-access-token${TAB}(^|[^A-Za-z0-9_]|\\\\[nrt]|\\\\u[0-9A-Fa-f]{4}|%[0-9A-Fa-f]{2})ya29\.[A-Za-z0-9_-]{30,}
ops-service-account-token${TAB}ops_[A-Za-z0-9_=+/-]{100,}
PATTERNS
}

# secret_load_table DEST : write the live pattern lines to DEST, with comment and blank lines
# removed. Returns non-zero, saying why on stderr, when the table cannot be produced, holds zero
# patterns, or holds a line without both a name and a pattern: a table that loads nothing would
# scan nothing and pass every commit. Errexit is off inside a function that is called from a `||`
# or `if` context, so every step, the line-checking loop included, ends in its own `|| return 1`.
secret_load_table() {
  secret_patterns >"$1.raw" || return 1
  sed -e '/^[[:space:]]*#/d' -e '/^[[:space:]]*$/d' <"$1.raw" >"$1" || return 1
  [ -s "$1" ] || { echo "the pattern table holds no patterns" >&2; return 1; }
  while IFS="$TAB" read -r _name _re; do
    [ -n "$_name" ] && [ -n "$_re" ] || { echo "a pattern table line lacks a name or a pattern" >&2; return 1; }
  done <"$1" || return 1
  return 0
}

# The ONLY exemption, an exact string and never a pattern: AWS's documented example access key,
# which is public documentation and not a credential. It is replaced, not deleted, so surrounding
# text cannot splice into a new match; the line count is preserved. The quote split keeps this
# file from matching its own table.
secret_scrub() {
  sed -e 's/AKIA'IOSFODNN7EXAMPLE'/<exempt-aws-example>/g'
}
