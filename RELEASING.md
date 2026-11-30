# Releasing

Releases run only from GitHub Actions. release-plz owns the Rust version
(`Cargo.toml`) and `CHANGELOG.md`; this repository's workflow keeps the npm
version (`package.json`) aligned with it, publishes the crate first, publishes
npm second, and creates the `vX.Y.Z` tag only after both registries succeed.

## Pipeline

`.github/workflows/release.yml` runs on a push to the default branch
(`main`/`master`) and on manual `workflow_dispatch` from the default branch:

1. `verify` calls `ci.yml` (`workflow_call`): Rust fmt/clippy/test on Ubuntu,
   Windows, and macOS; guest-js and demo builds; demo clippy; MSRV 1.95;
   `cargo package`; and a Cargo/package version-alignment check.
2. `release` runs `release-plz release` and publishes the `Cargo.toml` version
   to crates.io. Tags and forge releases are disabled in `release-plz.toml`.
3. `publish-npm` checks that crates.io has that exact version, verifies
   `package.json` matches it, and publishes npm if the version is not already
   there.
4. `tag-and-release` verifies both registries again, then creates and pushes
   `vX.Y.Z` and the GitHub release. **This is the only place a release tag is
   created.**
5. `release-plz PR` opens or updates the next release PR. release-plz bumps
   `Cargo.toml`/`CHANGELOG.md`; a post-step in that job also bumps
   `package.json` to the same version and pushes it to the release PR branch.

The release PR's CI includes the Cargo/package version check, so the PR cannot
be green until the npm version is synced. Merging the PR moves the new version
to the default branch; the next push publishes it and, after both registries
succeed, creates the tag.

The tag commit has:

```text
Cargo.toml version == package.json version == vX.Y.Z == crates.io == npm
```

## Required secrets and variables

| Name | Kind | Purpose |
| --- | --- | --- |
| `RELEASE_PLZ_TOKEN` | secret (PAT) | Creates/updates release PRs and pushes the npm-version sync commit to the PR branch with a PAT so CI runs on the PR. Needs `contents: write` and `pull-requests: write`. |
| `CARGO_REGISTRY_TOKEN` | secret | crates.io API token with publish scope. **First crate publish only.** Delete it after trusted publishing works. |
| `NPM_TOKEN` | secret | npm granular automation token with publish rights. **First npm publish only.** Delete it after trusted publishing works. |
| `TAURI_PLUGIN_LARDER_FIRST_PUBLISH` | repository variable | `true` only while the crate does not exist on crates.io. Set it to `false` (or delete it) afterwards. |
| `TAURI_PLUGIN_LARDER_NPM_FIRST_PUBLISH` | repository variable | `true` only while the npm package does not exist. Set it to `false` (or delete it) afterwards. |

Repository settings:

- **Settings → Actions → General → Workflow permissions**: read repository
  contents is enough at the default level; jobs request the permissions they
  need.
- **Allow GitHub Actions to create and approve pull requests** must be enabled
  for the release PR job if it uses the default token. With the PAT above the
  PAT creates the PR, but enable it anyway for the documented release-plz flow.

Trusted publishing must name **this repository** and the workflow filename
**`release.yml`** exactly:

- **crates.io:** the crate page → Settings → Trusted Publishing → add the GitHub
  repository and workflow `release.yml`, environment empty.
- **npm:** the package page → Settings → Trusted publishing → GitHub Actions →
  repository and workflow filename `release.yml`. Enable the **`npm publish`**
  allowed action (trusted publishers created after 2026-09-03 default to
  `npm stage publish` only).

The release job uses release-plz's OIDC support; the npm job uses the npm CLI's
OIDC support (npm CLI ≥ 11.5.1, Node ≥ 22.14.0; the workflow uses Node 24).

## First release

1. Set both `*_FIRST_PUBLISH` variables to `true`.
2. Add `RELEASE_PLZ_TOKEN`, `CARGO_REGISTRY_TOKEN`, and `NPM_TOKEN`.
3. Make sure the versions are correct and push to the default branch:

   ```sh
   node scripts/bump-version.mjs 0.1.0
   node scripts/bump-version.mjs --check 0.1.0
   git add Cargo.toml package.json
   git commit -m "chore: release v0.1.0"   # skip if the version was already correct
   git push origin HEAD
   ```

4. If the push ran before the tokens/variables were configured, it fails without
   creating a tag. Configure them, then trigger the workflow:

   ```sh
   gh workflow run release.yml --ref main
   ```

   Replace `main` with the repository's default branch.

5. The workflow publishes the crate with the first-publish token, publishes npm
   with `NPM_TOKEN`, then creates `v0.1.0` and the GitHub release.
6. Configure crates.io and npm trusted publishing as described above.
7. Set both `*_FIRST_PUBLISH` variables to `false` (or delete them) and delete
   `CARGO_REGISTRY_TOKEN` and `NPM_TOKEN`. Keep `RELEASE_PLZ_TOKEN`.

## Regular releases

1. Commit changes to the default branch with conventional commit messages
   (`feat:`, `fix:`, etc.). release-plz opens or updates a release PR containing
   the next `Cargo.toml` version, `CHANGELOG.md`, and the synced `package.json`.
2. Wait for CI on the release PR, including the **version alignment** job, then
   merge it. Squash and merge commits both work because `release_always = true`.
3. The merge push publishes the crate with release-plz, publishes npm with the
   same version, and only then creates `vX.Y.Z` and the GitHub release.
4. release-plz opens the next release PR after the tag is visible.

Do not bump or tag by hand. If release-plz computes the wrong version, use:

```sh
release-plz set-version tauri-plugin-larder@1.2.3
```

and let the release PR flow continue.

## Retries and recovery

- `release-plz release` skips a crate version already on crates.io; the npm job
  skips a version already on npm. Re-running is safe.
- If the crate published but npm failed, rerun the workflow. The crate step
  skips; npm retries; the tag is created only after npm succeeds.
- If the tag exists but the GitHub release is missing, the tag job repairs the
  release.
- If the GitHub release creation fails after the tag is created, create it
  manually; the tag and packages are already done:

  ```sh
  gh release create v1.2.3 --generate-notes
  ```

- crates.io rate-limits new-crate publishes and may return HTTP 429. Wait for
  the time in the error, then rerun the failed job.
- The release concurrency group is non-canceling, so releases are serialized.

## Notes

- `release-plz.toml` sets `git_tag_enable = false` and
  `git_release_enable = false`; this workflow owns tags and GitHub releases so it
  can wait for npm. `release_always = true` means an unpublished `Cargo.toml`
  version is published on a default-branch push even outside a release PR.
- `semver_check = true`; breaking library changes force a major bump in the
  release PR.
- The release PR's npm sync step runs after release-plz; the resulting
  `package.json` commit triggers CI through the PAT.
- If the repository moves, update the trusted publisher configuration on both
  registries and the `repository` fields in `Cargo.toml` / `package.json`.
- The demo under `examples/tauri-app` is not published; it is built and linted
  by CI only.
