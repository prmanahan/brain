#!/bin/sh
# R-72: may HEAD be released under the tag in RELEASE_TAG? .github/workflows/release.yml runs this before
# anything is built. It exits 0 only when all four hold: the tag is vX.Y.Z; X.Y.Z is the version
# Cargo.toml gives at HEAD; HEAD is on origin/main; and ci.yml succeeded on HEAD in a push run on main.
# Everything else, an error included, is a refusal that says why.
#
#   RELEASE_TAG=vX.Y.Z sh scripts/check-release-tag.sh
#   sh scripts/check-release-tag.sh --rehearsal      the tag is v plus Cargo.toml's version (R-77)
#
# The tag name arrives in the environment, never in the script's text. Needs full history, origin/main,
# and `gh` with a token that may read the repository's runs. Read-only.
set -eu
LC_ALL=C
export LC_ALL

refuse() { printf 'release-tag: refused: %s\n' "$*" >&2; exit 1; }

# The version under [workspace.package] in HEAD's Cargo.toml: exactly one line, in the plain form.
cargo_version() {
    toml=$(git show HEAD:Cargo.toml) || refuse "git show of HEAD:Cargo.toml failed"
    printf '%s\n' "$toml" | awk '
        /^\[/ { section = $0; next }
        section == "[workspace.package]" && /^version[ \t]*=/ { n++; v = $0 }
        END {
            if (n != 1 || v !~ /^version[ \t]*=[ \t]*"[0-9]+\.[0-9]+\.[0-9]+"[ \t]*$/) exit 1
            split(v, part, "\"")
            print part[2]
        }' || refuse "cannot read the version in [workspace.package] of Cargo.toml"
}

sha=$(git rev-parse --verify 'HEAD^{commit}') || refuse "git rev-parse of HEAD failed"

case "$#:${1-}" in
    0:)
        tag=${RELEASE_TAG-}
        [ -n "$tag" ] || refuse "RELEASE_TAG is unset or empty"
        ;;
    1:--rehearsal)
        version=$(cargo_version)
        tag=v$version
        ;;
    *) refuse "usage: check-release-tag.sh [--rehearsal]" ;;
esac

# The form, on the whole string: `case` matches all of it, newlines included, where grep reads lines.
number=${tag#v}
case $tag in v*) ;; *) refuse "the tag '$tag' is not of the form vX.Y.Z" ;; esac
case $number in
    '' | *[!0-9.]* | .* | *. | *..* | *.*.*.*) refuse "the tag '$tag' is not of the form vX.Y.Z" ;;
    *.*.*) ;;
    *) refuse "the tag '$tag' is not of the form vX.Y.Z" ;;
esac

version=$(cargo_version)
[ "$number" = "$version" ] || refuse "the tag is $tag but Cargo.toml says $version"

git rev-parse --verify --quiet 'refs/remotes/origin/main^{commit}' >/dev/null \
    || refuse "git rev-parse of origin/main failed: it must be fetched, with full history"
on_main=0
git merge-base --is-ancestor "$sha" refs/remotes/origin/main || on_main=$?
case $on_main in
    0) ;;
    1) refuse "commit $sha is not on main" ;;
    *) refuse "git merge-base failed with status $on_main" ;;
esac

# gh fills {owner}/{repo} from the clone. The query narrows the answer; the verdict does not rely on
# it and reads each field of each run that comes back.
runs=$(gh api "repos/{owner}/{repo}/actions/workflows/ci.yml/runs?head_sha=$sha&event=push&branch=main" \
    --jq '.workflow_runs[] | [.path, .head_sha, .event, .head_branch, .status, .conclusion] | @tsv') \
    || refuse "gh api failed while listing the ci.yml runs of $sha"
printf '%s\n' "$runs" | awk -F '\t' -v sha="$sha" '
    NF == 6 && $1 == ".github/workflows/ci.yml" && ($2 "") == (sha "") && $3 == "push" &&
        $4 == "main" && $5 == "completed" && $6 == "success" { found = 1 }
    END { exit !found }' \
    || refuse "no successful ci.yml run of a push to main for $sha; runs returned (path, commit, event, branch, status, conclusion): ${runs:-none}"

printf 'release-tag: ok: %s is commit %s\n' "$tag" "$sha"
