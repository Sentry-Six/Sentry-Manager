# Working on Sentry Manager

## Pushing to main (owner's rule)

- Finished, tested work goes to `release/next-update` only. Nothing goes to
  `main` until the owner says to push it to `main`. "Push it when it's
  ready" means push to `release/next-update`, not to `main`.
- With every change that alters how the app looks or behaves, send desktop
  and phone screenshots of every page it touches.
- Every push to `main` builds and publishes the Docker image the owner runs
  (`latest`), so `main` is what goes live.
- Documentation-only changes (`README.md`, `docs/`) may go to `main` directly.

## Branches (owner's rule: no new branches per feature)

Only these branches exist on GitHub:

- `main`: what goes live.
- `release/next-update`: staged work that is finished, tested and ready for
  `main`, waiting for the owner to say push it. No image is built from it.
- `wip`: work that is not finished yet, built while `release/next-update`
  waits for the owner.

Never create another branch for a feature. Helper agents work in git
worktrees on a detached HEAD (`git worktree add --detach`), and their
commits are merged into one of the two branches above by commit id.

After `release/next-update` goes to `main`, reset it to `main` so it is empty
for the next update. Then move the finished work from `wip` into it, and
reset `wip` to `main` as well.

This session cannot delete branches on GitHub (403). Ask the owner to delete
any stray branch.

## Standing rules

- Everything stays inside the one Docker container: no external services,
  no extra containers (no Glances, Netdata, socket proxies, cloud APIs).
  The one owner-approved exception: opt-in feedback and diagnostics reports
  (Settings → Help & feedback) to the developers' private receiver
  (`https://reports.skittles.live`). Nothing is sent unless an admin turns
  sharing on or presses Send for one report; never to a third party. See
  docs/security.md and docs/reports-api.md.
- The reports receiver lives in its own private repository; never add
  receiver code, its deployment or owner page to this public repo.
- Passwords only over HTTPS; never plain HTTP with passwords.
- No co-author trailers in commits, no model names in commits or code.
- No pull requests unless the owner asks.
- Run `cargo test --release --locked` in lean/ before every push.
- Every change for `main` adds its lines to the waiting `"build": "next"`
  entry of `changelog.json` (short, plain words for the owner; new, improved,
  fixed or security), then `node tools/changelog/changelog.js write`. The Image
  workflow closes the entry on `main` once a build is published, so pull
  `main` before adding lines; only if that step failed, run
  `node tools/changelog/changelog.js close <N> <commit>`. See docs/updates.md.
- Never access the owner's Z: drive (on the "water" PC) in any way, not even
  to read or list it: it holds everything critical. A session on that PC that
  needs something from Z: stops and names the file or folder; the owner
  copies it by hand.
