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

## RISK-0007: An outsider with write access publishes a harmful release, or puts harmful code into a genuine one

- **Status:** accepted
- **Date signed off:** 2026-12-28
- **Signed off by:** the maintainer
- **Rating:** low likelihood, high impact
- **Actor:** an outsider who gets the maintainer's GitHub account, or any credential with write access to this repository
- **STRIDE category:** S, T
- **Rationale:** they can publish a release by hand, tag a commit with an edited workflow, or put code on `main` that ships in the next genuine release and passes every check.
- **Compensating controls:** two-factor sign-in on the maintainer's account is the main control, and the maintainer confirmed on 2026-12-28 that it is on; it limits only a takeover of the account, not a stolen token or key. Release immutability stops changes to a published release's files, not a new bad release. puck takes only the version and checksum its own repository names; that is no help if the same credential can also write puck's repository, if the release was bad when pinned, or for someone following README.md, who has no pin.
- **Review:** every 3 months, together with RISK-0004. Build provenance is reconsidered then. Parked, not deferred: nothing fires the review mechanically; it is raised with the maintainer through the same tracker task as RISK-0004.

## RISK-0008: Harmful code in a dependency, build tool or GitHub action ships in a genuine release

- **Status:** accepted
- **Date signed off:** 2026-12-28
- **Signed off by:** the maintainer
- **Rating:** low likelihood, high impact
- **Actor:** publishers of the crates and tools brain is built from, GitHub actions included
- **STRIDE category:** T, E
- **Rationale:** harmful code that no advisory names yet passes every check, and the released program runs with all the rights of the person who runs puck.
- **Compensating controls:** the committed `Cargo.lock`; `cargo deny check` in every release build; checksums on the tools the workflow downloads itself; actions pinned by full commit SHA; and a build job that cannot publish. These catch a changed file or a known advisory, and keep build code from publishing. None detects new harmful code.
- **Review:** as RISK-0007: every 3 months, together with RISK-0004. Parked, not deferred: nothing fires the review mechanically; it is raised with the maintainer through the same tracker task.
