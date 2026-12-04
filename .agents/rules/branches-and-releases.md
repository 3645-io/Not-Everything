# Branches and releases

## Where the repository lives

The project lives on GitHub at `3645-io/Not-Everything`, a public repository. Task PRs go into `dev` there.

## Branches

`main` is the default branch and holds released code. All development goes into `dev`, then an `rc/X.Y.Z` branch, then `main`, so `main` only ever holds what a release candidate tested.

- Task branches are cut from `dev`: `feature/<run id>-<short-slug>` for a plan run, and `bugfix/<description>`, `feature/<description>` or `chore/<description>` for anything else, with one PR each into `dev`. PR titles are a plain summary.
- Task PRs are squashed; release and back-merge PRs use merge commits.
- CI runs on pull requests, and by hand for the release-PR check. Standard GitHub runners are free for public repositories, but still run every check locally first (`runs.md`) and push a PR branch only when it is ready.
- Merge and publish only with the owner's go-ahead and after every CI check passes.

## Versions

- A release bumps the minor version (0.2.0, 0.3.0), a hotfix the patch. A hotfix's `rc/X.Y.(Z+1)` is cut from the release tag `release/vX.Y.Z`.
- The version stays X.Y.Z (the root `Cargo.toml`); release candidates and betas carry the label X.Y.Z-RC-N or X.Y.Z-beta-N, N counting from 1 per version.
- The build number is major×10000 + minor×100 + patch (0.2.0 is 200), so minor and patch stay below 100.

## A release

1. `dev` already carries version X.Y.Z. Add its `CHANGELOG.md` entry on `dev`, then cut `rc/X.Y.Z` from `dev`.
2. Only bugfix PRs (squashed) and merges of `main` go into the rc branch.
3. Each release candidate is, on that branch, `scripts/perf-check.sh --tier rc --out <perf dir>` and then `scripts/release-macos.sh --rc --perf <perf dir> --publish target/<label>`: it tags `release/vX.Y.Z-RC-N` and makes a GitHub pre-release whose notes end with the Performance section, this candidate against the previous release and the targets (`performance.md`). The script refuses without a passing check of the same code (the same commit, or one that differs only in documents, scripts and tests); a failing metric holds the release unless the owner approves it as an exception, or approves releasing on targets (`--targets-only`, which lets a metric that is only slower than its baseline through and names it in the notes).
4. The release PR `rc/X.Y.Z` → `main` passes CI only when its head is the latest RC tag and contains `main`, and the version is new (`scripts/check-release-pr.sh`).
5. After it merges, `scripts/release-macos.sh --perf <perf dir> --publish target/release-X.Y.Z` on `main` builds the release from the RC's tree, with the RC's performance run (the same code, so no second run): it tags `release/vX.Y.Z` and makes a full GitHub release with the `CHANGELOG.md` entry and the Performance section as notes.
6. Then a back-merge PR `main` → `dev`, which also moves `dev` to the next minor version, adds the release's `metrics-X.Y.Z.txt` as `docs/gates/releases/X.Y.Z.txt`, and makes its measured values the new baseline in `docs/gates/perf-baseline.toml` (`docs/gates/performance.md`, "Changing the baseline").

The first release from a fresh repository: `main` and `dev` start identical, so a PR from `rc/X.Y.Z` into `main` would have nothing to merge. Give `rc/X.Y.Z` one commit before RC-1 (for example the changelog entry's real date) so the release PR can exist.

Never move or delete a release or a tag; that is the owner's step.

## Betas

`scripts/release-macos.sh --beta target/<label>` on `dev`: signed but not notarized, and kept locally. `--publish` only pushes the tag `beta/vX.Y.Z-beta-N`; a beta gets no GitHub page.

## The Preview app

Release candidates and betas are a separate app, so testing never touches the daily one, its settings, its index or its Full Disk Access grant: Not-Everything Preview (`io.3645.not-everything.preview`, data folder `~/Library/Application Support/Not-Everything Preview/`, command `not-everything-preview`, default hotkey Option+Shift+Space, Launch at Login off). `fx-channel` sets the identity at compile time from `NE_CHANNEL` (`release`, `rc` or `beta`) and `NE_CHANNEL_NUMBER`; a bad value fails the build.

## The release script

`scripts/release-macos.sh`, not CI, makes every build, tag and GitHub page, on the owner's Mac: the Developer ID certificate and the notary profile live only in the owner's keychain, so CI can't sign or notarize.

- It refuses to build when `THIRD-PARTY-NOTICES.md` doesn't match `Cargo.lock` (`scripts/third-party-notices.sh --check`).
- It builds in release with the home folder mapped out of the binaries' paths (`--remap-path-prefix`) and stops if a binary still holds it.
- It signs the app (`make_bundle --app --sign-identity`) and the command with the owner's Developer ID, named by `NE_SIGN_IDENTITY` in the owner's environment (never in the repository; the team ID is read from the name's closing brackets), with the hardened runtime. It stops unless the app's designated requirement is the bundle ID plus that team, so Full Disk Access carries over between builds and certificate renewals.
- It puts the app in a drag-to-install DMG (with an Applications shortcut, UDZO, signed with the same identity).
- For releases and RCs it notarizes in two uploads with the keychain profile `not-everything-notary`, in Apple's order: first the app and the command in one zip, then, once Apple's ticket covers both and the app is stapled, the DMG built from the stapled app, which it staples once its ticket covers it. One upload is not enough: an app can only be stapled after its own notarization, and `syspolicy_check distribution` rejects an unstapled app inside a DMG.
- It writes the DMG, the zip, the CLI tarball (the command, `LICENSE`, `THIRD-PARTY-NOTICES.md`, `docs/cli.md`, checked to be root:wheel with no extended attributes, ACLs or file flags) and `SHA256SUMS.txt`. It stops unless a quarantined copy of the DMG passes `hdiutil verify`, `spctl --assess --type open` as "Notarized Developer ID" and `stapler validate` with the app inside passing the app checks, and a quarantined copy of the zipped app passes `codesign --verify --deep --strict`, `spctl --assess` as "Notarized Developer ID" and `syspolicy_check distribution` (the app checks).
- Without `--publish` it tags and publishes nothing and prints the commands it would run.
- If it stops while Apple still holds an upload (lost contact, a closed terminal), finish with `scripts/release-macos.sh --resume OUT_DIR [--publish]`, which carries on at the stage it stopped in and never rebuilds or uploads again a stage that was uploaded. Check an upload with `xcrun notarytool history --keychain-profile not-everything-notary`.
- A release or an RC also carries Sparkle and publishes its update: see "Updates" below.
- Never ship an ad hoc or unnotarized release or RC: macOS makes users approve such a download with Open Anyway, and an ad hoc signature loses the Full Disk Access grant on every update.
- Renew the certificate before it expires on 4 Dec 2027.

## Updates

The release app and the Preview app update themselves with Sparkle 2 (`SECURITY.md` says what that means for users); a beta has no updater. The app loads `Sparkle.framework` from its bundle at launch and reaches it by name, so builds without it (tests, CI, `cargo run`, a beta) have no updater and need no download. `crates/fx-ui-macos/src/updates.rs` holds the feed URLs and the Info.plist keys per channel.

- **Feeds.** The release app reads `https://updates.3645.io/not-everything/appcast.xml`, the Preview app `https://updates.3645.io/not-everything/preview/appcast.xml`. A Preview build never names the release feed. A feed holds one `<item>` per version, newest first; a published version is never replaced.
- **Build numbers.** The release's `CFBundleVersion` is the version's build number (700). A release candidate's adds its own number (700.1, 700.2), because Sparkle compares the parts, so RC-2 replaces RC-1 on the Preview feed.
- **Keys.** The EdDSA private key lives in the owner's login keychain (made once with Sparkle's `generate_keys`, which agents never run, and backed up: losing it strands every installed copy). Its public half goes in `scripts/sparkle-public-key.txt`, which `make_bundle` writes into the app. The release script refuses a release or an RC while that file is empty, and, before building, unless the keychain's key signs something that public key verifies (`scripts/publish-update.sh --check-key`). `NE_SPARKLE_KEY_FILE` names a key file instead of the keychain, for tests only. Never change the public key without a plan: installed copies refuse updates signed with another.
- **Sparkle itself.** `scripts/fetch-sparkle.sh` downloads the pinned version from Sparkle's GitHub releases into `NE_SPARKLE_CACHE` (default `.agents/local/sparkle`), refuses a file whose SHA-256 isn't the pinned one and unpacks it. Moving to a newer Sparkle means changing the version, URL and checksum in that script, in a PR of its own, with the checksum GitHub publishes for the asset. `make_bundle` copies the framework in, cuts it to arm64 without its XPC services (they serve sandboxed apps only) and signs it from the inside out with the app's identity and the hardened runtime, before the app. The notices go in `about.hbs`.
- **Publishing.** After the GitHub release, `scripts/publish-update.sh` signs the notarized zip, adds the version to the channel's feed (`fx-appcast`, with the CHANGELOG entry as notes), signs the feed, and uploads the zip first (immutable, cached for good), then the feed last (`Cache-Control: no-cache`), then checks that the host serves the same bytes. Before the upload it asks the bucket, never the public host, whether the zip is there: Cloudflare keeps a 404 it served, which hid 0.7.0-RC-1's zip from the check after its upload and stopped the publish before the feed. A zip the bucket holds with other bytes stops the publish; the same bytes skip the upload, so running the script again on the release folder (with a new `--out`) finishes a publish that stopped after the zip. `scripts/release-macos.sh` runs it; without `--publish` it prints exactly what it would upload and uploads nothing. The bucket is reached only in the marked section of that script (`upload_object`, and `bucket_object` for the look before the upload), using the AWS tool against the R2 bucket `not-everything-updates`, with its endpoint and an access token read from the owner's login keychain (generic passwords of the service `not-everything-r2`; `NE_UPDATES_ENDPOINT`, `NE_UPDATES_PROFILE` and `NE_UPDATES_BUCKET` override them). The first release candidate with an updater, and the first release, need the owner to have made the bucket, the custom domain and the token.
- **Rolling back** means uploading the previous feed again (the script keeps it as `update/appcast-before.xml` in the release folder) with the same no-cache header. A bad zip is never deleted or replaced: publish the next version.
- **Testing locally.** A `measure` build takes `--update-feed URL`, and `make_bundle --local-networking` allows an HTTP feed on this Mac; never ship either. The round trip: two Preview apps (build numbers 700.1 and 700.2) made with the framework and a throwaway test key (`openssl genpkey -algorithm ed25519`, never in the repository or the keychain), a feed served by `python3 -m http.server --bind 127.0.0.1`, and the first app updating itself to the second. Full Disk Access carrying over needs Developer ID builds.
- **First release with an updater.** 0.6.0 and earlier have none, so everyone installs the first release that has one by hand once; self-updates start from there. The first real round trip is Preview RC-1 to RC-2.
