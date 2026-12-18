---
name: release
description: >-
  Cut a versioned release of Turnout (the desktop app): bump the version,
  generate a user-facing changelog, tag to trigger the multi-platform signed
  build, verify the draft release + updater artifacts, and publish. Claude drives
  the read-only checks and all generation; the releaser runs git, the tag, and the
  publish. Use when preparing or cutting a release, e.g. "prepare the v0.3.0
  release", "let's cut a release", "release Turnout".
---

# Releasing Turnout

A phased loop for shipping a Turnout release. Turnout is a GPUI desktop app
distributed as GitHub Releases. It updates itself through `crates/turnout-updater`,
which reads the same `latest.json` as the Tauri updater in v0.8.x installs. This
skill is the *how*; `RELEASING.md` has the candidate and staged-publishing
commands it points to.

## Who runs what

The releaser owns anything that touches git, the tag, or the published release;
Claude owns the read-only checks and all generation. The goal is for Claude to
drive as much as possible while the irreversible steps keep an explicit human OK.

| What | Who |
| --- | --- |
| Read-only checks (CI status, run monitoring, asset/updater verification) | **Claude** (`gh`) |
| Propose the version bump (SemVer from PRs since the last tag) | **Claude** |
| Edit `crates/turnout-app/Cargo.toml` + `Cargo.lock` for the bump | **Claude** (you review the diff) |
| Generate the user-facing changelog | **Claude** |
| Draft the release PR body and the release notes | **Claude** |
| `git`: commit, push, open/merge the release PR | **You** — gate |
| `git tag` + `git push <tag>` (triggers the whole release build) | **You** — gate |
| Publish the draft release (makes it *latest* → ships auto-update) | **You** — gate |

## Key facts about how Turnout releases work

Read these once — they are the sharp edges.

- **Version source of truth is `crates/turnout-app/Cargo.toml` → `version`.**
  The app, the bundles, the updater and the Sentry release name
  (`turnout-tauri@<version>`) read it. `turnout-backend`'s `CARGO_PKG_VERSION`
  drives `server_core::USER_AGENT` and the stored `last_seen_version`, so bump
  it too (Version bump below).
- **A tagged release is created as a DRAFT and is NOT auto-published.** A green
  build is *not* a shipped release. Someone writes the changelog and clicks
  publish. (The `nightly` prerelease *is* auto-published — that's a different
  workflow, don't confuse them.)
- **Publishing as *latest* is what ships the update.** The updater endpoint is
  `releases/latest/download/latest.json` and the README download links are
  `releases/latest/download/...`. Publishing the draft as a full (non-prerelease)
  release is what repoints both. A prerelease does not become "latest".
- **The tag triggers `release.yml`**, which: builds all five targets (macOS
  arm64/x86, Linux x86/arm64, Windows), bundles and signs them (`tauri bundle`
  with Apple cert + notarization on macOS, NSIS + MSI on Windows,
  `package_linux.sh` for deb/rpm/AppImage, updater signatures with the release
  key) → runs the **bridge tests** on every bundle type and arch (backward: a
  v0.8.0 install updates into the build through its Tauri updater; forward: the
  build updates to the next version through its own updater) → writes and
  verifies the 15-key `latest.json` and uploads everything to a **draft**. A red
  bridge lane means no draft upload.
- **A release candidate is a tag of the committed version with `-rc.N`**
  (`v1.0.0-rc.1` with `1.0.0` committed). The build stamps the candidate's
  version, the draft is a pre-release, and it can be deleted afterwards
  (`RELEASING.md`). If a release changes the packaging, signing or `latest.json`
  pipeline (`release.yml` or `.github/scripts/*`), run a candidate first.
- **Tags are annotated, not GPG-signed** — no signing-key ceremony.
- **CI only runs on PRs whose base is `main`.** Stacked PRs (base = another
  branch) skip CI entirely, so a green checkmark on a feature branch can mean
  "nothing ran". Always gate the *actual commit being released* on `main`.

Repo: `SuperManifolds/Turnout`. A real release carries ~23 assets (v0.3.1):
`latest.json`; macOS `Turnout_aarch64.dmg` / `Turnout_x64.dmg` plus updater
bundles `Turnout_{aarch64,x64}.app.tar.gz(.sig)`; Windows `Turnout_x64_setup.exe(.sig)`
and `Turnout_x64.msi(.sig)`; Linux `Turnout_{amd64,aarch64}.AppImage(.sig)`,
`Turnout_{amd64,arm64}.deb(.sig)`, and `Turnout_{x86_64,aarch64}.rpm(.sig)`.
Note the **`.dmg`s carry no `.sig`** — the macOS updater signs the `.app.tar.gz`,
not the disk image. The key-to-asset map is `.github/scripts/release_manifest.py`;
confirm names against the previous release too.

## The loop

Work one phase at a time: Claude proposes/generates, you run the state-changing
commands, you both confirm, then move on. Keep the releaser's load light —
**surface the minimum to make the current decision, one decision at a time, and
don't narrate read-only checks that passed.** Give the full clickable URL for any
PR / release / run you name.

**Always show where we are.** At the start of every phase print one line:

`Phase N/8 · <name> · ~<total> remaining`

| Phase | Rough time |
| --- | --- |
| 0 · Preflight & version | ~10 min |
| 1 · Version bump PR | ~10 min + CI |
| 2 · Changelog | ~15 min |
| 3 · Tag & trigger | ~5 min |
| 4 · Monitor the build | ~30 min (build is the long pole) |
| 5 · Verify the draft | ~10 min |
| 6 · Publish | ~5 min |
| 7 · Post-publish verify | ~5 min |
| 8 · Improve the skill | ~10 min |

The one hard number is the **tag-triggered build: ~30 min** (the from-source
maplibre-native C++ core dominates). With cold caches, such as after a
maplibre-native rev change, Windows is the long pole: v0.5.0 took 66 min
(Windows) against 28 to 37 min for the other four targets; v0.7.0, also after a
rev change, took 46 min end to end (Windows 43 min, Linux 22 to 28 min, macOS 29
to 34 min, `harden-linux-appimage` 2 min). Everything else is fast.

**GitHub sometimes has no macOS arm64 runner free.** A job that waits too long is
cancelled with the annotation "The job was not acquired by Runner of type hosted
even after multiple attempts ... capacity constraints", after about 15 minutes in
the queue. `gh pr checks` lists the run as `fail` even though nothing ran. Read
the annotation before investigating
(`gh api repos/SuperManifolds/Turnout/check-runs/<job-id>/annotations --jq '.[].message'`)
and re-run with `gh run rerun <run-id> --failed`. The v0.7.0 release hit it seven
times across PR, CI and prerelease runs; each re-run went green.

### Phase 0: Preflight & version

- **Claude** confirms the ground is solid, reporting only what needs a decision:
  - **The local git state is clean before touching anything.** Assess up front,
    because a messy tree derails the version-bump PR (a stale local branch, a
    detached/behind `main`, or leftover staged changes will collide when you cut
    `release/vX.Y.Z`). Verify and reset to a known-good base:

    ```sh
    git fetch origin main --tags
    git status --porcelain          # want empty
    git rev-parse HEAD origin/main  # local main should match origin
    git branch --list 'release*'    # delete any stale release branches first
    ```

    If dirty: stash/discard, `git checkout main && git reset --hard origin/main`,
    and delete stale `release*` branches — *then* start. Don't build the bump on
    top of a divergent tree.
  - **Apple Developer agreements are current.** A lapsed Apple Developer Program
    License Agreement fails the macOS build at *notarization* with `HTTP 403: A
    required agreement is missing or has expired` — after ~30 min of build, not at
    tag time. It needs no code change, only the account holder accepting the
    agreement at <https://developer.apple.com/account> (and App Store Connect →
    Agreements). Flag it to the releaser to confirm before tagging.
  - `main` is current locally and nothing release-blocking is unmerged. If a PR
    *should* ship (an open fix the release is waiting on), flag it — it must be
    merged before tagging.
  - **CI is green on the real shipping commit.** Because CI skips non-`main`-based
    PRs, check the latest `ci.yml` run for `main`'s HEAD, not a branch:

    ```sh
    gh run list --repo SuperManifolds/Turnout --workflow ci.yml --branch main --limit 5 \
      --json headSha,status,conclusion,displayTitle \
      --jq '.[] | "\(.headSha[0:8]) \(.status)/\(.conclusion) \(.displayTitle)"'
    git rev-parse origin/main   # HEAD must match a green run above
    ```

  - **The prerelease build is green on `main`'s HEAD too.** `ci.yml` runs
    `cargo test`, which never bundles and sets no deployment target, so
    bundle-config failures only show in `prerelease.yml`. v0.5.0 hit one: the
    maplibre-native core requires macOS 14.3, and the macOS release build failed
    against Tauri's default 10.13 minimum while CI stayed green.

    ```sh
    gh run list --repo SuperManifolds/Turnout --workflow prerelease.yml --branch main --limit 3 \
      --json headSha,status,conclusion \
      --jq '.[] | "\(.headSha[0:8]) \(.status)/\(.conclusion)"'
    ```

    A failed macOS or Windows job here fails the tagged build the same way, so
    fix it before tagging. Read only the run for `main`'s HEAD: `prerelease.yml`
    uses `concurrency: prerelease` with `cancel-in-progress: true`, so merging
    several PRs in a row cancels every earlier run, and those cancellations mean
    nothing. Not every failure is the code either. On v0.7.0 the Windows job
    failed because vcpkg got `HTTP 504` from github.com three times downloading
    libuv (`vcpkg install failed after 3 attempts`); the next run passed with no
    change. The `error: patch failed ... patch does not apply` lines above the
    cmake step are harmless: maplibre-native-rs's build script tries each patch,
    and a failed forward check followed by a passing `--reverse --check` means
    the patch is already applied. The real error is the last one before
    `build script failed`.

  - **A toolchain or target change means CI green is NOT enough.** If anything
    since the last tag touched `rust-toolchain.toml`, the CI toolchain setup, or
    the target list, flag it: **CI only builds host targets — it never exercises
    the release's cross-compilation** (macOS x86 on the arm64 runner, the arm64
    Linux/macOS targets). The pinned toolchain must itself carry *every* target
    the release matrix builds (`x86_64-apple-darwin`, `aarch64-apple-darwin`):
    `rustup target add` in the CI action installs
    against the *default* toolchain, not a `rust-toolchain.toml`-pinned one. A
    green CI on such a change can still fail the release build ~10 min in with
    "target … is not installed" (this bit v0.4.1).

- **Claude proposes the version, you confirm.** Per [SemVer](https://semver.org/):
  **minor** (`v0.3.0`) if anything since the last tag is a user-facing feature,
  **patch** (`v0.2.1`) if it's only fixes. Derive it from the PR/commit prefixes:

  ```sh
  git describe --tags --abbrev=0                          # last release tag
  git log --no-merges <last-tag>..origin/main --format='%s' | cat
  ```

  Any `feat`/breaking change → minor. Refactor/chore/ci/perf-only with fixes →
  patch. Propose `$VERSION` with the one or two changes that drove the call.

  **Present the version as a structured choice (the options UI / `AskUserQuestion`),
  not a prose question** — one option per candidate bump (e.g. `v0.3.0` minor vs
  `v0.2.1` patch), each labelled with what drove it, so the releaser picks rather
  than free-types. Same for any other either/or gate in this loop (dry-run vs
  direct tag, etc.).

### Phase 1: Version bump PR

The bump ships as its own small PR so CI runs on it before the tag.

- **Claude** bumps the version everywhere the release reads it, to one value:
  - `python3 .github/scripts/set_app_version.py 0.3.0` sets
    `crates/turnout-app/Cargo.toml` and its `Cargo.lock` entry (the app,
    bundle, updater and Sentry version).
  - `crates/turnout-backend/Cargo.toml` `[package] version` (`USER_AGENT` and
    the stored `last_seen_version`), then `cargo check` so `Cargo.lock` follows.
    Leave `packaging/bridge-probe` at `0.8.0`: it stands in for v0.8.0 installs.
- **You** open the PR on a branch (`release/v0.3.0`), base `main`, title
  `chore: prepare v0.3.0 release`. Let CI go green, then merge.
- Note the merge commit — the tag goes on it.

### Phase 2: Changelog

The changelog is **hand-written and user-facing** — no generator. Users care
about features, fixes, and "it's faster now", not refactors or internals.

- **Claude** builds it from the commits since the last release:

  ```sh
  git log --no-merges <last-tag>..origin/main --format='%h %s' | cat
  ```

- **Translate, don't transcribe.** Group into **New Features / Improvements / Bug
  Fixes / Performance**. Each line is what a player would notice. Rules:
  - **Exclude** internal-only work: `refactor`, `chore`, `ci`, dependency bumps,
    test-only changes, and anything a user can't see. If a refactor made things
    faster, it becomes a Performance line ("~2× faster tile rendering on
    Windows"), not a refactor line.
  - **Don't re-list** what a previous release already shipped — diff against the
    last release's notes (`gh release view <last-tag> --json body`).
  - Plain language, no jargon (no "MVT", "spawn_blocking", internal identifiers).
  - Match Turnout's product vocabulary (ORM Layers, overlays, groups, tile
    sources) from the app and README.
- **Format** — mirror the previous release's notes (`gh release view <last-tag>
  --json body`) so the style stays consistent:
  - Lead with sections; the GitHub release title already shows the version, so a
    top `# Turnout vX.Y.Z` heading is optional.
  - One `## <Section>` per group. A feature-heavy release reads best with
    **themed** sections a player recognizes (e.g. *ORM Layers*, *Overlays*,
    *Offline maps* — the shape v0.2.0 used); a small release can use the plain
    **New Features / Improvements / Bug Fixes / Performance** buckets. Group by
    what the reader cares about, not by commit type.
  - Each entry is a bullet: a short **bold lead-in sentence ending in a period**,
    then one plain sentence on what changed and why it matters. No em dashes, no
    `(#PR)` refs, no commit hashes, no author handles.
  - A raised OS minimum or dropped platform goes first, in a `## Requirements`
    section that names the version to stay on. Auto-update installs the new build
    on machines that can't run it.
  - Scannable: a handful of bullets per section, most impactful first.

  Example shape:

  ```markdown
  ## New Features
  - **ORM Layers.** Overlay live OpenRailwayMap data in NIMBY Rails, split into
    toggleable underground / ground / elevated levels.
  - **Offline tile download.** Save map tiles for an area to use offline.

  ## Improvements
  - **Apple Maps just works.** Access tokens refresh automatically, so tiles no
    longer stop loading when the key expires.

  ## Performance
  - **~2× faster map rendering on Windows.**

  ## Bug Fixes
  - **Area selection stays aligned.** The selection box now matches the map while
    you draw it.
  ```
- **You** approve the wording. This becomes the release body in Phase 6; hold it.

### Phase 3: Tag & trigger

> **Gate:** the bump PR is merged, CI is green on the merge commit, and you know
> its SHA.

- If this release changed the packaging / signing / `latest.json` pipeline, run
  a candidate first (`git tag v0.3.0-rc.1 <sha> && git push origin v0.3.0-rc.1`),
  confirm every bridge lane passes, then delete tag + draft
  (`gh release delete v0.3.0-rc.1 -R SuperManifolds/Turnout --yes --cleanup-tag`).
  Otherwise skip.
- **You** tag the merge commit by its explicit SHA (never `HEAD`/`origin/main` —
  `main` may move) and push:

  ```sh
  git fetch origin
  git tag -a v0.3.0 <merge-sha> -m "Turnout v0.3.0"
  git push origin v0.3.0        # triggers release.yml
  ```

### Phase 4: Monitor the build

- **Claude** watches the tag's `release.yml` run to a terminal state and reports
  once. The build is ~30 min plus the bridge lanes, so don't hand-poll. Flag
  any failed job, especially a signing/notarization failure or a red bridge lane
  (an install type that would not update).

  ```sh
  gh run list --repo SuperManifolds/Turnout --workflow release.yml --limit 5 \
    --json databaseId,headBranch,status,conclusion \
    --jq '.[] | select(.headBranch=="v0.3.0") | "\(.databaseId) \(.status)/\(.conclusion)"'
  gh run watch <run-id> --repo SuperManifolds/Turnout --exit-status
  ```

  **`gh run watch` can exit 0 on a transient `HTTP 502` without the run actually
  finishing** (seen twice during the v0.3.1 release). Don't trust the watcher's
  exit code — after it returns, re-confirm the real terminal state before acting:

  ```sh
  gh run view <run-id> --repo SuperManifolds/Turnout --json status,conclusion \
    --jq '"\(.status)/\(.conclusion)"'   # want completed/success
  ```

  If it's still `in_progress`, re-run `gh run watch`. **Benign annotations** you'll
  see and can ignore: `Node.js 20 is deprecated…` and `Cache reservation failed:
  You have reached your configured budget, your cache is now read only` — neither
  fails the build.

  If a platform fails to build, the tag can be re-pushed after a fix (see *Fixing
  a broken release*). A partial matrix means missing assets — don't publish.

### Phase 5: Verify the draft

The build made a **draft** release. Confirm it's whole before publishing.

- **Claude** confirms every expected asset is present (all five platforms +
  their installers + `.sig` files + `latest.json`):

  ```sh
  gh release view v0.3.0 --repo SuperManifolds/Turnout --json isDraft,assets \
    --jq '{draft: .isDraft, assets: [.assets[].name]}'
  ```

- **Claude** confirms `latest.json` names the new version and all 15 platform
  keys (`publish-to-draft` writes it after every bridge lane is green and runs
  `verify_release.py` on it):

  ```sh
  gh release download v0.3.0 --repo SuperManifolds/Turnout --pattern latest.json -O - | jq '{version, platforms: (.platforms|keys)}'
  ```

  `version` must equal the release version, `platforms` must include the Linux
  targets, and each platform must have a non-empty `signature`. Anything missing
  → do not publish; investigate `publish-to-draft`. The platform `url`s are
  pinned to the tag (`releases/download/<tag>/<asset>`). Check the signatures,
  and check the asset names against the previous release:

  ```sh
  gh release download v0.3.0 --repo SuperManifolds/Turnout --pattern latest.json -O - \
    | jq -r '.platforms | to_entries[] | "\(.key) sig=\(.value.signature|length) \(.value.url)"'
  diff <(gh release view <last-tag> --repo SuperManifolds/Turnout --json assets --jq '.assets[].name' | sort) \
       <(gh release view v0.3.0 --repo SuperManifolds/Turnout --json assets --jq '.assets[].name' | sort)
  ```

### Phase 6: Publish

> **Gate:** Phase 5 clean — all assets present, `latest.json` correct.

- **You** replace the draft's auto-generated notes with the Phase 2 changelog and
  publish it as a full, latest (non-prerelease) release. Publishing as *latest* is
  what repoints the updater endpoint and the README download links. To roll out
  platform by platform, publish with a partial `latest.json` first
  (`RELEASING.md`, "Publish in stages") instead of the full one below.

  ```sh
  gh release edit v0.3.0 --repo SuperManifolds/Turnout \
    --notes-file <changelog.md> --draft=false --latest --prerelease=false
  ```

  (Editing the body in the GitHub UI and clicking "Publish release" is equivalent
  — just ensure "Set as the latest release" is ticked and "pre-release" is not.)

  **`gh release edit` can return `HTTP 504` and still have applied the publish**
  (seen in the v0.4.2 release — the edit went through, draft flipped to published,
  notes updated). Don't blind-retry or assume it failed: re-read the release state
  first, and only re-run the edit if `isDraft` is still `true`.

  ```sh
  gh release view v0.3.0 --repo SuperManifolds/Turnout --json isDraft,isPrerelease \
    --jq '"draft=\(.isDraft) prerelease=\(.isPrerelease)"'   # draft=false means it published
  ```

### Phase 7: Post-publish verify

- **Claude** confirms the release is live and *latest*, and that the updater will
  serve it:

  ```sh
  gh release view --repo SuperManifolds/Turnout --json tagName,isDraft,isPrerelease \
    --jq '"latest=\(.tagName) draft=\(.isDraft) prerelease=\(.isPrerelease)"'
  curl -sL https://github.com/SuperManifolds/Turnout/releases/latest/download/latest.json | jq .version
  ```

  `latest` must be the new tag, `draft=false`, `prerelease=false`, and the
  updater `latest.json` `version` must equal the release. Optionally spot-check a
  README download link resolves (`curl -sI .../releases/latest/download/Turnout_aarch64.dmg`).
- An in-app auto-update from the previous version is the real end-to-end proof if
  a machine on the old version is handy.

### Phase 8: Improve the skill

Leave the skill better than you found it. For each rough spot, broken command, or
"what now?" during the release, name the concrete edit that would have prevented
it, and refine the time anchors with what this run actually took. Propose the
edits; the releaser approves; land them in a separate post-release PR.

## Fixing a broken release

First decide whether the failure was **the code/config** or **something external
and transient** — the recovery differs.

**Transient / external failure (no code change needed)** — e.g. notarization
`403` from a lapsed Apple agreement, a flaky network step, a cache miss. Fix the
external cause (accept the agreement, etc.), then **re-run only the failed jobs on
the same run — do NOT re-tag:**

```sh
gh run rerun <run-id> --failed --repo SuperManifolds/Turnout
```

This re-runs just the failed matrix jobs *and* the downstream jobs that were
skipped because of them (e.g. `bridge` and `publish-to-draft`), reusing the
successful builds and the same draft release. It's faster and cleaner than a re-tag, and
avoids rebuilding the platforms that already passed. Re-verify (Phase 5), publish
(Phase 6).

**Code/config failure (needs a source change)** — re-tag after landing the fix:

1. Land the fix in `main`; confirm CI green on the fix commit.
2. **Delete the existing draft release for the tag first** (by ID — this leaves
   the git tag intact):

   ```sh
   gh api repos/SuperManifolds/Turnout/releases \
     --jq '.[] | select(.tag_name=="v0.3.0") | "\(.id) draft=\(.draft) assets=\(.assets|length)"'
   gh api -X DELETE repos/SuperManifolds/Turnout/releases/<stale-draft-id>
   ```

   The re-tagged build's `publish-to-draft` uploads into the first draft it
   finds for the tag; a stale draft from the failed run would receive the new
   assets beside the old ones. Delete by ID, never with `--cleanup-tag`, so the
   tag survives.
3. Re-tag the fix commit by explicit SHA and force-push to re-run the build:

   ```sh
   git tag -f -a v0.3.0 <fix-sha> -m "Turnout v0.3.0"
   git push -f origin v0.3.0
   ```

   The re-run recreates the draft and rebuilds/re-signs. Re-verify (Phase 5) and
   publish (Phase 6).

Prefer either recovery only before the release is published. Once users may have
auto-updated, ship a new patch version (`v0.3.1`) instead of moving a published tag.
