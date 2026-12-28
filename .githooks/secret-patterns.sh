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

# secret_load_table DEST : write the pattern lines to DEST and set SECRET_PATTERN_COUNT to how many
# there are. Every line of the table must be a pattern. A blank line, a '#' line, stray white space
# (at either end, a trailing carriage return included, or beside the TAB) or an unprintable character
# can switch a pattern off without a word, so the whole table is refused. Returns non-zero, saying
# why on stderr, when the table cannot be produced, holds zero patterns, or holds a line that is not
# a name, one TAB and a pattern. A hook compares the number of patterns it checked against SECRET_PATTERN_COUNT: the
# macOS /bin/sh carries on past `set -e` when a `done <file` redirect fails, so a loop over DEST can
# be skipped without an error. Errexit is off inside a function that is called from a `||` or `if`
# context, so every step, the line-checking loop included, ends in its own `|| return 1`.
secret_load_table() {
  secret_patterns >"$1" || return 1
  SECRET_PATTERN_COUNT=0
  # The -n test counts a last line with no newline, which a hook's loop skips: the counts then differ.
  while IFS= read -r _line || [ -n "$_line" ]; do
    _why=""
    case $_line in
      *[![:space:]]*)
        case $_line in
          [[:space:]]*) _why="starts with whitespace" ;;
          '#'*) _why="is a comment" ;;
          *[[:space:]]) _why="ends in whitespace or a carriage return" ;;
          ?*"$TAB"?*)
            # The line less its first TAB must be printable ASCII: no further TAB, control character,
            # look-alike space, or second line joined on by a trailing backslash. The white space
            # checks after it overwrite this with their more exact reason.
            case ${_line%%"$TAB"*}${_line#*"$TAB"} in *[![:print:]]*) _why="holds a character outside printable ASCII or a second TAB" ;; esac
            # Either side of the first TAB; a second TAB straight after it counts as "after".
            case ${_line%%"$TAB"*} in *[[:space:]]) _why="has whitespace before the TAB" ;; esac
            case ${_line#*"$TAB"} in [[:space:]]*) _why="has whitespace after the TAB" ;; esac
            ;;
          *) _why="lacks a name or a pattern" ;;
        esac
        ;;
      *) _why="is blank" ;;
    esac
    SECRET_PATTERN_COUNT=$((SECRET_PATTERN_COUNT + 1))
    [ -z "$_why" ] || { echo "pattern table line $SECRET_PATTERN_COUNT $_why" >&2; return 1; }
  done <"$1" || return 1
  [ "$SECRET_PATTERN_COUNT" -gt 0 ] || { echo "the pattern table holds no patterns" >&2; return 1; }
  return 0
}

# The ONLY exemption, an exact string and never a pattern: AWS's documented example access key,
# which is public documentation and not a credential. It is replaced, not deleted, so surrounding
# text cannot splice into a new match; the line count is preserved. The quote split keeps this
# file from matching its own table.
secret_scrub() {
  sed -e 's/AKIA'IOSFODNN7EXAMPLE'/<exempt-aws-example>/g'
}
