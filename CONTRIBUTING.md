# Contributing to bay

Thanks for helping. bay is built in the open, and bug reports, ideas and pull requests are all welcome.

## Before you start

- **A bug?** Email [hello@getbay.io](mailto:hello@getbay.io) with the command you
  ran, the `bay.result/1` it printed, and the output of `bay doctor`.
- **A feature or a new promise?** Email us first, so we can agree on the contract before you
  write code. bay's contracts change slowly on purpose.
- **A security problem?** Do not open a pull request. See [SECURITY.md](SECURITY.md).

## Build and test

You need the Rust toolchain named in `rust-toolchain.toml` (rustup installs it for you) and Git 2.54
or newer.

```sh
git clone https://github.com/gudjon/bay
cd bay
cargo build
cargo fmt --check
cargo clippy --all-targets
cargo test
```

The integration tests live in `tests/it/`. Most files test one promise, and each is named for what it proves.

## What a good pull request looks like

- **One change, one reason.** Small pull requests merge faster.
- **A new promise comes with a failure test** that fails without your change and passes with it.
- **A bug fix comes with a test** that reproduces the bug.
- **Every refusal says what to do next.** A new refusal has a stable reason, what the caller can still
  do, and when to retry.
- **Plain words.** Messages, docs and the changelog use short, plain sentences. Add a line to
  `CHANGELOG.md` under the next version for anything a user would notice.
- **No new dependency** without a reason in the pull request.
- `unsafe` is forbidden, and clippy's pedantic lints stay on.

## Help finish the Windows port

The port still needs:

- **A check sandbox.** bay runs checks under `bwrap` on Linux and `sandbox-exec` on macOS. Windows has none
  yet.
- **Views for checks.** `bay.viewRun` and `bay.viewShadow` serve their view over FUSE, on Linux only.
- **A runner service.** `bay runner install` writes a launchd agent or a systemd user unit. Windows needs its own;
  until then, keep `bay runner run` going in a terminal.
- **A run on Windows.** Nobody has run the ready build on Windows yet: install, `doctor`, `start`, `merge`
  and `bay update`.
- **An installer.** `install.sh` installs the macOS and Linux builds only.
- **Tests on Windows.** The gate compiles bay for Windows, but it does not run the tests there. The unit tests
  run on Windows; the integration tests are Unix-only.
- **Captured output.** A program that captures bay's output can wait until bay's background work ends.

Take one, and send a pull request.

## Organisation-neutral

bay is a general tool, and nothing in this repository is specific to one organisation. The rule, and the entry
test for a feature, are in [AGENTS.md](AGENTS.md#organisation-neutral).

## How code reaches `main`

bay checks its own code the way it asks you to check yours. There is no hosted CI. A maintainer runs
`scripts/gate.sh`, which runs fmt, clippy and the tests on the exact tree of the commit, records each
pass as signed `bay.evidence/1` in Git notes, and only then pushes `main`. When one to three tests of a
test program fail, each runs once more, alone. A test that then passes does not stop the gate: the gate's
output names it as flaky, and it is to be mended. You can verify the commit
at the tip of any push (this needs `ssh-keygen`):

```sh
git fetch origin 'refs/notes/bay/*:refs/notes/bay/*'
scripts/gate.sh --verify <commit>
```

So your pull request is reviewed here, then merged through the gate by a maintainer. You do not need a
signing key to contribute.

## Licence

By contributing, you agree that your contribution is licensed under the [MIT licence](LICENSE).
