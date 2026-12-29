# Releasing

The crates of this repository depend on crates of `tutti-units` (`tutti-units`, `tutti-param`), `tutti-buffers`,
`tutti-graph` (`tutti-graph-node`) `tutti-dsp` (`tutti-dsp-section`, `tutti-dsp-interpolation`, `tutti-dsp-oscillator`, `tutti-dsp-splice`), `tutti-midi-spec` (`tutti-ump`, `tutti-midi1`,
`tutti-midi-set`, `tutti-universal-sysex`, `tutti-mpe`, `tutti-general-midi`, and `tutti-midi-ci-profiles` for tests), which are git
dependencies pinned by revision until they are published, and crates.io refuses a crate with a git
dependency. The order is fixed: `tutti-units`, `tutti-buffers`, `tutti-graph`, `tutti-dsp`, `tutti-midi-spec` are published first,
then the crates here, lowest level first (`tutti-nodes-control`, `tutti-nodes-idle` and `tutti-voice-allocation`, then `tutti-nodes-filter`,
`tutti-nodes-oscillator`, `tutti-nodes-gain` and `tutti-nodes-cv`). `tutti-nodes-contract` is `publish = false` and is never released.

The crates here have independent versions. Each crate's `version` is in its own manifest, and a
crate is bumped only when it, or a crate of this repository it depends on, changed; the
dependency requirements between the crates stay in the root `[workspace.dependencies]`, where
release-plz updates them. Each crate has its own `CHANGELOG.md` next to its `Cargo.toml` (there is
no root changelog), and its own tag and GitHub release named `<crate>-v<version>`. `semver_check`
grades each bump against that crate's last release, so a breaking change (`!` in the commit) makes
only the crates it touches, and the crates that depend on them, take a new major or minor.

The release is gated by CI. `release.yml` runs when the `ci` workflow completes for a push to
`main` with the conclusion `success`, and it checks out exactly the commit CI ran on; a red or
cancelled workflow releases nothing. It can also be started by hand (`workflow_dispatch`), which does
not wait for CI. The tests in a release build run here and not in `ci`, which has them in a debug
build: a job of `release.yml` runs them, and nothing is published unless it passes. To run them
before that, see the commands in the [Contributor Guide](docs/dev-guide/src/testing.md#commands). One job opens or updates the release PR (version bumps and changelogs of the
crates that changed); the other publishes every crate whose version on `main` is not on crates.io
yet, in dependency order, once that PR has merged.

## Secrets and switches

- `CARGO_REGISTRY_TOKEN` (repository secret): publishes to crates.io.
- `RELEASE_PLZ_TOKEN` (repository secret): a personal access token or GitHub App token with contents
  and pull-requests write. The release PR is opened with it, because a pull request opened with
  `GITHUB_TOKEN` triggers no workflow and the required `CI result` check would never run on it.
- `RELEASE_ENABLED` (repository variable): the jobs of `release.yml` stay off until it is `true`.

## After the upstream crates are published

Make these changes in one pull request, before the first release:

1. In the root `Cargo.toml`, replace each `git` + `rev` entry (`tutti-units`, `tutti-param`,
   `tutti-buffers`, `tutti-graph-node`, `tutti-dsp-section`, `tutti-dsp-interpolation`, `tutti-dsp-oscillator`, `tutti-ump`, `tutti-midi1`, `tutti-midi-set`, `tutti-universal-sysex`, `tutti-mpe`,
   `tutti-general-midi`, `tutti-midi-ci-profiles`, `flush-denormals`)
   by the published version. `tutti-graph-node`'s `testing` feature, which the contract crate turns on,
   is part of the published crate.
2. In `deny.toml`, remove the `allow-git` list.
3. In `.github/workflows/ci.yml`, remove `continue-on-error` from the `cargo package --workspace`
   step, and the `cargo xtask check-revisions` step (in the `check` job) with its gate in `xtask/`, which
   refuses a lockfile with no git package of a tutti-audio repository.

Until then the `package` job checks the manifests (the files of each package and at most five
keywords of at most 20 characters) and `cargo package` itself cannot resolve the git dependencies.
