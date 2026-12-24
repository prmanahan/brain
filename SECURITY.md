# Security policy

`brain` is a task tracker CLI (`cmd/brain`), its database library (`libs/brain-core`) and the
database schema (`migrations/`).

## Reporting a vulnerability

Report it through GitHub private vulnerability reporting: on the repository's **Security** tab,
choose **Report a vulnerability**. Please do not open a public issue for it. No response time is
promised.

## What counts

- **`brain init` and `brain migrate` acting on your database.** Either one destroying, corrupting
  or overwriting data it should leave alone is in scope.

- **SQL injection or unsafe query construction in `libs/brain-core`.** The whole crate is a
  database layer, so this is its primary code-level risk surface.
- **Migrations that destroy or corrupt data.** `brain migrate` runs against a database in use; a
  bad migration is a data-loss event, not a style problem. `brain migrate` changes nothing: it
  reports a current database, refuses anything else, and never opens it for writing. A way for it
  to change a row or drop a table is reportable.
- **A database or env file becoming tracked.** `.gitignore` excludes `*.db`, `*.db-wal`,
  `*.db-shm`, `.env`, `.env.*` and `*.env`; that block is the one whose loss is exposure rather
  than noise. A change that weakens or removes those patterns is reportable on its own.
- **Credentials or secrets committed to the tree**, in source, tests, fixtures or migrations.
  A pre-commit and a commit-msg hook under `.githooks/` refuse an added line or a message that
  matches the pattern table; a clone turns them on with `just install-hooks`. They are a
  best-effort local layer, narrow on purpose.
  - **What the table covers, a closed list** (the family names in `.githooks/secret-patterns.sh`):
    `aws-access-key`, `github-token`, `github-fine-grained-pat`, `stripe-key-prefix`,
    `slack-token-prefix`, `jwt`, `private-key-header`, `google-client-secret`,
    `google-refresh-token`, `google-access-token` and `ops-service-account-token`. Each has a
    fixed prefix or header and a pattern for it; read the table for the exact forms.
  - **Every other credential class is uncovered by this layer.** Among them, with no other layer
    behind it in this tree: AWS keys other than the `AKIA` prefix (`AGPA`, `AIDA`,
    `AROA`, `AIPA`, `ANPA`, `ANVA`, `ASIA`); Stripe restricted keys (`rk_live_`) and publishable
    keys (`pk_` then `live_` or `test_`); Anthropic keys (`sk-` then `ant-`); OpenAI keys (`sk-`
    then `proj-`, and the legacy `sk-` form); Google API keys (`AIza`); the `xoxa`, `xoxo` and
    `xoxs` Slack families, and Slack app-level tokens (`xapp` then a hyphen); GitHub tokens of 30 to 35
    characters; two-segment JWTs; crates.io publish tokens (`cio` prefix); GitLab personal access
    tokens (`glpat` then a hyphen); npm tokens (`npm` then an underscore); Hugging Face tokens (`hf` then an underscore); connection strings with
    embedded credentials; `password`, `secret` or `token` assignments; and anything without a fixed
    prefix, since there is no entropy scan.
  - **Cases where the hooks do not run, including these.** Tested with git 2.54.0: a conflict-free
    `--no-ff` merge runs commit-msg but not pre-commit; a cherry-pick, a rebase, an annotated tag's
    message, and an override by `git -c core.hooksPath=...` or by `GIT_CONFIG_COUNT`,
    `GIT_CONFIG_KEY` and `GIT_CONFIG_VALUE` run neither hook. `git commit --no-verify` skips both,
    and a clone runs neither until `just install-hooks`. Expected, not tested: `git am`,
    `git commit-tree`, a checkout with no `.githooks/` (the hooks path is relative), git clients
    that do not run hooks (libgit2- and JGit-based tools), and `puck merge land`.
  - **What it reads:** added lines of the staged diff and the commit message only. A secret already
    committed, or in a removed or context line, is not found, and file names are never scanned.

  On the GitHub repository, push protection and secret scanning are the server-side layer.
- **Code-level defects in the Rust crates:** unsafe input handling, path traversal, command
  injection in anything that shells out, unsound `unsafe` blocks.
- **Dependency advisories** not caught by `cargo deny`, or changes that weaken `deny.toml`
  without justification.

## What doesn't

- Style preferences, naming debates or redesign proposals.
- The absence of multi-user authentication. `brain` is single-operator by design.

## Supported versions

Only the newest release and `main` are supported. A fix comes as a new release; an older release is
not patched.
