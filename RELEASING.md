# Releasing

Releases run only from GitHub Actions. Nothing is published from a local
machine. The workflow publishes first and creates the `vX.Y.Z` tag only after
both registries succeed, so a failed publish never leaves a tag pointing at an
unreleased version.

## Pipeline

`.github/workflows/release.yml` runs on:

- a push to the default branch (`main`/`master`) whose current
  `Cargo.toml`/`package.json` version does not have a `vX.Y.Z` tag yet;
- manual `workflow_dispatch` from the default branch (first release or retries).

The `prepare` job resolves the version, checks that `Cargo.toml` and
`package.json` agree, and skips when the `vX.Y.Z` tag and its GitHub release
already exist. Otherwise:

1. `verify` calls `ci.yml` (`workflow_call`): Rust fmt/clippy/test on Ubuntu,
   Windows, and macOS; guest-js and demo builds; demo clippy; MSRV 1.95;
   `cargo package`.
2. `publish-crates` publishes the crate. A version already on crates.io is
   skipped.
3. `publish-npm` publishes the npm package. A version already on npm is
   skipped.
4. `tag-and-release` creates and pushes `vX.Y.Z`, then creates the GitHub
   release with generated notes. It runs only after both publish jobs succeed.

The tag is the release marker. Do not push release tags manually.

## One-time setup

Configure these in GitHub → Settings → Secrets and variables → Actions.

| Name | Kind | Purpose |
| --- | --- | --- |
| `CARGO_REGISTRY_TOKEN` | secret | crates.io API token with publish scope. **First crate publish only.** Delete it after trusted publishing works. |
| `NPM_TOKEN` | secret | npm granular automation token with publish rights. **First npm publish only.** Delete it after trusted publishing works. |
| `TAURI_PLUGIN_LARDER_FIRST_PUBLISH` | repository variable | `true` only while the crate does not exist on crates.io. Set it to `false` (or delete it) afterwards. |
| `TAURI_PLUGIN_LARDER_NPM_FIRST_PUBLISH` | repository variable | `true` only while the npm package does not exist. Set it to `false` (or delete it) afterwards. |

The trusted publisher configuration must name **this repository** and the
workflow filename **`release.yml`** exactly:

- **crates.io:** the crate page → Settings → Trusted Publishing → add the GitHub
  repository and workflow `release.yml`, environment empty.
- **npm:** the package page → Settings → Trusted publishing → GitHub Actions →
  repository and workflow filename `release.yml`. Enable the **`npm publish`**
  allowed action (trusted publishers created after 2026-09-03 default to
  `npm stage publish` only).

The workflow uses `rust-lang/crates-io-auth-action@v1` for the temporary
crates.io token and the npm CLI's OIDC support (npm CLI ≥ 11.5.1, Node ≥
22.14.0; the workflow uses Node 24).

## First release

1. Set both `*_FIRST_PUBLISH` variables to `true`.
2. Add the two token secrets.
3. Make sure the versions are correct and push to the default branch:

   ```sh
   node scripts/bump-version.mjs 0.1.0
   node scripts/bump-version.mjs --check 0.1.0
   git add Cargo.toml package.json
   git commit -m "chore: release v0.1.0"   # skip if the version was already correct
   git push origin HEAD
   ```

4. If the first push ran before the tokens/variables were configured, the run
   fails without creating a tag. Configure them, then trigger the workflow
   manually:

   ```sh
   gh workflow run release.yml --ref main
   ```

   Replace `main` with the repository's default branch.

5. Wait for the workflow. It publishes crates.io and npm with the registry
   tokens, **then** creates tag `v0.1.0` and the GitHub release.
6. Configure trusted publishing on crates.io and npm as described above.
7. Set both `*_FIRST_PUBLISH` variables to `false` (or delete them) and delete
   `CARGO_REGISTRY_TOKEN` and `NPM_TOKEN`.

## Regular releases

1. Bump both versions and push the release commit:

   ```sh
   node scripts/bump-version.mjs 0.2.0
   node scripts/bump-version.mjs --check 0.2.0
   git add Cargo.toml package.json
   git commit -m "chore: release v0.2.0"
   git push origin HEAD
   ```

2. The push triggers the release workflow if `v0.2.0` does not exist yet. It
   runs CI, publishes with crates.io/npm trusted publishing, then creates
   `v0.2.0` and the GitHub release. No registry tokens are read.
3. If the push did not trigger a release (for example, a retry), run:

   ```sh
   gh workflow run release.yml --ref main
   ```

## Retries and recovery

- Re-running the workflow is safe: each registry skips a version that is already
  published, and the tag is created only after both succeed.
- If the crate published but npm failed, rerun. The crate step skips; npm
  retries; the tag is created once npm succeeds.
- If the tag exists but the GitHub release is missing, the `prepare` job detects
  the missing release, verifies/publishes as needed, and the tag job creates the
  release.
- If the GitHub release creation fails after the tag is created, create it
  manually; the tag and packages are already done:

  ```sh
  gh release create v0.2.0 --generate-notes
  ```

- crates.io rate-limits new-crate publishes and may return HTTP 429. Wait for
  the time in the error, then rerun the failed job.
- The release concurrency group is non-canceling, so releases are serialized.

## Notes

- Tags are created by the workflow, never by hand. A successful release means:
  both registry versions exist and the tag/GitHub release were created
  afterwards.
- The version check requires `Cargo.toml` and `package.json` to match.
  `scripts/bump-version.mjs` updates both.
- If the repository moves, update the trusted publisher configuration on both
  registries and the `repository` fields in `Cargo.toml` / `package.json`.
- The demo under `examples/tauri-app` is not published; it is built and linted
  by CI only.
