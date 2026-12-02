# Task 45 · UI sweep follow-up

**Status** DONE.

Base `900a4f25d0e1dfd138325cba882900a5fd8a41e3`, branch `encoder-setup`. Evidence uses Task 44’s loopback release-server harness, Chrome, a synthetic footage archive, and separate admin and watch-only sessions. The second vehicle and long name/path are browser fixtures. No real footage was used.

| Finding | Change and result | Before and after |
|---|---|---|
| 44-23 · Policies | Aurora, Daylight, Flux, Horizon and the built-in shell disable every policy form control for a watcher. Vehicle controls live outside those forms. The browser asserted zero enabled controls and zero writes after form submission on both `#/policies` and `#/policies/retention`. In the admin pass each form retained ten enabled controls. Save and Run now reached the policy API and the second vehicle remained selectable in all ten pack/role combinations. Run now used a fixture with nothing eligible to move. | [Before](shots/task-45/red-aurora-viewer-policy-policies.png) · [After](shots/task-45/release-aurora-viewer-policy-policies.png) · [Role and vehicle assertions](task-45-probe.cjs) |
| 44-19 · Studio Viewer | Replaced all six inline accordion handlers with module listeners. The public interaction uses the sidebar. Both roles clicked Display, Playback, Shortcuts, Storage, SentryUSB and About inside each shell and verified the matching panel was visible. A separate header-event assertion exercised each replacement listener. Storage and SentryUSB previously selected invisible desktop-only panels. They now explain the corresponding storage source without exposing desktop file pickers. Auto-detecting a language or dismissing a feature badge as a watcher no longer tries to save a shared setting. The CSP stayed intact. | [Blank Storage](shots/task-45/red2-built-in-viewer-studio-storage.png) · [Storage after](shots/task-45/release-built-in-viewer-studio-storage.png) · [Fresh watcher](task-45-release-freshstudio.log) |
| 44-20 · Aurora Viewer | A resize leaves the last calculated camera grid in place until its scheduled animation frame. The stage now clips horizontal projection locally during that interval. Both directions through the seven sizes and an extra desktop-to-phone transition passed. The two-role RED sample included 1,103 px at 844 and 868 px at 360. The final admin and watch-only runs sampled 60 and 65 frames with zero document overflow. | [RED sample](task-45-red-aurora-viewer-frames.log) · [After, watcher](task-45-release-aurora-viewer-frames.log) · [After, admin](task-45-release-aurora-admin-frames.log) |
| 44-24 · Vehicles table | Reserved a minimum width for the vehicle status column while leaving long names, paths and error messages wrappable. At 768 px the status heading and Connected changed from 3/8 lines (admin) and 3/5 (watch-only) to 1/2 for both. In the mobile stacked view Connected takes one line. All seven sizes fit. | [Before](shots/task-45/red-built-in-admin-status-768.png) · [After](shots/task-45/release-built-in-admin-status-768.png) · [Measurements](task-45-release-built-in-admin-status.log) |

### 44-21 · Internal widths at 360 px

| Candidate | Qualification |
|---|---|
| Daylight Footage | The calendar deliberately extends through the 16 px page padding. Its card spans x=0–360 and its calendar grid x=8–352. Both are fully visible. [Geometry](task-45-release-daylight-viewer-internal.log) · [Screenshot](shots/task-45/release-daylight-viewer-internal.png) |
| Aurora Footage | The filmstrip wrapper extends through the window padding to x=11–349. The strip scrolls internally. The browser scrolled it to its end and verified the last recording card fit on screen. [Geometry](task-45-release-aurora-viewer-internal.log) · [Screenshot](shots/task-45/release-aurora-viewer-internal.png) |
| Aurora dock | The flagged widths belong to centered text tooltips whose labels extend past their 50 px icons. The browser hovered each item, checked that the label became opaque, and checked both horizontal edges against the viewport. [Geometry](task-45-release-aurora-viewer-internal.log) |
| Built-in Studio frame host | The 328 px host contains a full-bleed frame wrapper with negative 16 px margins. The iframe spans x=0–360. The outer document fits. [Geometry](task-45-release-built-in-viewer-internal.log) · [Screenshot](shots/task-45/release-built-in-viewer-internal.png) |

### Reproduction and verification

- RED: `task-45-focused.ps1 red` against the base. Policy assertions reported ten enabled controls for watchers. RAF and line-count assertions reproduced the recorded defects. The Studio interaction reached Shortcuts and timed out waiting for the invisible Storage panel. A fresh watcher also produced six CSP violations and a 403 on the automatic language save. During iteration, opening Shortcuts exposed a second passive write, `featureSeen_clipNavPreview`. [Language write](task-45-fresh-internal.log) · [Badge write](task-45-green-built-in-viewer-studio.log)
- GREEN: `task-45-focused.ps1 release` against installed ZIPs, without UI asset overrides. Every focused run exited 0. [Harness](task-45-focused.ps1) · [Before/after images](shots/task-45/)
- Broad: `node task-45-browser.cjs sentry-six aurora daylight flux horizon original` with `AUDIT_LONG=1` for admin, then `AUDIT_ROLE=viewer` with normal data. Each sweep matched all 595 role/route/viewport tuples from Task 44. Zero CSP errors, other console errors, uncaught exceptions, failed HTTP requests, non-aborted network failures or document overflows in either sweep. Task 44 excludes browser-cancelled requests during navigation. [Admin raw](task-45-release-long.jsonl) · [Watch-only raw](task-45-release-watcher.jsonl) · [Assertions](task-45-release-sweeps.log)
- Packaging used the repository Rust ZIP writer. The canonical pass used `git -c core.autocrlf=false -c core.eol=lf archive`, verified all member names, counts and uncompressed bytes, and recorded only GET /api/ui-packs on a fresh instance. An earlier development pass used Windows archive line endings and was superseded. The final golden changes only five byte counts. [Packaging](task-45-package-final.log)


- The required release build ran once after the other Cargo pipeline finished. Its SHA-256 is `3fc6c00835892453968e7d5c93775dd75836bf7e428ba32b8531a3e1b44321d1`. The first packaged sweep ran with the previously available executable (`1cacdf86?`); both sweeps and all focused checks were repeated with the new build. The release snapshot matched all 996 blobs and modes in staged tree `290e8810dc6230c4cc00fb0ffbf1b0553b7e2eec`. [Build](task-45-build.log) ? [Fixture SHA](task-45-release-serve.log) ? [Sequential checks](task-45-verification.log)

- Node 22: `node --test 'tools/**/*.test.js'` passed all 168 tests, with zero failures, skips and cancellations. [Node log](task-45-node.log)
- Frozen contract: `node tools/contract/frozen.js --bin "$LEAN_BIN"` exited 1 on the normal host. Of 198 routes, 192 matched, 3 had accepted differences, 2 were excluded by the existing comparator, and just GET /api/system differed because this host reports one GPU versus zero in the golden. All 15 UI routes and both compared converter routes matched. The same contract in the CPU-only mount namespace passed (exit 0). [Normal host](task-45-contract.log) ? [CPU-isolated](task-45-contract-cpu.log)
- Full WSL Rust suite: `cargo test --release --locked --no-fail-fast -j 2 -- --test-threads=1`, native exit 0. Across 16 summaries: 1,277 passed, 0 failed, 13 ignored. The release build and full test each waited for a clear Cargo process check. The top-level verification runner retained exit 1 from the normal-host GPU difference. [Rust log](task-45-full-rust.log) · [Runner](task-45-verify.sh)

### Files and self-review

- Policies: the four pack policy modules, built-in `web/app.js`, and shared `web/readOnlyForm.js`. The watch-only branch leaves the vehicle picker outside the disabled controls. The tests exercised renderer behavior and observed live API requests.
- Viewer: `src/renderer/index.html`, `scripts/ui/settingsModal.js`, `scripts/lib/i18n.js` and `scripts/features/exportVideo.js` under that renderer, the web Electron shim, and the shared and Sentry Six copies of `studioEmbed.css`. The desktop-specific controls stay in the desktop renderer, and both web shells explain their availability. No server authorization or CSP setting changed.
- Layout and packaging: Aurora’s `app.css`, the built-in `shell.css`, the five bundled ZIPs and the single UI-pack golden. Reviewed the source and generated diff; `git diff --check` passed. The final implementation tree matches the tested tree exactly. `changelog.json` was left alone.
- Coverage limits: synthetic fixture, loopback server, Chrome and emulated viewport changes. The frame counts are samples during these transitions. The known host GPU count is the only outstanding normal-contract difference. The linked harness logs and screenshots are local evidence.

### Implementation commits

- `6b1d8e72` fix(ui): make retention policies read-only for watch-only accounts
- `1e2709b1` fix(viewer): open embedded settings sections under the shipped CSP
- `e571277f` fix(ui): contain Aurora camera resizing and reserve vehicle status width
- `184d2843` build(ui): refresh bundled packs and their contract sizes
