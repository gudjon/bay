<h1 align="center">bay</h1>

<p align="center">
  <strong>Many agents. Git. No merge mess.</strong><br>
  Your agents submit once. bay checks the exact result and merges what your policy clears.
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

bay is one command that merges the work of many coding agents into one Git main.
It is for teams that run many coding agents in one repository.
An agent opens a change, edits it in a view, and submits it once.
bay combines the change with the newest main, checks that exact result, and merges what your policy clears.
Your repository stays an ordinary Git repository, on the host you already have.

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

## Quick start

**1. Install bay** on macOS or Linux. On Windows, follow [Install](https://getbay.io/docs/install).

```sh
curl -fsSL https://getbay.io/install.sh | sh
```

The script verifies the release's signature, then installs `~/.local/bin/bay`. If your shell does not find
`bay`, add `~/.local/bin` to your `PATH`. `bay doctor` says what a machine still needs.

**2. Add three files to your repository.** They are in [`examples/first-check`](examples/first-check):
`config.toml` turns on the hooks for your agent, `policy.toml` names the check, and `check.py` runs it. The
check needs only Python 3.

```sh
mkdir -p .bay && for f in config.toml policy.toml check.py; do
  curl -fsSL "https://raw.githubusercontent.com/gudjon/bay/main/examples/first-check/$f" -o ".bay/$f"
done
chmod +x .bay/check.py
```

The check runs `python3 -m unittest`. Put your own test command there: change `command` in
`.bay/policy.toml`, and use the same command in step 3. A check sees only the files Git holds and has no
network, so a tool or package it needs must be on the machine already.
[Write a check](https://getbay.io/docs/write-a-check) shows how.

**3. Test the check, push the files to main, and turn on the hooks.** bay reads the files from main, so a
change cannot weaken the checks it is judged by.

```sh
bay plugin test check --expected-minimum 1 -- .bay/check.py python3 -m unittest   # changes nothing
git add .bay/config.toml .bay/policy.toml .bay/check.py
git commit -m "Set up bay" && git push origin main
bay install                                            # turns on the hooks: writes .claude/settings.json
git add .claude/settings.json
git commit -m "Turn on bay's hooks" && git push origin main
```

**4. Make a first change.**

```sh
bay start "fix the login page" --paths src/api tests/api   # bay answers with the folder it made
cd <that folder>                                           # edit the files there
bay merge --wait=600                                       # check and merge; wait up to 600 s
```

To let an agent leave right after `bay merge`, keep a [runner](https://getbay.io/docs/runners) going with
`bay runner run`. Set `BAY_ACTOR` to name each agent. The [Quickstart](https://getbay.io/docs/quickstart) has
each step in full.

**Teach your agent bay.** `bay install` copies the bay skill, [`skills/bay/`](skills/bay/), into each Claude
config directory. For other agents, run `npx skills add gudjon/bay --skill bay -g`.

## Sound familiar?

| Do your agents… | What bay does |
|---|---|
| **let branches go stale before they merge?** | bay combines each change with the newest main, then checks it. If main moves first, bay checks again. Agents make no branches: a change is bay's record under `refs/bay/changes/`. |
| **pass alone, then break main together?** | bay checks the exact result of the merge, not the change alone. It merges only the commit that passed. |
| **learn too late that an input changed?** | bay tells the agent what changed, with `INPUT_CHANGED`. The agent can still edit, but the change cannot merge until it checks again. |
| **quietly put back code another change just merged?** | `bay merge` refuses with `UNDOES_MERGED` before the change queues, and names that work. Reworking those lines still merges. |
| **edit the same design file, so one loses its work?** | Mark the file `lockable`. The first edit takes its lock, one machine edits it at a time, and a change without the lock never merges. |
| **finish in minutes, then wait hours to merge?** | `bay merge` returns at once. A runner checks and merges, or asks for one exact repair. A change no check covers merges at once. |
| **let flaky or silent checks through as green?** | A check that crashes, times out or reports fewer units than its minimum blocks the merge. A fail and a pass on one tree is flaky, never a pass. |
| **retry in loops after a refusal?** | Each refusal names a fixed reason, what the agent can do, and when to retry. bay refuses an unchanged retry at once. |
| **stop all work when main is red?** | Nothing waits on a red main. A change on the red check's paths runs that check first, and merges unless it makes main worse. A fix goes ahead of the line. |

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

## Compared with what you run now

| | bay | Pull requests and a merge queue | One branch or worktree per agent |
|---|---|---|---|
| A record that the merged commit is the one that passed | Yes: signed or unsigned evidence in Git notes, on that commit's tree | Not built in | Not built in |
| The agent can leave after it submits | Yes: a runner finishes the merge | Yes: a good queue keeps going after the author leaves | No: someone merges each branch |
| Work whose inputs moved is stopped | Yes, and repair stays open | Not built in | Not built in |
| A crashed check, or too few tests | Blocks the merge | Depends on your CI setup | Depends on your CI setup |
| Branches left to clean up | None: a change is a record under `refs/bay/changes/` | One per pull request | One per agent, plus its folder |
| Review in a web page | Not built in: reviews run after the merge; a person's approval can hold chosen paths | Built in, on the forge | Not built in |
| A server or an account | None | A forge that has a merge queue | None |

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
  policy entry says so. Windows has no check sandbox yet.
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
