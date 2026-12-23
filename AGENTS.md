# bay — start here

For contributors and coding agents working in this repository. Read `README.md` first, then the docs at
https://getbay.io/docs: they describe what bay does today, page by page. Every docs page also reads as
markdown (add `.md` to its address).

Code and tests cite bay's design by name and section, as in `DESIGN` § 6. The design itself is not
published; when a comment and the public docs disagree, the code and its tests are the truth. A new comment
gives its reason in its own words, so a reader needs no private note to follow it. A commit title says what
changes for a user, in plain words and with no internal number.

## Build and test

```sh
cargo fmt --check
cargo clippy --all-targets
cargo test                                         # sha1 objects, files refs
BAY_TEST_FORMATS=sha256/reftable cargo test        # the same suite on SHA-256 and reftable
```

The integration tests build as one binary under `tests/it/`. A file named `gNN_*.rs` is the failure test
of one promise. Shared helpers are in `tests/it/support/`, and expected outputs in `tests/golden/`.

## When something is done

A promise is done when its failure test passes in bay's gate, and the pass is on record as a signed
`bay.evidence/1` note on that tree. Until then it is proposed.

- A new promise comes with a failure test.
- That test must first fail for a real reason: mutate the guard it protects, and watch it fail.
- Maintainers run `scripts/gate.sh`. It runs fmt, clippy and both test formats on the exact tree of
  `HEAD`, records each pass as evidence, then pushes. `scripts/gate.sh --verify <commit>` checks a record.
- There is no hosted CI. A pull request reaches `main` through a maintainer's gate run.
- Never force-push `main`.

## Pace

- While you work, run the failure test and the tests of the files you changed. Run the full suite once, in the
  gate. Run it again only when the tree changed.
- Small fixes share a release, about one a week. A fix goes out alone only when it unblocks someone now, such as
  a wrong merge, a lost result, a stopped runner or a first use that cannot start.
- Before each release, use bay as a newcomer: an empty home folder, a new small repository, and only the
  README. Take it from install to a merged change, then through a failing check and a conflict. What stops or
  misleads you is fixed first.
- For a change that is about speed: measure first, then fix the largest cause. Keep the change only when it is
  clearly faster and each test still passes. Put the times before and after in the commit message.
- A review by a fresh reader has two rounds at most. A request from another agent is input: check it against
  the code before you act on it.

## Do not reopen

- bay is not a code-review tool. Review is an outside producer of evidence, and bay never calls a model.
  No model sits in bay's decision path.
- bay does not carry any one organisation's merge tooling.

## One place, one truth

bay removes complexity, so it never adds a second place to look, a second copy of a fact, or a second concept to
learn.
- People act in the conversation they are already in. There is no dashboard, mirror or extra page.
- Each fact has one home:
  - Git holds the state.
  - `bay.result/1` is what a command says; its `say` sentence is derived from it.
  - The policy at the base holds the rules.
  - The registry holds the keys.
  - The skill holds the agent's guide.
  - The CHANGELOG holds the release notes.
- A new command or flag must take a step away from someone, not add one.
- The surface is budgeted: G312 counts the commands, flags, reason codes and plain words `bay help --json` lists. Growth
  raises the budget in the same commit, with one line on the step it takes away. The words a person never sees live
  in one list (`PLAIN_WORDS`, G311); the skill and the site are held to it.
- When a feature would need a second surface or a copy, extend the one home instead.

## Organisation-neutral

bay is a general tool. Nothing in this repository is specific to one organisation: no organisation's
names, hosts, paths, tools, trunk names, trailers, commands, defaults, examples or test fixtures. What an
organisation needs goes in its own `.bay/config.toml` and `.bay/policy.toml`, in a plugin behind a
public contract, or in its own docs. A feature that only makes sense for one organisation does not go
into bay. Defaults are plain Git ones: `main`, any host.

Being neutral is not enough to belong here. **The entry test for a feature: would a team with one repository
and a few agents be better off with it?** If not, it goes in the repository or plugin of whoever needs it. It
may come in only when it is off by default and such a team never has to read about it. A large user's
measurements are a good way to find bugs; they do not set what bay becomes. Say in the commit message who is
better off.

Before a change made for one repository's problem, ask whether a repository with other check names,
another test layout and another load would get the same wrong answer. If not, the fix goes in that
repository's `.bay/` (its policy, its config or its adapter), not here. bay reads what a repository
declares, such as an adapter field or a policy key. It never parses one repository's naming convention.
A number that depends on load comes from the repository's own config (a check's `timeout_s`, say), or
it is a key with a neutral default. Comments, tests and commit messages describe the failure, not the
repository that showed it.

## Files with one owner

- **The bay skill**, `skills/bay/`, is the one copy for every agent and organisation: a short core,
  `SKILL.md`, that an agent reads every time, and reference files beside it that the core names and an agent
  reads only when needed. Keep the core short (G777 holds it to a byte budget). `bay install` copies the folder,
  and `bay doctor` reports `SKILL_MISMATCH`, naming the file, when an installed copy differs. When a command or
  flag changes, change the skill in the same commit.
- **`CHANGELOG.md`**: one `## <version>` section per release, newest first, user-visible changes only, no
  test ids. getbay.io copies it at each release tag, so keep each sentence to 20 words or fewer.
- **Versions**: `MAJOR.MINOR.PATCH`. While bay is at 0.x, a minor release may still change a command or a format. From 1.0, `scripts/release.sh`
  refuses a new MINOR or MAJOR without the maintainer's approval (`BAY_RELEASE_APPROVED=<version>`); a PATCH, and any 0.x
  release, needs none.

## Security

Report a vulnerability privately; see `SECURITY.md`.
