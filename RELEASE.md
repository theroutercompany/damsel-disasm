# Release Runbook

This repo publishes GitHub Releases from tags. The workspace is still
`UNLICENSED`: the final public license decision is deferred, so a release
grants no license beyond what the owner states.

What is enabled in this pass:
- one macOS arm64 CLI release artifact
- one mutable nightly prerelease named `nightly`
- semver-tagged beta prereleases such as `v0.1.0-beta.1`
- stable releases tagged `vX.Y.Z`, matching the workspace version exactly
- focused release-time verification
- checksum generation
- signing/notarization scaffolding that is conditional on Apple secrets

What is intentionally not enabled yet:
- crates.io publishing
- Windows or Linux binary release targets
- Homebrew, installers, or package-manager integrations
- notarization/signing enforcement as a hard requirement
- a public license and public support commitments

## Channel Behavior

### Nightly

- Triggered by GitHub Actions `schedule` and `workflow_dispatch`.
- Publishes or updates a single mutable private prerelease tagged `nightly`.
- Intended for continuous internal validation and manual recovery builds.
- Nightly release notes must include:
  - commit SHA
  - UTC build time
  - artifact name
  - signing state (`unsigned` unless release secrets are configured)
  - support matrix reminder

### Beta

- Triggered by pushing a tag that matches `vX.Y.Z-beta.N`.
- Tag must match the workspace version declared in the root `Cargo.toml`:
  - workspace version `0.1.0`
  - valid beta tags `v0.1.0-beta.1`, `v0.1.0-beta.2`, etc.
- Each beta tag produces a new immutable private prerelease.
- Beta release notes must include:
  - tag version
  - commit SHA
  - macOS arm64 install instructions
  - host/degraded-support notes

### Stable

- Triggered by pushing a tag that is exactly `v<workspace version>`, for
  example `v1.0.0` for workspace version `1.0.0`.
- `CHANGELOG.md` must have a `## [X.Y.Z]` section for that version; its
  text is appended to the release notes, so it is the public description of
  the release. Validation fails without it.
- Each stable tag produces one immutable release, marked as the latest
  release and not as a prerelease.

### Rebuild a tag

If a tag's run fails for a reason outside the code (most often: no macOS
arm64 runner was acquired), run the `release` workflow by hand with the
`release_tag` input set to the existing tag (`v1.0.0`, `v1.0.0-beta.2`). It
builds and publishes that tag's commit on its beta or stable channel.
A stable rebuild marks that release as the latest one, so rebuild an older
stable tag only before a newer one exists.

## Operator Flow

### Create a beta release

1. Confirm the root workspace version in `Cargo.toml`.
2. Create a matching beta tag, for example:

```sh
git tag v0.1.0-beta.1
git push origin v0.1.0-beta.1
```

3. Wait for `.github/workflows/release.yml` to:
   - validate the tag/version contract
   - run focused verification
   - build the macOS arm64 artifact
   - package archive + checksum
   - publish the private prerelease

### Trigger a nightly release manually

1. Open the `release` workflow in GitHub Actions.
2. Use `Run workflow` on the desired branch or recovery ref.
3. The workflow will update the existing `nightly` prerelease instead of creating a new permanent release.

## Apple Signing / Notarization Secrets

The release workflow is designed to publish **unsigned** artifacts when Apple secrets are absent. When the full Apple secret set is present, the workflow can sign the packaged binary and perform notarization submission.

Expected secret names:
- `APPLE_CERTIFICATE_P12_BASE64`
- `APPLE_CERTIFICATE_PASSWORD`
- `APPLE_SIGNING_IDENTITY`
- `APPLE_ID`
- `APPLE_APP_SPECIFIC_PASSWORD`
- `APPLE_TEAM_ID`

Behavior:
- if the required secret set is missing, release publishing continues with an unsigned artifact and the release notes explicitly say so
- if the secret set is present, the workflow imports the signing certificate into a temporary keychain, signs the `damsel` binary, prepares a notarization submission container, submits via `notarytool`, waits for the result, and republishes the signed archive

Current limitation:
- the current private release artifact is a `tar.gz` archive containing a raw CLI binary
- that format is acceptable for internal/private distribution, but it is not the ideal long-term container for a strict public notarization/stapling policy
- a later public-release pass may switch to a DMG/PKG or add an additional notarization-friendly container if enforced stapling becomes required

## Focused Release Verification

The release workflow must run this verification subset before publishing:

```sh
bin/disassembler-v2-alpha-validate.sh --require-external
```

Maintainers can reproduce the fixture-backed validation environment with Nix:

```sh
nix develop --command bin/disassembler-v2-alpha-validate.sh --require-external
nix flake check
```

The Nix flake is a tooling reproducibility gate. It does not replace hosted or
second-machine real-cache evidence for public-beta breadth.

With public-beta evidence packages, use the same validator to enforce the
real-cache breadth gate:

```sh
bin/disassembler-v2-alpha-validate.sh --require-external \
  --beta-evidence /tmp/damsel-real-cache-evidence \
  --beta-evidence /path/to/other-host-evidence
```

The underlying release subset is:

```sh
bin/disassembler-v2-alpha-validate-test.sh
cargo test -p damsel-cli
cargo test -p damsel-core
cargo test -p damsel-macho --tests
./fixtures/build-fixtures.sh --check
./fixtures/tests/build-fixtures-parity.sh
```

macOS verification also compares representative fixture disassembly against
LLVM's Mach-O tools:

```sh
bin/disasm-external-compare.sh
```

Local operator validation for public-beta readiness should also run the
real-cache smoke harness and record the unique cache UUIDs and sampled projected
images it validates:

```sh
bin/disassembler-v2-alpha-validate.sh --require-external --real-cache-archive /tmp/damsel-real-cache-evidence.tar.gz
bin/shared-cache-evidence-package.sh --verify /tmp/damsel-real-cache-evidence.tar.gz
bin/disassembler-v2-alpha-validate.sh --require-external --beta-evidence /tmp/damsel-real-cache-evidence.tar.gz --beta-evidence /path/to/other-host-evidence.tar.gz
bin/shared-cache-evidence-audit.sh /tmp/damsel-real-cache-evidence.tar.gz /path/to/other-host-evidence.tar.gz
bin/shared-cache-evidence-package-test.sh
bin/shared-cache-evidence-audit-test.sh
```

For hosted independent evidence, manually run the `real-cache evidence`
workflow on `macos-15` or `macos-26`, download the uploaded
`damsel-real-cache-evidence-*` artifact zip, verify it directly with
`bin/shared-cache-evidence-package.sh --verify`, and include that downloaded
zip in the same `--beta-evidence`/audit commands above.
When Blacksmith is enabled for the repo, prefer the manual `blacksmith real-cache
evidence` workflow on `blacksmith-6vcpu-macos-15` for the second independent
macOS release evidence package.

Release-time smoke checks on the built/package binary:

```sh
./damsel --help
./damsel doctor --help
./damsel cache --help
```

Shared-cache note:
- `cache --help` and `cache info fixtures/shared-cache-corpus/valid-single-arm64.cache` are mandatory release smokes.
- release smoke also runs one projected-image command and one cache-native linkage command against the synthetic corpus:
  - `cache sections fixtures/shared-cache-corpus/valid-single-arm64.cache /usr/lib/libobjc.A.dylib --exec`
  - `cache image-deps fixtures/shared-cache-corpus/internal-linkage-arm64.cache /usr/lib/libdispatch.dylib`
- Release verification keeps shared-cache scope read-only and offline:
  - read-only inspection/query only
  - Apple Silicon shared-cache sets only
  - no debugger transport
  - no cache mutation or rebuilding
- The implementation contract and follow-on roadmap live in:
  - `docs/specs/dyld-shared-cache-v1.md`
  - `docs/architecture/apple-runtime-analysis-architecture.md`
  - `docs/roadmaps/apple-runtime-analysis-roadmap.md`

## Future Toggle Points

These are intentionally deferred:
- notarization/signing as a mandatory gate
- additional binary targets (Linux / Windows)
- crates.io publish metadata and publish workflow
- package-manager and installer distribution
- final public license decision
