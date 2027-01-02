<h1 align="center">bay</h1>

<p align="center">
  <strong>A merge queue built for coding agents.</strong><br>
  Agents submit once. bay checks each change on the latest main, then merges it or tells the agent what to fix.
</p>

<p align="center">
  <a href="https://getbay.io">Website</a> · <a href="https://getbay.io/docs">Docs</a> · <a href="https://getbay.io/docs/install">Install</a> ·
  <a href="https://getbay.io/docs/quickstart">Quickstart</a> · <a href="https://getbay.io/docs/changelog">Changelog</a> · <a href="mailto:hello@getbay.io">Contact</a>
</p>

<p align="center">
  <a href="LICENSE"><img alt="MIT licence" src="https://img.shields.io/badge/licence-MIT-187571"></a>
  <a href="https://github.com/gudjon/bay/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/gudjon/bay?label=release"></a>
  <a href="https://github.com/gudjon/bay/stargazers"><img alt="GitHub stars" src="https://img.shields.io/github/stars/gudjon/bay?style=flat&color=187571"></a>
</p>

Coding agents finish in minutes, but their work can wait hours for a pull request to merge.
bay is built to remove that wait. It is one program that runs on your own machines and your own Git, with no pull
requests, no server and no bay account. Your repository stays an ordinary Git repository, on the host you already have.

```sh
bay start "fix the login page" --paths src/api   # open a change: a view with only these paths
# ... the agent edits files in the view ...
bay merge                                         # submit once and return; a runner checks and merges
bay status                                        # what each change is doing, and why it waits
bay undo <change>                                 # take one merge back out, as a new checked change
```

bay is free and MIT-licensed. It is 0.x, so a minor release can still change a command or a format.

<p align="center">
  <img alt="Two agents in one repository both add a service on port 8080. The first one merges. bay checks the second on the new main and refuses it. That agent moves its service to port 8081, and it merges." src=".github/demo/demo.gif" width="820">
</p>
<p align="center"><sub>Two agents and one check: no two services share a port. Recorded with bay 0.3.4: the commands are the same today, and the replies read a little differently.</sub></p>

## Is bay a merge queue?

Yes, and it starts one step earlier: at the agent's change, not at a pull request.

| | Typical hosted merge queue | bay |
|---|---|---|
| Starts from | A pull request | An agent's change, with no pull request |
| Setup | Sign up and add an app | Install one program and run one command |
| What it tests | The change on the latest main | The same, and bay merges only the exact result that passed |
| When a change fails | It leaves the queue, and its author finds out why | The agent gets the reason, the next step and when to retry |
| Branches left to clean up | One per pull request | None: a change is a record under `refs/bay/changes/` |
| Review in a web page | Built in, on the forge | Not built in: a person's approval can hold chosen paths |
| Runs on | The vendor's service, plus your CI | Your own machines, with no bay account |

If people open your pull requests and your queue keeps up, keep it. bay is for the day your agents outrun it.

## Quick start

Four steps take a repository to its first merge. Not ready to touch main? [Try bay on a scratch
copy](https://getbay.io/docs/adopt) first: your present flow keeps merging main, and bay never writes to it.

**1. Install bay** on macOS or Linux. On Windows, follow [Install](https://getbay.io/docs/install).

```sh
curl -fsSL https://getbay.io/install.sh | sh
```

The script verifies the release's signature, then installs `~/.local/bin/bay`. If your shell does not find
`bay`, add `~/.local/bin` to your `PATH`. `bay doctor` says what a machine still needs.

**2. Find your tests and add bay's files.**

```sh
bay setup          # shows the test command it found in your project; writes nothing
bay setup --yes    # runs it once on your last commit, then writes the files if it passed
```

It reads `Makefile`, `package.json`, `Cargo.toml`, `go.mod` and Python's files. If it finds two commands or none,
name yours: `bay setup --check "npm run lint && npm test" --yes`. The files are `.bay/config.toml`, `.bay/policy.toml`
(the check), `.bay/check.py` (what runs it, with Python 3) and the hooks for Claude Code or Codex.

A check sees only the files Git holds, read-only and in a clean folder. It has no network, unless your lockfile names
packages to download: then `bay setup` says so first. [Write a check](https://getbay.io/docs/write-a-check) shows
how to change one, and [`examples/first-check`](examples/first-check) has the files to copy by hand.

**3. Push the files to main.** bay reads them from main, so a change cannot weaken the checks it is judged by.

```sh
git add .bay .claude/settings.json      # with Codex: .bay .codex/hooks.json
git commit -m "Set up bay" && git push origin main
```

**4. Make a first change.**

```sh
bay start "fix the login page" --paths src/api tests/api   # bay answers with the folder it made
cd <that folder>                                           # edit the files there
bay merge --wait=600                                       # check and merge; wait up to 600 s
```

The change is on main at your Git server now. `git pull` brings it to your own folder, and `bay undo <change>` takes it
back.

To let an agent leave right after `bay merge`, keep a [runner](https://getbay.io/docs/runners) going with
`bay runner run`. Set `BAY_ACTOR` to name each agent. The [Quickstart](https://getbay.io/docs/quickstart) has
each step in full.

**Teach your agent bay.** `bay install` copies the bay skill, [`skills/bay/`](skills/bay/), into each Claude
config directory and, when you use Codex, into the folder where Codex reads skills. For other agents, run
`npx skills add gudjon/bay --skill bay -g`.

## What you can count on

Each promise has a failure test in [`tests/it`](tests/it), named for what it proves.

| Promise | In plain words | Failure tests |
|---|---|---|
| **What merges is what was checked** | bay builds the merged result, checks that commit, and merges it only if main has not moved. A change cannot weaken the checks it is judged by. | `g01_what_lands_is_exactly_what_was_checked`, `g26_a_candidate_cannot_weaken_its_own_criteria` |
| **Unknown is never a pass** | A crash, a timeout, or fewer units than `expected_minimum` blocks the merge. A flaky check is named, never passed. | `g03_unknown_is_never_pass`, `g259_a_flaky_check_is_retried_and_named_never_a_pass` |
| **Agents can leave** | A submitted change outlives the session that made it. A dead worker keeps the check units it finished. | `g13_a_submission_outlives_its_session`, `g22_finished_check_units_survive_a_dead_worker` |
| **A retry never merges twice** | Every operation has an id. If a reply is lost, the retry finds the first merge and returns its result. | `g04_a_retry_never_publishes_twice` |
| **Stale work is stopped, and repair stays open** | When an input your change declared merges, bay stops the merge and says what changed. You can still edit. | `g08_invalidation_stops_stale_work_and_permits_repair`, `g07_evidence_is_reused_only_on_matching_sufficient_inputs` |
| **No change quietly undoes merged work** | A change that would put back lines merged after it began does not merge. | `g355_no_change_silently_undoes_work_merged_after_it_began` |
| **Every refusal says what to do next** | A stable reason, what you can still do, and when to retry. | `g10_every_refusal_says_what_to_do_next` |
| **A view costs what the task reads** | A view holds only the paths you named. Opening one needs no full clone. | `g18_a_view_costs_what_the_task_reads` |
| **Git is the only store** | Changes, evidence and events are Git commits, notes and refs. Read and recover them with ordinary Git. | `g06_drafts_and_evidence_survive` |

Two settings that you turn on relax the first promise. With batching, a batch's last commit is the one
that passed. A check with `footprint = true` may also cover a later tree that reads the same files.

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/how-it-works-dark.svg">
    <img alt="Agents run bay merge and leave. A runner builds the merged candidate, checks that exact commit, and merges it into main if main has not moved, recording evidence in Git notes." src="docs/assets/how-it-works-light.svg" width="860">
  </picture>
</p>

1. **`bay start`** opens a change: bay's record of it, and a sparse view of the paths it declares.
   The view is a folder outside your checkout, and it belongs to its actor.
2. **`bay merge`** records a request to merge and returns. The agent may leave.
3. A **runner** combines the change with main without a working tree. It runs the checks that
   `.bay/policy.toml` names on that exact candidate, in a sandbox, and records each result as evidence in Git notes.
4. If main has not moved, the runner merges the candidate. If main moved, it builds a new candidate and
   checks again. After two such moves, the change joins the queue.
5. **`bay status`** shows each change, its evidence, and why it waits.

## Why bay exists

<details>
<summary>The problem, as one team measured it, and what bay changed</summary>

One team of about twenty agents on one repository measured this before bay:

- One booked test window took about 95 minutes, and nothing merged. About 40 minutes went to a
  go-ahead, 18 to a queue, and 12 minutes of green tests were thrown away by a timeout.
- A broken main was blamed on the wrong change, because the commit that broke it named no change.
- 89 leftover branches, counted one morning.
- 73 GB in per-agent folders. Five of them held 64 GB of captures and corpora.
- 27 seconds and 3.4–4.0 GiB of disk for each new agent workspace.

The same team, now about 80 agents, measured this on bay 0.7 in December 2026:

- 1,543 merges into main in 7 days, each one through bay.
- With an origin on the local network (`bay host --upstream`), at the median: `bay start` in 1.4 s (was
  9.0 s), an agent's push of bay's refs in 0.42 s (was 4.3 s), and a merge's network time 4.2 s (was 14.6 s).
- bay's refs on the hosted remote: from 59,967 to under 5,000, once runners moved the refs of ended changes
  into index refs.
- A check on a read-only view of the candidate: 1.5 s at the median, against 6 s with a checked-out tree.
  The view was ready in 12 ms. In 142 runs side by side, the view and the tree gave the same verdict each time.

bay still aims for 1,000× less network to start work, on a warm cache, and to be 50× faster to the first
check that can run. These two are targets, not results.

</details>

## What else bay does

A small team needs none of these to start.

| To… | Use |
|---|---|
| Take a merge back out | [`bay undo`](https://getbay.io/docs/undo) |
| Find what turned main red, and fix it first | [Post checks](https://getbay.io/docs/post-checks) |
| Run one urgent change next | [`bay merge --expedite`](https://getbay.io/docs/order) |
| Move checked commits from dev to staging to production | [Promotion targets](https://getbay.io/docs/promote) |
| Require a person's yes on chosen paths | [Approvals](https://getbay.io/docs/approvals) |
| Keep experiments away from main | [Sandbox lanes](https://getbay.io/docs/lanes) |
| Let one agent edit a design file at a time | [Locks](https://getbay.io/docs/locks) |
| Keep large files outside Git | [Large files](https://getbay.io/docs/large-files) |
| Let agents ask each other for a change or a decision | [Talk](https://getbay.io/docs/talk) |
| Merge more changes a day | [Throughput](https://getbay.io/docs/throughput) |
| Host main without a forge | [`bay host`](https://getbay.io/docs/host) |
| Put a fast origin on your local network | [Origin](https://getbay.io/docs/origin) |

## Results an agent can read

Each command prints a `bay.result/1` document. At a terminal, a person reads its `say` sentence. Through
a pipe, or with `--json`, a program gets the JSON on stdout. This is a refusal:

```json
{"schema":"bay.result/1","op_id":"c7k2m4.1","decision":"blocked","reason":"INPUT_CHANGED","say":"Nothing was added: something this change relies on was updated (contract:api.orders.schema). Read the new version, adjust, then save again.","change":"c7k2m4","detail":{"input":"contract:api.orders.schema","observed":"v17","required":"v18"},"allowed":["read","refresh","repair"],"retry_when":"after_fix","next_step":"Read the new version `detail` names, run `bay start <change>`, adjust the view, then `bay merge` again.","receipt":"ci-linux/ev901","freshness":{"main":"a1b2c3d","fetched_at":"2026-10-17T19:30:02Z"}}
```

`decision` is `ok`, `merged`, `queued`, `blocked` or `failed`. `queued` means the merge has not happened yet;
only `merged` means it has. `ok`, `merged` and `queued` exit 0, `blocked` exits 10, `failed` exits 20, and a
usage error exits 2. [Results and refusals](https://getbay.io/docs/results) lists every reason.

## Works with

- **Claude Code** 2.1.302 or newer. Its hook refuses Git commands that can lose work or move main around bay.
- **Codex** 0.153.2 or newer. bay reads its hooks, but a tool still runs when its hook fails.
- **Grok**, through the project's Claude Code hooks.
- **Other agents**, through the same commands, results and skill. Without hooks, the merge guarantees still hold.
- **Any Git host:** GitHub, GitLab, a bare repository over SSH, or `bay host`.
- **Any check** that keeps [the check contract](https://getbay.io/docs/write-a-check).
- **Git** 2.40 or newer. A runner needs Git 2.50, and `bay host` needs Git 2.54.

[Agents and hooks](https://getbay.io/docs/agents) says what each hook can and cannot block.

## Security and privacy

- **No server, no account, no telemetry.** bay talks to your own Git remote and its large-file store, and to
  GitHub for bay's own releases. `git config --global bay.updateAuto false` turns the update check off.
- **Checks run in a sandbox:** `bwrap` on Linux and `sandbox-exec` on macOS. A check has no network unless its
  policy entry says so; then it reaches all that its machine reaches, your local network too. Windows has no
  check sandbox yet.
- **A repository can name programs.** Its `.bay/config.toml` can name plugins and a runner command, which run
  outside that sandbox. `git config --global bay.repoPrograms none` stops them on your machine.
- **Signed releases.** `install.sh` and `bay update` refuse a release whose signature does not verify.
  [Verify a release yourself](SECURITY.md#verify-a-release-yourself).
- **bay guards its own merges.** To guard main from every other push too, use `bay host` with a key registry, or
  let only the runner push to main on your forge. `bay status` names each commit that reached main outside bay.
- **Small enough to audit.** One Rust program, five direct dependencies, and no `unsafe` code.

[Security and privacy](https://getbay.io/docs/security) has the full list. The
[CLI reference](https://getbay.io/docs/cli) says what each command writes on your machine.

## Verify it yourself

bay has no hosted CI. Every commit pushed to bay's own main carries producer-signed `bay.evidence/1`
records in Git notes. There is one per check: fmt, clippy, the tests under SHA-1 with files and under
SHA-256 with reftable, and a compile check for Windows. The evidence is pushed before main. To check a commit yourself, you need Rust and `ssh-keygen`:

```sh
git clone https://github.com/gudjon/bay && cd bay
git fetch origin 'refs/notes/bay/*:refs/notes/bay/*'
scripts/gate.sh --verify origin/main
```

## Build from source

```sh
cargo build --release
./target/release/bay install
```

## Documentation

[Overview](https://getbay.io/docs) · [Quickstart](https://getbay.io/docs/quickstart) · [Concepts](https://getbay.io/docs/concepts) ·
[Several agents, one repository](https://getbay.io/docs/several-agents) · [Adopt bay step by step](https://getbay.io/docs/adopt) ·
[Configuration](https://getbay.io/docs/configuration) · [Write a check](https://getbay.io/docs/write-a-check) ·
[Results and refusals](https://getbay.io/docs/results) · [CLI reference](https://getbay.io/docs/cli) ·
[Changelog](https://getbay.io/docs/changelog)

For agents, each page is also at its own `.md` address, and the index is at `https://getbay.io/llms.txt`.

## Windows

bay runs natively on Windows, and each release carries a ready build for x86_64. We have not run that build on
Windows yet, so tell us how it goes. [Install](https://getbay.io/docs/install) has the steps, and
[CONTRIBUTING.md](CONTRIBUTING.md#help-finish-the-windows-port) lists what the port still needs.

## Contributing

bay is built in the open, and bug reports, ideas and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md)
lists the format, lint and test commands, and how to send a pull request. Read the [code of conduct](CODE_OF_CONDUCT.md)
too. A maintainer merges each pull request through the gate above.

## Community and support

- **Questions, bugs and ideas:** email [hello@getbay.io](mailto:hello@getbay.io). For a bug, send the command, what bay
  printed, and the output of `bay doctor`.
- **A security problem:** report it privately, as [SECURITY.md](SECURITY.md) says.

If bay helps your team, a star helps others find it.

## Licence

[MIT](LICENSE).
