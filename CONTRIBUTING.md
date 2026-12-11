# Contributing

Read [AGENTS.md](AGENTS.md) before changing code. It maps the crates, the build and debug loops, and the signing, privacy and style rules. For bug reports and questions, see [Help and contributing](README.md#help-and-contributing) in the README.

## Where changes land

Code review happens on Gerrit at [review.sunbird.tools](https://review.sunbird.tools). Gerrit owns `main` and replicates it and every tag to GitHub. GitHub `main` accepts only that replication push, so nothing merges from the GitHub side.

There are two ways to send a change.

- Open a GitHub pull request as usual. A webhook imports it into Gerrit as one change with the topic `GitHub #<number>`, squashing the PR's commits into one. Pushing to the PR branch adds a new patchset. Review comments, votes and the merge all happen on Gerrit, and the PR is closed with a link to the merged commit once the change merges or is abandoned.
- Upload to Gerrit directly. Each commit becomes its own change, and a stack of commits becomes a chain of related changes. Use this when the commits should land separately.

## Uploading to Gerrit

Sign in at review.sunbird.tools with GitHub. Add an SSH key under Settings (the GitHub sign-in can import yours), or generate an HTTP password there.

```sh
jj git remote add gerrit ssh://<github user>@review-ssh.sunbird.tools:67/sunbird-tools/sunbird
jj config set --repo gerrit.default-remote gerrit
jj config set --repo gerrit.default-remote-branch main
jj gerrit upload -r <rev>
```

Over HTTPS the remote is `https://review.sunbird.tools/a/sunbird-tools/sunbird`, with the HTTP password from Settings. Gerrit needs a `Change-Id` trailer on every commit, and `jj gerrit upload` adds one when it is missing. With Git, install the [commit-msg hook](https://review.sunbird.tools/tools/hooks/commit-msg) and push with `git push gerrit HEAD:refs/for/main`.

To update a change, amend the commit and upload again. The `Change-Id` trailer ties the new patchset to the existing change.

## Review and submit

A change submits once it has Code-Review +2, Verified +1 and no unresolved comments. Gerrit rebases it onto `main` at submit, so only a conflict needs a manual rebase. Merge commits are rejected.

A rebase rewrites the commit, so a signed commit that Gerrit rebases lands unsigned (GitHub's "Rebase and merge" does the same). To keep a signature, rebase onto `main` yourself, sign, upload, and submit without pressing Rebase.

## Prerelease

Changes can be tested on the `prerelease` branch before they reach `main`. Maintainers push it straight to GitHub rather than through Gerrit. Each push is built, its site archive is attached to the rolling `prerelease-build` GitHub release, and the site then serves it on the prerelease update channel. Changes reach `main` through Gerrit as usual and ship in the next release.

To try prereleases, turn on Prerelease Channel in Sunbird's Updater tab on desktop and restart Discord, or Update channel in Sunbird's settings on Android and tap Update. If a prerelease won't start, switch back without the app: run the installer again with `--channel stable` (`curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh -s -- --channel stable`, the same for `sunbird-macos.sh`), or on Windows run `%LOCALAPPDATA%\Sunbird\sunbird.exe --channel stable`.

## CI

circus (https://ci.amaanq.com) builds the flake's `checks` on Linux and macOS for each change's current patchset and votes Verified. The Checks tab on the change shows each check with its log, and a change imported from a GitHub PR also reports to the PR as the `circus` status.

CI runs on its own for patchsets that a `ci-trusted` member uploads. For anyone else, it starts after a `ci-trusted` member gives the current patchset Code-Review +1, and a new patchset with different code needs that +1 again.

## Before uploading

- Commit subjects read `area: lowercase imperative`, for example `runtime: add select settings`. A body is optional and explains why.
- Keep clippy clean on every target the change touches. AGENTS.md lists them.
- Test on a device or VM for anything that touches the bridge, hooks or UI. A clean build does not exercise them.
- Never include tokens, message content or private account details in commits, logs or screenshots.
