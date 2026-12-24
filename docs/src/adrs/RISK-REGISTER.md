# Risk register

Risks the maintainer has accepted and that are still live. An id is never reused, so the numbering has gaps.

## RISK-0003: An advisory against the published binary goes unseen between landings

- **Status:** accepted
- **Date signed off:** 2026-11-24
- **Signed off by:** the maintainer
- **Rating:** low likelihood, high impact
- **Actor:** publishers of the crates and tools brain is built from
- **STRIDE category:** T
- **Rationale:** a RustSec advisory published against the binary already in `dist/`, which the puck plugin packages, goes unnoticed until the next landing or weekly GitHub run that runs `cargo deny`. Its planned mitigation is Dependabot alerts, a GitHub repository setting.
- **Compensating controls:** `cargo deny check` in `just check`, and so in `just ci`, on every landing except a documentation-only one; and the weekly GitHub run of `just check`, with limits: it reads `main`'s `Cargo.lock`, not the published binary, and stops after 60 days without repository activity.
- **Review:** ends when Dependabot alerts are on. Parked, not deferred: nothing fires the review mechanically; it is raised with the maintainer at the switch to the public repository.

## RISK-0004: Private text or a credential that no scan catches reaches the public repository

- **Status:** accepted
- **Date signed off:** 2026-12-15
- **Signed off by:** the maintainer
- **Rating:** medium likelihood, high impact; low likelihood, high impact for a credential in a file the scans read only as raw bytes
- **Actor:** the maintainer's own slip and a mis-driven agent (write); passive readers and harvesters (read)
- **STRIDE category:** I
- **Rationale:** every scan matches fixed shapes over a fixed range, and each of these passes them. One of them in a commit is published when that commit is pushed.
  - **Credentials with no fixed shape:** a secret without a fixed prefix (there is no entropy scan), a connection string with embedded credentials, a `password|secret|token = "..."` assignment, and a GitLab personal access token under a prefix an instance administrator has changed.
  - **Unlisted credential families:** a fixed-prefix family the hooks' pattern table does not hold. SECURITY.md lists the families it covers.
  - **Private prose:** text that names other private projects or hosts, workspace layout, employment context, other people's names, or session and activity content, and that matches no terms class or form. Nothing reads it but the disclosure check.
  - **A commit that reaches the remote without its gate:** a push of a commit its gate did not run on, a dispatched agent's push included; by a written rule only the lead session pushes, and only once the gate is green, and no pre-push hook enforces it. Pushing a branch publishes it, before any pull request merges.
  - **A degraded terms file:** the file `DISCLOSURE_TERMS` names reduced, swapped for another, or out of date. A file from which no class loads refuses; nothing checks the rest.
  - **What the disclosure check does not read or match:** commit messages, branch and tag names, and pull request titles and bodies; any pushed commit other than the branch tip; text inside a gzip stream, a UTF-16 file or any other binary file, which it reads only as raw bytes; the content behind a Git LFS pointer (the tree holds no LFS file today); and a term beside a combining mark, where the regex engine sees no word boundary.
- **Compensating controls:** the pre-commit and commit-msg hooks under `.githooks/`; GitHub push protection with secret scanning, which is on; the disclosure check on every landing, in `just ci` or on its own for a documentation-only change, over the files and path names of HEAD's tree.
- **Response:** a leaked secret is revoked at its issuer; rewriting public history does not withdraw it.
- **Review:** every 3 months, the first one 3 months after the switch to the public repository. Parked, not deferred: nothing fires the review mechanically; it is raised with the maintainer through a tracker task, and each review files the next one.
