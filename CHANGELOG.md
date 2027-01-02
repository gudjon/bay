# Changelog

## 0.7.232

- In Codex's own sandbox, bay names it as the cause, and asks to run the command outside it.
- `bay doctor` says that a Codex project needs bay's guide.

## 0.7.231

- A bisect of a red post check stops once the check passes on main again.
- A start that shows a conflict says which side of the markers is main's text and which is yours.

## 0.7.230

- A repair of a red post check is checked by a free runner while another runner still bisects the red.
- `bay install` and `bay setup` put bay's guide where Codex reads it too, when you use Codex.

## 0.7.229

- `bay setup` in a project with no agent folder chooses Codex on a computer that has only Codex.
- `bay doctor` without the project's coding agent says merges do not need it, and how to get its hooks.
- `bay setup` for Codex says that Codex runs no hook before you trust it.

## 0.7.228

- `bay merge` with no runner alive says so and names the command to run, not "adds it to main next".
- After `bay start` puts a conflict in the view, `next_step` says to resolve it there, not to start again.
- A refused talk names the `signing` line too when the project has no keys.
- `bay setup` lists the hooks file too, and says it installs bay and its guide for you.
- `bay status` with nothing to tell names the last merge and its undo.
- `bay doctor` outside a project says so, and blames no network.

## 0.7.227

- A compaction push another runner outran says so in one line, also where the origin has a peer.

## 0.7.226

- A runner that reads a merge before the new main says merged, not `CHANGE_SUPERSEDED`.
- After a plain `bay status`, an unedited view of a cut change opened again no longer reads as a conflict.

## 0.7.225

- A post check whose policy entry alone changed is asked about the landing that last woke it, and answers.
- `bay start` names an edit hidden by `git update-index --assume-unchanged`, and the command that shows it.

## 0.7.224

- A red from the old check's run is told only to the merge that changed it, for half an hour.
- A failed check's next step fits `bay merge` too; an error under Python's unittest quotes its exception.
- A red no longer tells a merge of a failing unit that has passed on main since.

## 0.7.223

- A post check that a landing changed is now asked about that landing's own paths too.
- A post check is told every path changed since its last answer, also one a later landing put back.

## 0.7.222

- With `BAY_CLOUD=1`, a session merges in a repository whose bay origin it cannot reach, through the hosted remote.
- With `BAY_CLOUD=1`, `bay talk` works: a hosted session asks an agent, reads the reply and answers.
- `BAY_ACTOR=<name>-*` names each session of one `claude remote-control` server apart; before, all were one actor.
- `bay status <change>` says a check the change itself changed passed, once the new check passed on it.
- A session that broke main in another repository on its machine is woken and told, as in its own.

## 0.7.221

- With `BAY_CLOUD=1`, a merge that came before the pull request had its last commit says to close it.
- A timed `bay merge --wait` whose own run failed answers soon after a runner merges the change.
- A clone whose evidence notes another program's fetch wound back puts them back, and merges on.

## 0.7.220

- By default an idle runner pushes its presence half as often; a stopped runner is noticed as soon as before.

## 0.7.219

- With `BAY_CLOUD=1`, `bay merge` also updates the session's own pushed branch, so its pull request closes once bay merged it.
- The skill's setup guide has a ready setup script and instructions for hosted sessions.

## 0.7.218

- With `BAY_CLOUD=1`, `bay merge` pushes a branch, waits, and gives the runner's answer, where only branches may be pushed.
- In that session `bay status` reads the answer again, and what needs more than a branch says so.
- `examples/notify/github-status` comments a refusal on the pull request and closes it once bay merged it.

## 0.7.217

- A runner with nothing to do makes a pass when something moved, or every sixth interval, not every interval.

## 0.7.216

- A landing that changes one post check's entry or adapter files no longer runs every other post check.
- A post check that no landing wakes runs once in 48 landings, so `bay status --green-tip` keeps naming one.

## 0.7.215

- An idle agent's wait for talk starts a full read only when something for that agent changed.
- The waiting agents of one machine share one look at the remote, at most four times a minute.
- `bay talk --waiting` lists only the talks of the agent it names, not every ref of the remote.

## 0.7.214

- The log line of a runner's failed pass says why it failed, in Git's own words.

## 0.7.213

- A change that edits the policy no longer fails with `write-tree exceeded 30s` in a blob-less store.

## 0.7.212

- A runner no longer reports a change as failed when another runner merged it from the same place in line.

## 0.7.211

- An edit you took back offline no longer returns with no word when the change was cut and opened again.

## 0.7.210

- `bay start` onto a newer main writes over no file that Git does not track. It names the file.
- An edit made while `bay start` takes main in is kept. It was written over with no word.

## 0.7.209

- A session's stop is not refused for edits a checkpoint holds when a refusal came in after it.
- A stop is refused for an edit whose saved draft another machine's newer draft overtook.
- When one side emptied a file that the other side changed, bay names the file as a conflict.
- `taken_in` names no file that only main changed, and a refusal gives the list too.

## 0.7.208

- `bay merge` and `bay start` name the files another machine's newer draft put in the view.

## 0.7.207

- A view older than a change that was cut and opened again never undoes the newer text.
- Taking in a newer draft never writes over a file that Git ignores.
- When both sides changed one large file, the view holds `.bay-assets` with both lines.
- A change opened again after its history was cut no longer reads as cut.
- A file in conflict outside the declared paths is put in the view, whatever letters its name has.
- The cut of an ended change keeps its newest draft.

## 0.7.206

- `bay merge` or `bay start` in a view that is behind takes in the newer draft first.
- When both machines changed the same lines, bay names the files and keeps both versions.
- An edit saved before a refusal was recorded is kept in the next view and merge.
- A submit or landing that meets a locked ref store on the host runs again. It failed before.

## 0.7.205

- A `bay talk` sent while the host's ref store is locked for a moment arrives. It was dropped as refused.

## 0.7.204

- A compaction that another runner did first is told in one line, no longer as a refusal of the host.
- `bay merge --from <branch>` keeps an earlier edit you put back, and an edit made on another machine.

## 0.7.203

- `bay status --waits --json` names the changes that were open longest before their first submit, with their idle time.
- `bay merge --from <branch>` no longer submits an older push that this machine still holds. It takes the newest one.

## 0.7.202

- `bay status --waits --json` gives each deploy reason its part of the last day (`last_day_s`), beside its week.
- A branch whose change the line gave up on goes again by itself; its author has nothing to mend.

## 0.7.201

- A runner's compaction push waits out a lock that another writer holds on the origin's refs, and runs again.

## 0.7.200

- A runner can merge branches that plain Git pushed: name them in `[runner] merge_branches`.
- An agent session without bay reads why its branch was refused, or that it merged, with `git fetch`.
- `bay merge --from <branch>` takes in commits that were pushed after a refusal.
- `bay setup` names the lists that every change adds to, with the `.gitattributes` lines that prevent conflicts.
- New example: `examples/notify/github-status` shows on GitHub what bay did with a branch.

## 0.7.199

- A runner mends its own clone after a power loss: it sets lost files aside and fetches them again.
- Runners, origins and agent sessions take away the Git locks that a power loss left behind.
- `bay install` sets Git to sync each ref and object to disk, unless you chose a value.
- `bay host` always sets it on an origin.

## 0.7.198

- A runner's clone keeps its newest refs and objects through a power loss: Git syncs them to disk.
- A clone that a power loss damaged is now reported as damaged, with the way to mend it.
- `bay doctor` turns red when an origin's peer has taken no copy for longer than `bay.lagRedS` (15 minutes).

## 0.7.197

- `bay status` is faster where many machines run checks: it reads their logs side by side.

## 0.7.194

- An automatic update never moves a machine back to its pinned version when the release list is a minute behind.

## 0.7.193

- A check with `footprint = "observed"` stores the paths it read without their ids: its records shrink by three quarters.
- `bay status --actor <name>` is faster with live changes too: it starts from the last status's red checks.

## 0.7.190

- `bay status --actor <name>` is several times faster for an agent with no live change.

## 0.7.189

- `bay status --actor <name> --deadline 0` no longer advises an unknown command, and notices new and answered talks.
- That read is fast too for an agent with no work on this machine.

## 0.7.188

- `bay follow` is no longer held by an SSH connection that Git left open in the worktree.
- A `bay follow` that could not move says so and why, instead of "Done".
- A mistyped command or flag with `--json` answers on stdout too: `COMMAND_INVALID`, with the cause in `detail.why`.
- `bay status --actor <name> --deadline 0` answers at once from the last saved answer, which every reader shares.

## 0.7.186

- bay's hooks are fast again for an agent started with `GIT_CONFIG_COUNT` settings.

## 0.7.185

- `bay status --actor <name>` also shows when each change merges and which talks that agent must answer.

## 0.7.184

- A pass is no longer reused after a file the check read changed its mode, or a link its target.
- `bay help <command> --json` and `bay help <REASON> --json` answer with that part alone.
- A command renamed in 0.3.0 names its new one: `bay land` says `bay merge`, no longer `abandon`.
- Plain `bay status` leaves out other agents' figures. `bay status --json` still shows them all.

## 0.7.183

- `bay talk` reaches an agent whose name has a `_`, which it reads as `-`.
- An idle session hears how its merge ended in another repository too.
- `bay status --actor <name>` shows another agent's work and changes nothing.

## 0.7.182

- `bay talk --urgent --no-wait` sends an urgent talk and returns at once.
- `bay doctor` judges the CPU list for checks by the runners' CPUs, not by the caller's.
- A clone deletes its copies of old landing markers and claims once the remote has archived them.
- `bay doctor` finds a store's scheduled maintenance from any of its work trees.
- `bay doctor` no longer advises `git maintenance start` on a partial clone.
- `bay status` no longer calls a fresh read stale when it met a fetch that was just starting.
- `bay install` says so when it changes a hook that refused calls on its own failure.
- A session's record names the talks and results that woke it while it was idle.

## 0.7.181

- `bay setup` finds a project's test command, runs it once as a check, and writes bay's files.
- Background status refreshes in one clone now take turns. Many readers no longer start many refreshes.
- The sender of a `--no-reply` talk is no longer told that it arrived and closed. A refused talk is told.
- The example check can run two steps, joined with `&&`.

## 0.7.180

- A talk that is urgent or owes a reply is always shown, however many plain notices came before it.
- A read with `--deadline 0` no longer marks the agent's talks as read. Only the agent's own commands do.
- A red check on tests that older runs never ran no longer slows every status read. Old answers are kept.

## 0.7.179

- An agent whose name cannot receive talks is told so when its session starts, and by `bay doctor`.
- A change whose task merged as another change now tells its author to act, not to wait.
- The line for a first talk to a new name says it was sent, and no longer doubts the name.
- A talk read in the background is recorded for the session that read it, not for an old one.
- `bay talk --urgent` says the talk arrived, not that the agent already read it.
- `bay talk --show` calls an answer verified only when a key signed it. Otherwise the name is a claim.
- `bay talk --show` tells when the session that asked also wrote the answer.
- A question an agent asks its person is answered only by a person's key, never by an agent.
- The skill tells agents that a talk is a request, never a permission.
- A `--no-reply` talk wakes no idle agent. It is told at the next turn. Add `--urgent` to wake.
- A `--no-reply` talk that expired before anyone read it closes without a word.

## 0.7.178

- A read talk that owed no reply leaves after one day, not seven. Its text stays readable.
- A check's record that another program removes during a run is put back, so the change still merges.
- A change blocked because a check left no record now names that check.
- A nearest-name hint no longer offers a name that cannot receive talks.

## 0.7.177

- `bay talk --waiting <agent>` lists the talks that wait for another agent, and marks none as read.

## 0.7.176

- An idle session that was resumed with no `BAY_ACTOR` is woken by a talk to its own name again.
- In a clone that many agents share, one agent's fetch no longer delays the talks of the others.

## 0.7.175

- Agents of several repositories can talk in one place: name it in `[talk] home`. Upgrade every machine first.
- `bay talk --no-reply` sends a message that owes no answer. The read closes it.
- `bay talk --urgent` waits for the read, and exits 10 when nobody read it within 90 seconds.
- `bay talk --pass` hands a talk to another agent, and the first sender hears of each reply.
- A talk to a name nobody knows is refused with the nearest names. `--first-time` sends to a new one.
- A reply wakes the idle agent that asked, and a red main wakes its owner on any machine.
- An idle session waits for a talk as long as its agent lives, no longer one hour.
- A talk that could not reach the remote goes out with the next read of your talks.
- With thousands of talks, a send and a read take well under a second.
- A repository that only carries talks now drops old closed ones too, when a runner works there.
- `bay status --stuck` names a place whose merged changes have waited more than a day.
- The first fetch of records in a new clone gets 30 minutes, so a large store no longer starts over.
- A partial clone's fetches no longer copy old objects again, which cost check preparation 20 to 30 seconds.
- An origin drops old reflog entries within a day of their turn, whatever its number of refs.

## 0.7.174

- An origin drops old reflog entries itself, in small parts, so no push runs out of time on them.
- `bay doctor` and the origin's log name a ref lock that a killed write left.
- `bay start` says when a locked remote refused the claim, and which command finds the lock.
- When two fetches share one store, the one whose ref write is refused now writes what is left.
- An origin that goes on alone says why in the commit of its epoch.

## 0.7.173

- Correction to 0.7.172: a fetch of a new record did not yet use less CPU. Now it does.
- Such a fetch leaves one small pack in the store. bay joins the packs in the background.
- With two origins, two pushes of one record at once no longer stop the copy to the second origin.

## 0.7.172

- A change whose work another change already merged leaves the line at once, so the changes behind it merge.
- Such a change can be taken up again with `bay start`: bay's hook refused that. Upgrade your bay hosts first.
- A fetch brings only the records that changed, so a runner in a large partial clone uses less CPU.
- The README is half as long. The quick start copies the three files in `examples/first-check`.
- With a local origin, bay reads a record from it when the hosted remote does not hold it yet.
- `bay start --paths "a b"` with several paths in one pair of quotes is refused and shows the right form.
- A deploy tool can name the paths a place installs, so `bay status --waits` counts no other change there.
- A check can report the CPU it used on another machine, as `remote_cpu_s`; the CPU of each merge counts it.
- The record of a retry names the failed run in `retry_of`, so nobody reads it as a full pass.
- The check time of a change merged in a batch is its batch's, no longer nearly zero.
- A runner's partial clone stores far fewer objects twice at a fetch; `bay doctor` names a store at risk.
- Two runners that tidy the same records at once print one short line, not a block of Git errors.
- A failed check quotes the error of a Python traceback, no longer the source line above it.
- `bay plugin test check` says that it ran on a small sample, not on your project.

## 0.7.171

- A change passes a slow head whose checks all have `footprint = true` and read none of its files.
- `bay status --stuck` lists what stands still, each with the command that moves it. It exits 10 when any does.
- `bay pause --for person` says what a change waits for before its submit; `bay status` shows it.
- `bay status --waits` splits the time before a submit into work, idle time and waiting on a person.

## 0.7.170

- A fetch of one new record no longer downloads that record's whole history again.

## 0.7.169

- `bay status --waits` ranks what your changes waited for this week, the longest first.
- A deploy tool can say what a place runs, or what holds it: `bay evidence record --kind running`.
- Such a record needs no key in a repository without a key registry.
- Correction to 0.7.168: upgrade every host and runner before you name agents `<agent>@<machine>`.
- Correction to 0.7.168: the issue forms are ready, but issues are not open on GitHub yet.

## 0.7.168

- One agent key serves every agent of a machine: name them `<agent>@<machine>`. Upgrade your bay hosts first.
- Such a signature proves the machine, not which agent; an agent with its own key signs with it.
- `bay` alone prints a short page: where you are and the next command.
- `bay status` answers sooner on a repository with many records.
- An idle runner uses less CPU and memory while main's results grow.
- Bugs and ideas have issue forms on GitHub again.

## 0.7.167

- `bay install` finds main in a project made with `git init`; before, every later command was refused.
- `bay install` says what is left to do when the project has no bay files yet.
- `bay merge --wait=<seconds>` names the check that failed and why, as `--wait` alone does.
- A merge conflict names the command to run, then the folder that holds both versions.
- `bay start` names the folder to edit in and the command that ends the change.
- A failed check quotes the test that failed, under Node's own test runner too.

## 0.7.166

- A store removes saved `bay status` answers that no read has used for a week; it kept them all (G1281).

## 0.7.165

- `bay status --deadline 0` keeps the answer rebuilt behind it, though the store moved while it was built (G1280).

## 0.7.164

- A red whose failing unit exists only while it fails names its culprit: a pass without that unit counts (G1279).

## 0.7.163

- A check no longer waits minutes once a day while its files kept outside Git are fetched again (G1275).
- `bay undo --message` puts your words in main's commit, as `bay merge --message` does (G1276).
- The worktrees of one clone share one saved `bay status` listing for each reader, so far fewer are rebuilt (G1277).
- A check that times out keeps the end of its stderr in its record (G1278).

## 0.7.162

- A clone frees the packs that stopped fetches left locked: a day on, bay removes their `.keep` files (G1274).

## 0.7.161

- A machine that sets `bay.checkNice` (0 to 19) runs each check at that niceness, not at 19 (G1271).

## 0.7.160

- Doctor no longer reads a sparse clone that leaves out the tracked settings file as `HOOKS_MISSING` (G1269).
- A runner whose last run of a post check hit the timeout leaves it to another live runner (G1270).

## 0.7.159

- A red that names several changes of one session wakes it once and says how many it names (G1268).

## 0.7.158

- An older failure of other units no longer joins a red: `suspect.other_failed` names one read past (G1256).
- A bisect run that fails another unit and passes the units it asked counts as their pass (G1256).
- A red notice says "its failing units last passed" where the check itself did not pass (G1256).
- A saved red judgement removes the partial ones that stopped writers left an hour ago or more (G1258).

## 0.7.157

- A failed check asks its run on the base for the failed units alone, in the request field `only` (G1239).
- A runner that runs a post check clearly slower than another live one leaves it to that one (G1265).

## 0.7.156

- A waiver of a check with no clear answer says a live runner merges the change, when one does (G1263).

## 0.7.155

- On a box at its pin, `bay update` with no readable release list says `UPDATE_UNAVAILABLE`, never "nothing newer" (G1262).

## 0.7.154

- The queue schema names a merged place `merged`, as `bay queue` prints it (G1261).
- A waiver refused for a moved candidate says it still carries under G638's rule.
- `bay talk --show` help says its fetch acks new talks; `--branches` help counts its fetches.
- The multi-repository skill says bay refuses `--after` naming another repository's change.
- `bay install --machine` help says it renames an old bay key in global Git config.

## 0.7.153

- Clones on one machine can share one object store; `bay objects prune` keeps what each clone needs (G1255).
- README sends Windows readers to the install page, which checks the release's signature first.

## 0.7.152

- A run on a view says if an earlier run saw the same files and got the same verdict (G1252).
- README tells how to install the ready Windows build, which nobody has run on Windows yet.

## 0.7.151

- A session is no longer told main is red on a check that main has passed since (G1251).
- A red-on-main notice says when bay found the red (G1251).

## 0.7.150

- A fetch that finds a moved ref counts as new data, not a refs-cache miss, in `bay doctor` (G1250).

## 0.7.149

- A runner says a post check's start or end at once, so a peer does not run it too (G1241).

## 0.7.148

- A background `bay status` read again waits for its sweep and builds the listing once, not twice (G1246).

## 0.7.147

- `bay status` reads the signing behind a merge made outside bay in one batch read (G1247).

## 0.7.146

- A follower's hook records each peer copy it takes or refuses in its own `bay/spent` (G1245).

## 0.7.145

- A landing over ssh sends the origin only the objects it lacks, not a moved ref's whole history (G1244).

## 0.7.144

- `bay status <change> --otlp` prints the change's trace: its merge, queue, attempts and check runs, as OTLP JSON spans (G1223).
- Each check run's `TRACEPARENT` names its own evidence record's span, so a rerun is its own span (G1223).

## 0.7.143

- A batch member's terminal record names its batch's checks, and the flow counts a batch's checks once (G1242).
- Each batch member's CPU per landing is its share of its batch's checks (G1242).

## 0.7.142

- A Codex session where bay does not start is told that nothing refuses a push of main (G1233).
- `bay install` and doctor say that Codex runs bay's entries only once trusted in `/hooks` (G1233).

## 0.7.141

- A red's fix is never a next generation that changes neither the check nor a file on its paths (G1240).

## 0.7.140

- `bay start --dry-run --input` declares the input too, so the preview never names it as undeclared (G1234).
- A change in line with none ahead is estimated only from the landings that waited in line alone (G1232).
- A runner holding a change names the queue depth at each heartbeat, not the depth at its start (G1236).
- A saved status answer is read again no sooner than four times what its last build took (G1237).
- A merge of an abandoned change is refused `CHANGE_ABANDONED`; a running wait no longer puts it back in line (G1238).

## 0.7.139

- `bay status --otlp` prints the flow of work as one OTLP JSON metrics document for a collector (G1218).
- `bay status` names how many land requests each landing took, overall and by actor (G1222).
- `bay status --otlp` adds this machine's command times, by command, actor and decision (G1222).
- It adds how old each read's view of main was, and each step a command names (G1220).
- Each check process gets its change's W3C trace context in `TRACEPARENT`, so test tools' spans join that trace (G1223).
- `bay start` names each named input that its paths consume and the change does not declare (G1228).
- A `footprint = true` check runs on across an unrelated move of main and carries, lanes or not (G1224).
- `bay start <card> --part <word>` opens a second change on a card another live change works on (G1229).
- A mirroring origin merges an outside write with main's merge attributes, so an append-only list merges (G1217).
- On a box without bay, the `SessionStart` hook entry says bay's guards are off, and still exits 0 (G1231).

## 0.7.138

- An observed check is checked again when a name is added beside a file it read, or above one (G1207).
- An `[[input]]` entry takes `paths`, as a check does: its provider sees only those paths (G1227).
- A terminal record's `rework` counts `policy_changed`: checks done again because main's policy changed (G1225).
- A plain `bay start` on another actor's live change answers at once; only `--adopt` watches the takeover window (G1226).
- `bay status` names the recent check time no landing used, by kind, and its share (G1221).
- Each terminal record names its `configuration`; `bay status` splits the week's landings by it (G1219).

## 0.7.137

- `bay host handover` hands main to the peer origin while both answer; the peer's takeover then takes it at once.
- A serve whose directory comes back names each git lock left from before it went away (G1206).

## 0.7.136

- `bay host serve` waits while its origin's directory is gone, and begins again when the directory is back.

## 0.7.135

- A post check that a newer landing's flaky run answers reads `flaky`, as a newer pass reads `pass`.
- A post check that a newer landing's failure leaves pending names that landing in `failed_on`.
- A red's pass must pass the red's failing units; `suspect.unran` names a pass read past that never ran them.
- A bisect runs a merge whose recorded run never ran the red's failing units, and asks them.

## 0.7.134

- A call whose origin path holds no repository goes past the origin, as a call that reaches no host does.
- A run that is flaky on a red's fix, on units the red never failed, ends the red's wait.
- A queue head keeps its place when main's policy changes under it, and is rechecked under the new policy.
- A runner that is leaving takes no queue head between operations, so it moves to a new release at once.
- A target promoted by a forge's rebase or merge pull request is judged as the source commit with its tree.

## 0.7.133

- A target judges each post check it requires as the green tip judges it.
- A pass below a landing, or a newer one, answers a landing with no record of its own.
- A red below holds a landing whose paths miss the check; the check's state there is `not_green`.
- `[[target]] green = true` requires every post check that `bay status --green-tip` reads.

## 0.7.132

- A view answers reads at once: a thread a core, two to eight, each with its own `git cat-file`.
- Reads that need one directory or file at once wait for one read of it from the store.
- A view lets the kernel read files ahead and look up names in one directory at once.
- A view's read set counts `at_once`, the most reads its store answered at once.
- The view shadow line shows it after `fetched`.
- `git config bay.upstreamMode main` on an origin keeps only main and the releases on its hosted remote.
- The origin keeps bay's refs and notes; its tail deletes each one the hosted remote holds.
- The origin takes a write an older client puts there, or keeps it apart, before the delete.
- The origin mirrors until no machine wrote bay's records there for seven days.
- `git config bay.mainQuietS <seconds>` sets that time; `0` switches at the next pass.
- `bay doctor` on the origin names each such machine, under `main_only.writers` in the origin row.
- The hosted remote holds `refs/bay-origin/trunk` while the origin keeps the records.
- Another mode in the config makes the origin mirror again from its next pass.
- A runner's presence is dropped from the remote a week after its last pass.
- Another runner's pass deletes it, once an hour at most.
- The host refuses a delete of a younger presence.
- A runner that comes back writes its presence again.
- `bay doctor` judges a private key in `~/.ssh` that the registry enrols, even when no setting names it.
- Unsetting `bay.registryKey` no longer turns `key-custody` green while the key file stays readable.
- A runner moves its clone's refs to reftable only while no other bay process works in the clone.
- A bay command that opens a clone during that move waits for it, so no new ref is lost.

## 0.7.131

- bay runs on Windows without WSL: start, merge, save, undo and a runner work there.
- A check's `path` may name a Windows directory; `/usr/bin` there is Git for Windows' own.
- A policy with a check is no longer invalid on Windows.
- Background work on Windows opens no console for each Git call, so reads end sooner.
- `bay.exe` starts on a Windows with no Visual C++ runtime.
- A release can carry a Windows build, `bay-x86_64-pc-windows-msvc.zip`, which `bay update` installs; this one does not.
- A landing on an origin reached by ssh moves main on the origin's machine, as on a local origin.
- bay sends one request over the ssh Git uses; `bay host take` there judges it and moves the refs.
- It works with Git's URL forms and ssh settings, and needs no setting of its own.
- `git config bay.landInPlace false` sends each landing as a push again.
- An origin's machine with no bay on its search path takes a push, as before.
- `git config bay.originProgram <path>` names bay there when it is elsewhere.
- `bay doctor` has a `caches` row: for the last day, the share of lookups each cache answered.
- It reads the LAN origin, fetches answered by the refs a store holds, and reads by name.
- Reads by name count in a blob-less store; test units count when a check reuses units.
- Each command's line in `.git/bay/spent` counts its own hits and misses by tier (`cache`).
- A tier under 99 % of at least 100 lookups makes the row advisory; it never fails doctor.

## 0.7.130

- A runner whose binary an update replaced starts each view from its version's kept file.
- Such a view started from "<path> (deleted)", which no longer opens, and its check read unknown.
- Sweeps, compactions, red undos and asset stores a process starts run that file too.
- The live pusher a hook starts works in the main work tree, never in the session's home.
- A seat home whose session ended stayed in use by the pusher and its successors.

## 0.7.129

- A takeover moves the new holder's main to the hosted remote's when that holds it, before any push.
- So the first landing after a takeover goes on what the old holder sent, not beside it.
- `bay doctor` on a holder says its peer diverged when no comparison sent it all for three sweeps.

## 0.7.128

- `bay abandon` says the change was given up; one that took a view over said "Ready; make your edits".
- `bay abandon <change> --adopt` of a change retention cut says it had ended, and writes nothing.
- It failed on a fetch of the chain the cut had moved.

## 0.7.127

- `bay status` of a change bay opened again tells its author to merge it again or give it up.
- It no longer says bay looks at it again by itself: no pass of bay's does.

## 0.7.126

- A tailing origin now sends each runner's presence to its hosted remote, at most every 30 seconds.
- A clone that reads bay from the hosted remote then sees the runners that serve, not all retired.

## 0.7.125

- A plain `bay start <intent>` after your own abandon is refused `CHANGE_ABANDONED`, naming the change and its work.
- `bay start <change>` takes that work up again; `bay start <intent> --new` opens a fresh change.

## 0.7.124

- An idle runner pass opens again a landed change whose commit main never took and whose operation waits.
- A post check its runner runs now stays with that runner; no second runner takes it as overdue.
- A refused takeover sends you to `bay doctor`, which names a missing first copy or an alone epoch.
- `PEER_ANSWERS` advice says the holder's machine must not answer; stopping its serve is not enough.
- The skill's peer origin step names the fence, copy before take, and the alone epoch.

## 0.7.123

- The host's hook closes a generation whose change landed with no marker, by its commit on main.
- A start after such a landing claims the next generation, and the host takes the claim.

## 0.7.122

- Retention cuts a change that ended with no effect, and a landed one whose record names no published commit.
- A runner moves their claims, and a landed change's claim whose landed claim is lost, then their chains.
- The host's hook takes those cuts and deletes only for a change that ended and was cut.
- A change that still names a waiting operation is cut only once an idle pass ends it.

## 0.7.121

- `bay start --dry-run` names the post-merge checks the paths wake, in `detail.post_merge`.
- Its sentence says main runs them after the merge; a post check never holds the merge.

## 0.7.120

- An origin with a peer takes a push only while a read within its fence found it holding the epoch.
- The fence is three polls of the origin that took the epoch; the takeover writes it into the epoch.
- Its hook judges this when a push starts and again when it ends.
- A landing moved in place judges it again just before its refs move.
- A takeover waits out the old holder's fence and one poll more before the new holder takes a push.
- So an origin cut off from the hosted remote, whose clients still reach it, lands nothing after a takeover.
- A holder copies each landing to its peer before it takes it, so a takeover loses no landing.
- The follower of the epoch takes the copy; it refuses a copy of an older epoch with `ORIGIN_NOT_HOLDER`.
- A holder whose peer does not take a copy marks the epoch `alone` and takes the landing.
- A takeover from an epoch marked `alone` needs `--accept-loss`; `bay doctor` names an `alone` epoch.
- Once the peer answers again, the holder sends it every ref that differs and clears `alone`.
- An origin takes push options, so a copy can say its epoch.
- Fixed a machine's live ref sent by its relay: the origin takes a newer summary under its own value.

## 0.7.119

- A check run on a view asks the view's server less: the kernel keeps what the view answered.
- A name the commit lacks is looked up once; the kernel keeps its absence as it keeps a found name.
- A directory opens, and a file closes, with no request to the view.
- A file opened again is read from the kernel's pages; the store reads its bytes once.
- The read set counts the requests the view answered (`asked`) and the objects read from the store (`fetched`).
- A view shadow's line and a view run's line give both counts.

## 0.7.118

- `bay merge --message <text>` commits the view's edits with your words, so an agent runs no `git commit`.
- Main's commit says those words: their first line is its title, as an agent's own commit's is.
- They win over the words of a commit in the view, and a later `bay merge` with none keeps them.
- After a start brought in newer main, no amend of bay's `checkpoint` commit is needed.
- The skill's steps for one script now use it, and name no author.
- A blocked change keeps why it was refused: `bay status` names it on the operation and on each receipt.
- An unchanged retry, and a `--wait` that reads a block another process wrote, repeat that why.

## 0.7.117

- A second origin on another machine can now take main over while the first origin's machine is down.
- Name each origin's peer with `bay.peer`, and the URL its clients reach it at with `bay.originUrl`.
- `bay host takeover <path>` makes an origin hold main; an epoch on the hosted remote names the holder.
- The origin that does not hold main takes no push, `ORIGIN_NOT_HOLDER`, and copies the holder every poll.
- A client whose origin is down, or does not hold main, sends its calls to the holder.
- A takeover is refused while the holder answers, `PEER_ANSWERS`, or while its copy is old, `PEER_COPY_STALE`.
- `--accept-loss` takes over from an old copy all the same, and loses what the copy lacks.
- An origin back after a takeover follows the holder, and keeps what the holder lacks under `refs/bay-origin/kept/`.

## 0.7.116

- `bay merge --wait` logs the refusal it reaches with its failing checks, so `bay status --checks` counts them.

## 0.7.115

- `bay status --checks` counts, for each check, the changes it refused in the last 30 days.
- It counts flaky refusals apart, and names each check's newest refusal: when, which change and why.
- A refusal that names no failing check, such as one an author's `bay merge --wait` reached, counts in `unnamed`.

## 0.7.114

- A `git` call bay makes after its own working directory was removed now runs.
- It runs in the store or work tree it names, else in the temporary directory.
- Such a call failed with `Unable to read current working directory`.
- So `bay merge --wait`, run in its change's view, read `failed` for a change that had merged.
- That happened when another agent's `bay start` freed the view while the merge still waited in it.
- A batch that lands on an origin on the runner's machine now moves its refs there in place.
- Before, only a single change's landing moved in place, and every batch pushed.

## 0.7.113

- A store whose origin is a bare repository on the same machine now lists the origin's refs in one process.
- Each listing of the origin is one `for-each-ref` in the origin, in place of an `ls-remote`.
- An `ls-remote` also started the origin's `upload-pack`, which listed every ref the origin holds.
- The patterns match as `ls-remote` matches them, so the answer is the same.
- An origin that hides refs from a listing is listed as before.
- So is a remote whose URL another rewrite changes, or whose `upload-pack` the store names.
- A call to a remote that waited 20 s or more and never reached its host is not tried again.
- Such a call waits out the connect timeout, about 130 s, so two more tries took 6.5 minutes.
- A call that fails sooner is still tried again, as before.
- When a call of an origin's serve round reaches no host on the hosted remote, the round stops calling it.
- The tail sends nothing in that round, but it still notes the trunk's lag.
- `bay doctor` then reads the origin degraded and shows what the address answered as `unreached`.
- So a round takes at most one connect timeout, and the lag drains soon after the hosted remote is back.
- Every `git` call bay makes now waits up to 5 s for a reftable store's table list lock.
- Each ref write of such a store locks that one file, and Git waits only 100 ms for it.
- On a busy disk another writer of the store can hold it longer.
- Such a write failed with `cannot lock references`.
- A bisect step whose record could not be written that way ended its bisect with no report.
- A store with the files backend locks each ref by itself, as before.
- A runner's timing line names a `git` call by its command, also when a `-c` setting comes first.
- Such a fetch was counted as local time, under the name `-c`.
- A read through the origin that runs out of its time now goes past the origin.
- It runs again on the hosted remote, and the origin counts as down for 5 minutes.
- That holds for every bay process of the store.
- Before, only a call that never connected went past the origin.
- A connection that opened and then stalled failed each read at its bound.
- A push that runs out of its time is not sent again, as before.

## 0.7.112

- An idle runner pass ends for good a change main holds whose record still names an operation that waits.
- Such a record came from an older bay's reopen, or from a runner that wrote over an unseen landing.
- The operation main published reads `published`, another of a revision main holds `no_effect`, any other `failed`.
- So readers no longer list it as waiting, and retention can cut its refs.
- A record that main lacks is left to its actor.
- A landing whose push goes to a bare origin on the same machine now moves the refs there in place.
- The runner links in the objects the origin lacks and judges the push with the origin's own judge.
- Then it moves the refs in one transaction that checks each old value.
- This holds only when the origin sends none of those refs to its hosted remote first, as in `mirror` mode.
- It also holds only when the origin's hooks are bay's own, run by the program the runner runs.
- In any other case, or when a check before the transaction fails, the push goes as before.
- The origin's reflog says `bay: landed in place` for a move in place.

## 0.7.111

- A mirroring origin's trunk lag now starts at the last pass that saw the hosted remote hold the trunk.
- A pass that waits minutes on a hosted remote that does not answer no longer moves that start later.
- So the lag `bay doctor` and `bay status` show only grows until the hosted remote takes the trunk.
- Before, the lag fell back after each slow pass, and an outage could stay short of red.

## 0.7.110

- A red post check can fail on the merge that changed it, with merges between it and the old pass.
- A runner that bisects now runs the old check on that merge once, when no run of it decides there.
- A failure there moves the range below the change, and the bisect names the culprit among those merges.
- A pass there leaves the red with the change, as before: it is the check's own.
- Until that run, `bay status` shows the merge as `suspect.old_check_unrun`, and its sentence says the run comes next.
- No fetch bay runs writes `FETCH_HEAD`, so a person's `git pull` merges what its own fetch brought.

## 0.7.109

- A looping runner moves its clone's refs from files to reftable as it starts, while it is their only writer.
- A clone that holds a view stays on files and says why; it moves at a later start.

## 0.7.108

- While main is red, a batch checked ahead of its turn runs the red post checks its head will run.
- They are judged against the tip the batch before it predicts, so the batch lands on that record.
- So batches no longer run a red check one after the other at their turns.

## 0.7.107

- A runner with `[runner] parallel_checks = k` now bisects a red post check k probes a round, side by side.
- The probes split the range into k + 1 parts: 16 merges take 2 rounds with 4 slots, not 4.
- The lowest failure and the highest pass below it narrow the range; one rerun still rules out a flake.
- Its `bisect` report names its `rounds`, and its `bound` counts k runs a round.
- With `[red] undo_after_s = 0`, the runner that names a culprit tells it and opens its undo at once.

## 0.7.106

- `[red] never_undo = ["<check id>", …]` in `.bay/config.toml` names checks whose red no runner undoes.
- Such a red is still told to its culprit's session, and its `bay status` row names no undo.
- A post check can now set `holds = false`: while it is red, it holds no change on its paths.
- Its red is told to its owner, and `bay status` shows it with `holds: false` and a sentence.
- No runner undoes its culprit; a runner still runs it on each new tip, so a fix clears it.
- `bay abandon <change> --adopt --why <reason>` now gives up a change another actor left, in one step.
- It makes no view, and the change's actor limit does not refuse it; the result names the actor before.
- `[runner] abandon_idle_days = N` has a runner give up each change never submitted and idle for N days.
- Idle means no new work and no heartbeat of its actor; the record names the runner and why.
- A runner looks once an hour and gives up at most 5 changes a pass; N is 1 to 365.
- A run on the base that stops because main moved now keeps no record, and the change is built again.
- Before, its `unknown` answer refused the change `CHECK_UNKNOWN`, and its author had to send it again.
- A machine can now refuse every program a repository names: `git config --global bay.repoPrograms none`.
- Such programs run outside the check sandbox: the hold, notify, wake, prune, runtime and assets plugins, and the executor's command.
- Under it, a trunk whose config names a hold plugin is held, and the reason names the setting.
- A trunk with no hold plugin is not held by it, and a freeze or a person's hold is unchanged.
- A wake records `not_attempted` with `REPO_PROGRAMS_NONE`; notify, prune and runtime skip, which is not an error.
- A named assets command and the executor's submit fail, naming the setting; bay's own asset store still works.
- `bay plugin test` of wake, notify and assets is refused, and `bay doctor` names the choice on a `repo_programs` row.
- It is read by `bay merge`, `bay runner run`, `bay status`, `bay prune` and `bay doctor`.
- Also `bay plugin test`, and each command that accepts a talk or moves an asset through a named command.
- Any other value, or a Git that does not answer, refuses them too: an unknown setting is never consent.
- A bisect run now asks again the units the red failed, so a path-picking adapter runs them.
- Before, the run on a red's base ran no unit, read unknown, and the bisect named no culprit.
- A box that declares no check environment no longer runs a check whose env variable it lacks.
- Its other checks still run there; a wait for a worker, doctor and presence name each unset variable.
- The view shadow line now ends with the CPU seconds of the real run and of the view run.
- A check that `bay.viewShadow` or `bay.viewRun` names and no view can stand in for is now named, with why.
- Under root, the bwrap check sandbox now drops every capability of the check.
- Before, a check that root ran kept them, and could mount past what the sandbox hides.

## 0.7.103

- A post check can now name `every_s`: it runs on main's tip at most once in that many seconds.
- A landing inside that interval is green when the check passed on the landing it last ran on.
- So `bay status --green-tip` no longer waits for each landing's own run of such a check.
- A red check still runs on each new tip, so a fix clears it at once.
- A newer failed run of the check ends that cover for the landings below it.
- A host whose registry signs only approvals no longer takes back a chain the origin compacted.
- A status sweep no longer pushes compacted chains back when the remote lacks one of their shards.
- `bay talk --show` now says whose key signed the standing answer: a person's or an agent's.
- A skill bay line: read a merged change's commit from the result, not from GitHub's copy of main.
- `bay status --green-tip` now reads a post check as `bay status` does.
- A landing with no answer of its own is green when a newer landing's run of the check passed.
- Before, such a landing was never green, so the read could name no tip for hours.
- That newer run also answers past landings that did not need the check.
- A failed newer run leaves such a landing not green.
- `bay talk` now sends a question's choices: `--option <label>=<description>`, once each, and `--multi-select`.
- Such a question talk holds the same choices as one the question tool asks.
- A question talk's close now says if the question tool took its answer.
- When the tool did not take it, the close says why: the answer came late, or none came.
- An origin now keeps a relay answer a day and an hour after its request is gone, not a week.
- A machine waits a day at most for an answer, so it read none of the older ones.
- An origin now removes relay requests and answers at most 64 to a push.
- A runner now takes the changes that can merge before one that waits for a person's approval.
- Before, each move of main rebuilt and checked the waiting change first, and the changes behind it waited.
- `bay.viewShadow` and `bay.viewRun` now read every value of the key, when it holds several.
- Before, only the last value counted, and the checks the other values named were not shadowed.

## 0.7.101

- An edit of a lockable file from an older copy is refused naming main's commit and the copy's own.
- When Git fails during that check, the refusal names Git's error instead of saying main changed the file.
- Before, such an error read as "main changed it", or let the edit through.
- A change's record now names the version of the bay that started it.
- So which bays the machines that start changes run is read from their changes.
- A process now ends its reader of a store that is gone when it opens a reader of another store.
- Before, a long-running process kept each such reader, and the removed store's files, until it ended.
- A runner that was live when the store's copy of the runners was fetched now reads unknown, not stale.
- Before, a read of a copy some minutes old could say no live runner served a change.
- A session is no longer told that no runner is running while the runners' state is unknown.
- When your change touches a check main is broken on, status names the start that makes it the fix.

## 0.7.100

- A runner's presence now says when each of its post pieces started.
- A runner busy for less than its live window, about a minute, still keeps its checks.
- Before, a runner five seconds into another piece lost the check, and both runners then ran it.

## 0.7.99

- An origin now sends at most 16 relay answers a push, and gives them at most three minutes a pass.
- Answers left when that time runs out go the next pass.
- Before, GitHub took no push of about a hundred answers, and each pass waited three minutes for it.
- A push of answers GitHub does not answer in time now makes those answers wait, as refused ones do.
- An answer GitHub refused before now goes in a push of its own.
- 0.7.98 said two answers kept back every answer: GitHub names only the first answers of a push it refuses.

## 0.7.98

- An origin now splits a push of relay answers that the hosted remote refuses whole, as its tail does.
- Before, two answers GitHub refused kept back every answer, so each push through the relay read UNKNOWN.
- An answer refused alone waits ten minutes, then twice as long each time, up to a day.
- The words kept of a refusal now include the rule's own line, not one line for each refused ref.

## 0.7.97

- A check on a view now first fetches the candidate's blobs its store lacks, as a made tree does.
- Before, a blob that another runner's merge wrote made the check an infrastructure failure.
- A runner now deletes a landed claim and its claim left on the remote after their chain moved.
- Before, they stayed there for good once an origin's sweep had taken them back.

## 0.7.96

- A runner now moves an abandoned change's claim into its shard, then its chain on a later pass.
- Before, only a merged change's claim moved, so the claims of abandoned changes stayed on the remote.
- A runner also moves the claims that earlier runners left behind, once their chains are in their shards.
- A runner that read an abandoned change only after its cut fetches the claim's commit, so the claim still moves.
- The remote's hook takes such a move only when the change was abandoned and retention cut it.
- A start no longer fails when a compacted claim's landed claim and commit are both gone.
- Inside its compaction hold, a runner now pushes only a full batch of its own shards.
- A runner now deletes a request or landed marker left on the remote after its chain moved into its shard.
- An idle runner also releases the leases those changes left behind.
- Checks now run at the lowest CPU priority, and in the idle disk class where the box has ionice.
- On an idle box a check runs as fast as before.
- An origin's tail now splits a push the hosted remote refuses whole, so one bad ref holds back no other.
- Before, GitHub refused a 200-ref push on each pass, and its copy lagged the origin by days.
- An origin's sweep no longer takes back a ref that its tail has just deleted or moved.
- Before, GitHub listed old values for some seconds, so compacted refs came back and moved refs became strays.
- A compacted ref that GitHub lists again at its recorded target is deleted there.
- The README now describes bay as it runs today, and asks Windows developers to help finish the port.

## 0.7.95

- A runner whose file an update replaced before it first looked now moves to the new release.
- Before, it watched the name of a file that was gone, and kept its version until it was restarted.
- The bay processes such a runner starts now run its own release. Before, they could fail to start.
- A read path a machine names twice, as `~/x` and as its absolute path, is bound once.
- Each check record now lists it once. Before, the sandbox bound it twice and records listed it twice.
- The release gate's Windows check now fails on a warning, as its clippy check does.

## 0.7.94

- A machine can run named checks on a view of the candidate, in place of a made tree.
- Name them with `git config bay.viewRun <checks>`. A fault of the view makes the check an infra_failure, never a pass.
- A glob in a check's `paths` now makes the policy invalid. Before, it kept nothing and bay said nothing.
- Name the directory, ending in `/`, or each file. `when_paths` and `[[access]]` paths still take globs.
- `bay status` no longer says no live runner serves a change when its copy of the runners is too old.
- It says the answer is unknown, and it does not tell the agent to tell the user.
- In mirror mode, an origin takes in a commit another writer put on the hosted trunk, when that loses nothing.
- A rewrite of the hosted trunk, or a commit that conflicts, stays a stray and is never written over.
- A runner's pass runs far fewer Git processes: shard tips, fixed names and note paths are read in batches.
- A fetch in a partial clone that would change no ref is answered by a listing and does not run.
- A runner no longer fetches old history again on each pass after gc pruned it from its store.
- A Git call that may fetch an absent object writes no commit-graph, so its write fetches nothing.
- The fetches Git starts for such a call run no auto maintenance, whose commit-graph write fetched old history.
- A fetch of objects by id, whose options come before the word fetch, also runs no auto maintenance.
- A post run that answered nothing no longer narrows what the next run on main is asked to test.
- A check in a view is told so: its request carries candidate.listing.view = true.
- Its adapter can then take the tree's files from the listing and walk nothing.
- A change whose check adapter answers `unavailable` again waits twice as long each time, up to ten leases.
- Before, each new claim reset that count, so an outage cost about one claim per lease.

## 0.7.93

- An origin no longer keeps a hosted value as a stray when its own ref already holds that value.
- So such a value no longer holds the origin's doctor red until a person removes it.
- A machine whose origin's name does not resolve asks it once in five minutes, not once per bay process.
- The answer is kept in the store, so each bay process of that store goes past the origin.

## 0.7.92

- A view's walk costs one request per directory, not per file: each listed entry carries its attributes.
- The view reads a directory's file sizes in batches, and the kernel keeps each listing and link.
- A read set names each entry a listing gave as present, whether or not the command looked it up.

## 0.7.91

- A check stops when its author asks again for the change, or gives it up, while the check runs.
- The runner records nothing of that check, and does not build the old operation again after main moves.
- A batch member that its author revised still lands.
- When its author asks again, a queue head keeps its place for the new request.
- A check that `bay.viewShadow` names can now write in its tree on the view, as in a made tree.
- Its writes go to a layer in the shadow's own scratch, never to the store.
- `bay virtual-tree --layer <dir>` takes the command's writes; without it, the view refuses them.

## 0.7.90

- A runner fetches the entries of a quiet talk its store lacks, then closes the talk.
- A talk it still cannot close stays open a day, and the pass names it.
- A status read through a tailing origin reads bay's refs from the origin, and target branches from the hosted remote.
- So `bay status` and the session hook no longer say that no runner runs while one does.

## 0.7.89

- Two runners of one remote no longer cut one change's chain: the runner that owns its shard cuts it.

## 0.7.88

- Tail mode: the origin takes in a create or fast-forward another writer made on the hosted remote alone.
- A runner's background compaction no longer stays a zombie after the runner moves to a new binary.
- Cleanup frees an ended change's view whose first checkout stopped before Git wrote its index.
- The files such a view lacks are never read or saved as its deletions.
- Cleanup saves a sparse view's edit or new file outside its paths, so the view of an ended change goes.

## 0.7.87

- A machine whose origin does not answer pushes bay's refs as a relay request on the hosted remote.
- The origin's serve applies each request to itself once and answers it; the push reads the answer.
- `bay.relay = false` in an origin turns its relay off.
- A tailing origin keeps a stray's value at `refs/bay-origin/stray/<oid>` before it writes over it.
- `bay doctor` in the origin is red, `UPSTREAM_BEHIND`, while it keeps one.
- A red after a check changed goes to that change alone when no later merge is on its paths.
- The help of `merge --wait` says a change behind another in line answers `queued` with its place.

## 0.7.86

- `bay runner run --once --check <id>` is refused when the shell lacks a variable the check declares in `env`.
- The refusal names each such variable. The check does not run, and no record is written.
- Before, the check ran without the variable and wrote an infrastructure failure for main's tip.
- A runner's idle pass closes a quiet open talk as `lapsed`; a later pass moves it into its shard.
- A talk is quiet when its last entry and its reply time are both `[retention] talk_lapse_s` old (default two weeks).
- One pass closes at most 50 talks of the runner's own shards; a refused close waits a day.
- The host takes a lapsed close from any agent or runner key, only past the lapse, naming its state alone.
- `talk_lapse_s = 0` closes no talk as lapsed.
- A runner's idle pass frees its own clone's views of changes that ended a day ago, at most hourly.
- A start still frees them at once; a view holding newer work stays, as a start keeps it.
- A start without `--adopt` leaves another actor's change alone when its view on this machine holds work its chain lacks.
- It does so at once, whatever the chain's quiet, and names `bay start <change> --adopt`.
- The bay skill names a commit's author in the command's environment, never `git config user.*` in a view.
- It amends the `checkpoint` commit that a start makes when it brings newer main into a view that held edits.

## 0.7.85

- `bay save <intent> --commit <commit>` lands the edits one commit makes on its parent, with no view.
- The parent is on main's history; the commit merges onto main's tip, and a conflict is refused.
- No checkout is read or moved; the change declares the files the commit changes, or `--paths` covering them.
- `--no-wait` answers once the change is in line, with its id.
- The same intent's open change takes a new commit as its next draft.
- `bay merge --wait <change>` lands such a change from any checkout, with no view.

## 0.7.84

- An origin in `through` mode sends a compaction push to the hosted remote in two parts.
- It sends the shard records first, and the deletes only when the hosted remote took every record.
- Before, one atomic push carried both, and a hosted remote could take the deletes and refuse the records.
- The origin then took the hosted remote's values, so those records were gone from both.
- Any other push still goes to the hosted remote whole.

## 0.7.83

- A view of a change whose chain was retention cut is due one retention window after the change ended.
- Before, it was due one window after the cut, which comes one window after the end.
- A view that a `bay start` of 0.7.82 kept is judged again at the next `bay start`.
- A start no longer fails on a compacted claim whose landed claim the remote lost.
- `bay start` reads that claim's change from its own store: the landed claim, else the claim's commit.
- The hook reads that generation as closed from the claim's commit, so the next generation can be claimed.

## 0.7.82

- `git config --global bay.viewShadow <check ids>` names checks that run again on a read-only view of the candidate.
- `bay virtual-tree` serves the view from the store; the second run follows each real run, one at a time.
- The shadow run decides nothing.
- One log line compares the two runs: verdicts, units, times, the view's ready time and its read set.
- A file in the view has no write bit and the commit's time, so an adapter trusts its listing.
- The read set names `ready_ms`, the time the view took to answer.
- A command started in the mount point runs in the view.
- `bay start` releases the views of landed and abandoned changes whose chains moved into the shard index.
- A view that holds work is saved under `refs/bay/view-kept/<change>`, then freed.
- It is freed once the retention window has passed since its change ended.
- A later move of another chain into the same shard does not delay it.

## 0.7.81

- A runner's compaction first fetches, by id in one fetch, the talk blobs that its store does not hold.
- Before, a blob-less store failed each compaction pass at `write-tree`, so it moved no ref.
- A name whose record the store cannot write stays a ref, and the push moves the other names.
- The runner names each such name in `left_out`, with the reason. Before, one such name failed the whole push.
- A read that fetches absent objects by id spends no `rev-parse` on a name that is a full object id.
- When the remote lacks one blob, that fetch fails whole, so the store asks again in halves.
- It asks at most 32 times a pass.
- For an hour, a store does not ask again for a blob that its remote did not give.
- A talk accept does not push back a talk that a runner compacted.
- The store deletes its copy of that talk.
- Before, a store pushed such a talk back to a host with no bay hook.
- The next compaction then moved it again.
- An accept asks for each talk that its actor sent by a pattern of the talk's name.
- Before, one sent talk that a runner had compacted failed the whole fetch, so no talk to the actor arrived.

## 0.7.80

- A looping runner writes one line an hour to its store's `bay/spent`, with `command` `runner`.
- The line holds the runner's Git and network time since its last line, by refs and tier.
- Its `parts` name the passes, the rows that they ran, and `until`: `hour`.
- A runner writes one more line as it returns, with `until` `end`. `bay runner run --once` writes that line too.
- Before, a runner wrote no line, so its network time could not be read from its store.

## 0.7.79

- A check with `reuse = "units"` does not run again the groups of units that passed on the base.
- Its result keys each group of units (`unit_keys`): a prefix of unit ids, with a 64-hex key.
- The key covers everything that the units of the group read.
- The next run's request names `reusable`: the record on the base, and its group keys.
- It offers only each group whose every unit passed there.
- The run names in `reused` each group whose key did not change.
- bay copies the units of that group from the record.
- Those units count toward `expected_minimum`.
- A group in `reused` that bay did not offer with that key makes the run `unknown`.
- A retry is offered no group, and no group that holds a unit of `rerun` is offered.
- Each run of a terminal record names its `units` and `units_reused`.
- `bay status` names them for the landings of the window under `detail.flow.units` (`total`, `reused`).
- Before, each run ran every unit again, also when nothing that the unit reads had changed.
- A push that an origin refuses keeps two more fields in its line in the origin's `bay/spent`.
- `parts.said` is the first line of the refusal, and `parts.refs` names the refs that the push sent.
- Before, only the pusher saw the refusal, so a later read on the origin could not name its cause.
- An approval check can say `logic_only = true`. A run check that says it is invalid.
- Such a check asks no yes for a covered path whose change touches only comments.
- bay reads a path so only as a modified regular file in Rust, Python or TOML.
- It reads at most 64 such files and 8 MiB. Each other covered path asks a person as before.
- A comment that a tool reads, as a doc comment or `# noqa`, counts as logic.
- A `not_required` row and an approval row name the comment-only paths under `comments_only`.
- An approval holds across a merge that changed only comments in the paths it covers.
- Before, each comment change to a covered path asked a person for a yes again.
- A policy can name `[[access]]` rules: each lists `paths` globs and the `writers` who may change them.
- A start whose declared paths a rule covers whole, by an actor it does not name, is refused.
- The refusal is `PATH_NOT_WRITABLE`. Its detail names the path, the rule, its writers and the actor.
- The runner blocks such a change when its merged tree changes a covered path, and nothing merges.
- The host refuses a runner-signed merge of such a change, by the rules at its parent.
- A batch never takes a change that touches a covered path.
- A policy repair, signed by a registry key, is not held to the rules.
- Rules need `[policy] signing = "all"`, and `.bay/policy.toml` covered by a rule or an approval check.
- Before, any actor could change any path, and only an approval check asked a person.
- A runner does not undo the culprit of a red whose newest failure changed the check.
- It waits until a run of the new check on that merge fails as well.
- Before, the old check's verdict alone could undo a change that the new check passes.
- A red check's post run that was asked units again, found each gone and ran none, widens the next range.
- The next post run is asked what changed since the red's last pass, not since its newest failure.
- Before, each later run was `unknown` and the red stood on every tip that changed none of its paths.

## 0.7.78

- A red post check stays red when a change merged on it with a run that passed against its base.
- Before, the next change on the check's paths was not asked the red's failed units again.
- Its run then passed on paths that no failed unit read, and the red cleared while the failure stood.
- A repository can set `[view] refresh_on_conflict = true`. It is off by default.
- Then the idle wait that tells a session of a `MERGE_CONFLICT` refusal also runs `bay start <change>`.
- It runs only when the session is idle and the view is the actor's.
- The view moves onto main with the conflict markers, and a second line names the paths.
- The refresh stops before the view moves when a write reached the view after its checkpoint.
- It stops too when the session started a turn. The line then says why.
- Before, the agent read the refusal and ran `bay start` itself in its next turn.
- An origin's `pre-receive` writes one line in the origin's own `bay/spent` for each push it judges.
- The line names the time of the judgement (`parts.judge_ms`) and of the forward to the hosted remote (`parts.forward_ms`).
- It names the forward's push by the refs it sent (`network_by_refs`).
- Before, nothing told the origin's judgement from its forward.
- A runner, and an origin that serves, start each line they write to a log file with its UTC time.
- A log file is a file that the process's stderr goes to, as a service's log is.
- Through a terminal or a pipe, the lines do not change.
- Before, no line in a runner's log had a time.
- So a reader could not tell a live check from a stall.
- When a batch fails, the head searches it.
- Then `bay status` of the head names the step of the search (`operation.bisect`).
- It names the size of the batch (`of`) and the prefix that the check covers (`prefix`).
- It names the steps done (`done`) and the most checks left (`left`).
- The sentence of the change says the same. A `taken` row of `bay queue` names the step too.
- Before, a read showed only that the head was being checked.
- So a search of an hour looked like a check that stopped.
- A check ahead of its turn stops when it gives way to a head that nobody runs.
- Its runner then lands that head, and now it visits the check's change again in the same pass.
- Before, that change waited for the runner's next pass, a whole interval later.
- A red post check names the merges after a merge that changed the check.
- When the evidence names no merge as the cause, the merge that changed the check is told so.
- Its line names the merge where the changed check first failed (`first_failure`).
- Each merge on the check's paths after it, up to that failure, is told too (`since_change`, `among`).
- When a run of the new check failed on the merge that changed it, only that merge is told.
- Before, the merge that changed the check was told that the check first failed there.
- The merge that added the failure was told nothing.
- An origin now forwards a push again when its hosted remote refused it with no cause.
- That is a refusal where no ref was taken, each ref says `failed` and the remote said nothing more.
- Before, a `bay start` through that origin failed with exit 20, and the same start worked a minute later.
- The idle wait of a session ends at once when the change of its queued operation is gone.
- Retention removes a change's ref on the remote some time after the change ended.
- Before, the wait polled the remote for an hour, then woke the session to say it still waited.
- So each idle hour cost the session a turn with nothing to do.

## 0.7.77

- `bay status` and `bay status --all` show how far the origin's hosted trunk lags (`detail.origin.main`: `lag_s`, `checked_s`, `stray`, `refusal`).
- `bay host serve` publishes the lag at `refs/bay/origin/lag` when it changes, or every 300 s.
- A status that cannot read the lag says why (`detail.origin.unread`).
- Before, only `bay doctor` on the origin's own machine read the lag.
- A runner's presence names only the operation whose lease it holds (`holding`).
- A pass that holds no lease names none, and post work names `post`.
- Before, each runner named the first operation that waited, so several runners named the same operation.
- A runner's presence carries `stale_after_s`: the age past which bay judges it stale, by that runner's own settings.
- A reader outside bay can use it in place of a copy of bay's rule.
- A batch whose check gives no answer on its machine ends its bisect, and the head runs alone.
- Another machine then checks the head's own gap.
- Before, the bisect checked each smaller prefix to the check's time limit and recorded each as a failure.
- A head's terminal record keeps the checks that no attempt records (`other_checks`, `other_check_s`).
- These are each round of a batch that did not land, and each lone check that main's move stopped.
- `bay status` shows both.
- Before, the record showed only the check time of the attempts.
- The rework count reads a move of main under an operation as `main_moved`.
- A serve pass names where each stray sits (`strays_by`): the runner whose log or presence it is, else its namespace.
- A runner's compaction pass moves a closed talk into its shard once its last entry is older than its window.
- The window is the retention window, and never less than 7 days.
- The record keeps the talk's tip, its `talk.json`, its step log and each of its entries.
- An open talk stays on the remote.
- The host takes the delete of a talk's ref only with its whole record in the same push.
- The host takes it only for a closed talk, and only past its window.
- `bay talk --show` reads a talk from its shard when no ref holds it.
- Then `kept` names the shard commit, and `signed` is null.
- Before, no talk left the remote, and every fetch and push listed each one.
- An idle runner pass ends a change as landed when main holds its publication and its record is still live.
- This applies when its newest operation was refused `CHANGE_ALREADY_MERGED`.
- Bay publishes the operation of the revision that landed, if there is one. Retention can then cut the change.
- Before, such a change stayed `ready`: no runner visits a blocked operation, so nothing ended it.
- The timing record of each command splits its network time by the tier each call went to (`network_by_tier`).
- The tiers are `origin` (the store's bay origin served it) and `direct` (the store's own remote).
- A third tier, `origin-down`, is a call sent to an origin that never answered.
- A store's records then say what share of its calls the origin served.
- Before, a record did not say whether a call reached the origin or the hosted remote.
- A check's request names `candidate.listing`: a file that lists each entry of its tree, with its blob and size.
- The listing also names `kept_mtime_s`, the time of each file that bay kept from its store.
- A file at that time, with no write bit and its listed size, holds its listed blob's bytes.
- So an adapter can take each such file's blob from the listing and hash only the other files.
- Bay keeps a file only after it hashes the file's bytes to its blob.
- A file whose bytes hash to another blob fails the tree as a fault of bay or the store.
- Kept files now carry the time 2000-01-02.
- After the update, each store writes its files again once, and the prune removes the old files.
- Before, an adapter hashed each file: 23-33 s a run, where bay made the tree in 1-3 s.
- A fetch that loses a local ref to another fetch of the same store is tried again after 0.2 s.
- Before, it waited 1 s, the wait for a host.
- On one machine, 29 of 337 merges in a day waited so.
- Before a check that reads history runs in a blob-less clone, bay walks only the new commits.
- Those are the commits that its last walk of the same paths did not reach.
- The store keeps that commit for each set of paths, under `bay/history/` in its Git directory.
- A mark that names a commit that the store does not hold is no mark.
- Then bay walks the whole history again.
- Before, each run walked the whole history, even when no object was absent.
- On one machine, that took 11-18 s for each run of each such check.

## 0.7.76

- A check's run on the base names in `rerun` each unit that the candidate failed.
- It names the units of main's red there, as before.
- A base record answers only the units that it ran or named gone.
- A failing unit that the base result leaves out is new, as before.
- The record names it gone, so the next candidate uses that base run again.
- Before, an adapter that selects by changed paths ran the base's own diff, not the candidate's failing units.
- Such a unit counted as new, and a bisect refused a change that did not break it.
- A runner keeps a place in the line only for a live runner on another machine.
- A runner on its own machine shares the worker that did not start the check.
- A machine that cannot be read keeps no place.
- Before, any other live runner kept the place, and the line waited for a hand-off that could not succeed.
- A push refusal that an origin relays from its hosted remote is pushed again.
- Before, the publisher read it as bay's own refusal.
- Then a checked head failed and went to the back of the line.
- A start by intent answers `CHANGE_SUPERSEDED` at once for another actor's change that waits in the queue.
- The answer names `bay start <change> --adopt`, which still takes the change over.
- Before, the start watched the change for the whole takeover window and then took it over.
- The `check-cpus` row of `bay doctor` shows how many CPUs of `bay.checkCpus` a check gets.
- It shows this for this process and for each live runner of the machine.
- It names the listed CPUs that a check does not get (`outside`, `runners[]`).
- A runner that gets none of the listed CPUs degrades the row.
- Before, a check lost the listed CPUs outside its runner's own CPU set with no word.
- A compaction of a store's packs and refs runs at `nice 19`, and at `ionice -c3` where it exists.
- Before, it ran at nice 10 and took CPU from other work on the machine.
- A lease names its holder's process.
- A runner that starts again takes over at once a claim that its earlier process left.
- It does so only when that process ended on the same machine.
- A live process under the same runner name keeps its claim.
- Before, that runner and every other runner waited the full lease (`lease_s`) on the dead process.
- A start whose environment names a person (`BAY_REQUESTER`) keeps the name on the change.
- The landing names the person in a `Requested-by` trailer; `[trailers] requester` renames the key.
- An older bay refuses the `requester` key.
- Set it only when every bay that reads the repository is 0.7.76 or later.
- A status read that cannot reach the remote names the age of the last sweep (`detail.stale_s`) and `detail.fetched` false.
- Before, it named no age.
- The timing record of `bay status --all` carries the age of the fleet map's fetch as `stale_s`.
- A post check that no landing in main's newest 64 answered runs on its owner alone.
- Another runner runs it only when a landing that wakes it is as old as the check's timeout.
- Before, every runner that served the check ran it on the same tip.
- A red whose pass and first failure right above it share no producer names no culprit.
- Its suspect names the producers on each side as `apart`.
- A runner of a producer that failed the check runs it once at the pass.
- A pass there names the culprit as before.
- A failure there is recorded as an `infra_failure`, and that machine leaves the check to the other machines.
- Before, the merge between a pass on one machine and a failure on another was the culprit.
- An undo could then take that merge off main.
- In a blob-less store, one `for-each-ref` resolves each 8 KiB of the ref names that a read finds absent.
- Before, each absent name took one `git rev-parse` process.
- A runner's compaction pass ran about 12,000 of them: about 80 s of a 130 s pass.
- A bisect step whose run decides nothing (an `infra_failure` or `unknown`) no longer stops the bisect.
- The next step runs the landing nearest the midpoint that the runner did not run, as `git bisect skip` does.
- When the runner ran every landing below the range's newest failure, the plan says so once and runs nothing.
- Before, one such run stopped the bisect, so the red had no culprit and no undo.
- Each pass then started an empty bisect again.
- A new place in the queue and its change's `queued` record go to the host in one atomic push.
- When the host refuses that push, bay pushes the place alone and the record after it, as before.
- Before, each place took two pushes, and a push to a busy host takes several seconds whatever it carries.
- The timing record of each command splits its network time by the refs each call read or wrote.
- The field is `network_by_refs`, for example `fetch queue+queue-done`.
- Before, it named only the Git command, so it did not say which reads of the remote took the time.
- An origin serves any object it holds by its id (`uploadpack.allowAnySHA1InWant`).
- `bay host` sets it, and `bay host serve` sets it on an origin made before.
- A blob-less runner that reads through an origin fetches the delta bases of its packs by their ids.
- Over SSH, the origin spoke protocol v0, which refused each such read.
- Before, the runner could not read such a change and read it again on each pass.

## 0.7.75

- The stores of one repository on one machine keep each other's rows on the machine's live ref.
- Each row names its store, and a write replaces only its own store's rows.
- A write pushes by compare-and-swap; when another store wrote first, it reads the remote's summary and writes again.
- A store that records no sessions, such as a runner's clone, never replaces the agents' doctor verdict.
- Before, a runner's doctor pushed a summary of no sessions over the agents' sessions, and pushes refused each other.

## 0.7.74

- A change checked against a red main reads main's records again before it runs that check on main.
- So it uses a record another runner made on main during its check, and the check runs once.
- A post run of a check on main's tip, and a bisect step, now answer that check on main.
- Before, only a run made before a merge answered it, and the head ran the check on main again.
- A post run answers only for the units it ran; for any other unit, the check runs on main.


## 0.7.73

- An origin that tails can mirror (`bay.upstreamMode mirror`): a landing pushes main to the origin alone.
- So a landing never waits on the hosted remote, or on its rules.
- `bay host serve` then sends main to the hosted remote as a fast-forward, with no force.
- A commit another writer put on the hosted main is never written over.
- `bay doctor` in the origin is red for it (`UPSTREAM_BEHIND`), and when the hosted main lags past `bay.lagRedS`.
- `bay merge --help` says the `--expedite` reason is kept only when bay grants it at submit.
- A head's batch takes in the changes behind it that cannot pass it.
- No more than three changes that need a check pass one head.
- Before, the batch left out every change that might pass, and those that could not waited for the next head.
- With a footprint on every check, a busy line landed one change at a time.
- When a batch fails, the runner writes a line as it checks each part of the batch.
- Its last line gives the result and the next step.
- Before, a search of an hour showed only "still running", and the runner looked stopped.

## 0.7.72

- A queue listing reads no commit: bay reads each commit's time once and keeps it.
- Before, each listing read every queue commit again, and a runner lists its queue hundreds of times a run.
- A change no longer runs past a head whose changed paths a red check of main covers.
- That head runs the red check before its merge, on a base that a move of main changes.
- Each line of the spent log says how old its answer's view of the remote was (`stale_s`).
- `bay doctor` is red when a box read path for checks refuses every check, and `bay status` gives that reason.

## 0.7.71

- A kept answer of a fixed Git query is moved into place with no disk sync.
- Its checksum refuses an answer that a crash left empty or part-written, and bay asks Git again.
- Before, each new answer waited about 25 ms for two syncs; a head cycle asks dozens.
- A Git call's wait ends when its output closes, not at the next poll.
- Before, a call that ended at 3 ms was seen to end at 7 ms.

## 0.7.70

- `bay update --version` records the release it installed as the newest release when it is newer than the one recorded.
- So a pinned box's runners move to it in the pass their binary changes, not an hour later.

## 0.7.69

- A pinned runner with its own `XDG_STATE_HOME` reads the newest release the box recorded in either state.
- So it moves to a new release in the pass its binary changes, not an hour later.

## 0.7.68

- A runner a day past its last pass is retired: `bay status --all` lists it in `retired_runners`, not `runners`.
- A retired runner owns no compaction shard, so the live runners move its shards' names at once, not last.
- A presence is still never deleted: a runner that passes again is a runner again.

## 0.7.67

- `bay look [<commit>]` writes one commit's tree read-only, shared on the machine, with no change and no live-change slot.
- Its result names the folder, the commit and its Git tree, so a grade names exactly what it read.
- Files are linked from the check tree store; every file and folder of a look is read-only.
- A look ends by `bay look <commit> --end`, or a day unused while no process works in it.
- An adoption reads a change's idle time from its last work: a receipt another actor's refused command left is none.
- A takeover that must watch the window first says so, with how long the change has been idle.

## 0.7.66

- A follow counts every process below a bay process as that process's own: bay's Git reads never hold a move.
- Before, a follow run inside the worktree was held by its own Git child.
- Evidence notes are written as compact JSON on one line. Pretty printing added about a fifth to each note.
- A pretty note from an older bay still reads: records are signed over their canonical JSON, not the note.

## 0.7.65

- A follow counts the processes below an agent's process as its own only when a hook named that process.
- So in a terminal multiplexer, outside an agent session, every other process in the worktree holds it.
- bay's own processes are known by the file they run, not by the name `bay`.
- A move that Git refuses says how many paths are in the way and names the first.

## 0.7.64

- A start never checkpoints a view that still holds conflict markers from a refresh.
- It answers MERGE_CONFLICT with the paths; `bay live checkpoint` keeps nothing and says why.
- A record of more than 256 units keeps its plain passing units as grouped ids and one time sum.
- The 32 slowest passing units and every unit that failed or says more stay whole.
- Reruns, counts and `bay status` time sums read both shapes; the small form is signed as written.

## 0.7.63

- `bay follow` moves a worktree to the newest fetched main now and at each session start, when nothing is lost.
- A move needs a detached HEAD, clean tracked files, a main that contains HEAD, and no other process there.
- Otherwise the worktree stays and the session is told why in one line.
- A good commit signature is kept, keyed by commit, class file bytes and Git config; later reads skip Git.
- A key taken out of the class file is never answered from a kept verdict.
- bay's hook reads a publication's four trailers and its committer in one Git call, not five.

## 0.7.62

- A check that ends `unknown` or `infra_failure` with no unit keeps the adapter's exit and its stderr end, masked.
- `bay doctor` names each link in a check's path to a file that the check sandbox hides.
- A runner busy in a check's environment stands aside, so a free runner of that environment runs the check.
- `bay runner run --once --check <id> [--tip <rev>]` runs one post check on one landing, outside the election.
- `bay runner drain --hold` keeps a runner stopped, also when its service starts it again, until `--cancel`.
- A merge that changed its own post check gets one run of the new check; a pass clears the red.
- A red says when its fix changed the check, so the fix's own post run used the old check.
- A pass whose work panics ends; its heartbeat no longer posts a fresh, holding presence forever.
- A git call that times out ends every process it started and removes the temporary packs they held.
- A timed-out fetch gets twice its bound next time, up to 30 minutes, so a store far behind catches up.

## 0.7.61

- A check `path` directory this box has and the check sandbox hides makes the check `infra_failure` before it runs.
- The reason names the directory and the `bay.checkReadPath` line that lets checks read it.
- A directory the box lacks is no refusal.

## 0.7.60

- A change that supersedes a landing of a red's range is not a fix of that red.
- So it waits behind a head under a long check, and that head is not checked again.

## 0.7.59

- A pinned file deleted in a view leaves the manifest, so the next fill does not fetch it back.
- A worker wait names every environment its candidate needs, and each check the change's own policy moves.
- An environment only one machine can serve is declared with `git config bay.singleMachineEnvironment`; the warning leaves it out.
- A host hook reads bay's keys from its config snapshot, and an absent file costs no failed Git call.
- A batch plan reads each entry ahead of it once a pass.
- A compaction push moves whole shards, its own first, and holds until they fill a batch.

## 0.7.58

- A wait left to another runner holds while that runner steps on the change's chain.
- A status asks each work tree's top level and each remote's URL once per process.
- A listing status builds its listing once: its sweep no longer builds it again to save it.

## 0.7.57

- A runner's line splits a landing's publish into mark, publish and tell, each with its local Git time.
- `bay status` gives each actor's merges in the last 7 days and their cycle time.
- A ref listed again after its compaction is deleted with no new shard commit.

## 0.7.56

- Through a pipe, bay writes its plain copy on stderr only when stderr is a terminal.
- A listing read in a linked worktree keeps the flake rows that flaked and each target's decision.
- A runner no longer pushes back a chain that another runner moved into its shard.
- Before, two runners of one repository pushed an empty shard commit about every 40 seconds.

## 0.7.55

- A name the hosted remote could not lock stays out of the store's compaction for 24 hours.
- Before, one runner pushed that same compaction again and again, and the rest of its shard waited.
- A batch takes in no place whose check this machine could not run; another machine runs it.

## 0.7.54

- A check run again after a try that no worker answered takes an evidence id of its own.
- Before, that try failed on every pass: two different records under one evidence id.

## 0.7.53

- A unit that fails here is judged against the base run here, not a base pass from another machine.
- The record names the base record it set aside, in `baseline.passed_elsewhere`.

## 0.7.52

- A machine whose assets plugin cannot ask the store leaves the change to a runner on another machine.
- A blocked change sent again unchanged repeats why it was blocked.

## 0.7.51

- A machine that sets `bay.checkCpus` runs each check on those CPUs alone, and each record names the list.
- `bay doctor` counts the listed CPUs bay may run on.

## 0.7.50

- A machine that could not run a check leaves it to another machine, also once its wait ended.
- A machine that could not run a check is never the one it is handed back to.

## 0.7.49

- A post check one machine cannot run, as a unit's `infra_failure`, goes to a live runner on another machine.
- A machine that could not run a post check twice leaves it to the other machines for a day.
- A merge the host never took says when to merge again, and `bay merge --wait` waits that out.
- A newer pass answers a post check whose run answered nothing (`unknown`).
- `bay status` says "is on main" only when main holds the landing.

## 0.7.48

- A pass of an older check names no culprit: the change that edited the check owns the red.
- A red's bisect counts a run on the base only under the base's own check definition.
- Under `bwrap`, a check's `TMPDIR` is a short path, so a Unix socket there binds.
- A landing push the host took in part is taken back on the remote, so it never stands landed.

## 0.7.47

- A wait for a worker names why: the adapter's answer, a hand-back's cause, or environments not served.
- `bay.checkStartCpuSome` can be judged on the cgroups `bay.checkStartCpuCgroup` names, never the box's own pressure.

## 0.7.46

- A red that fails past the reach reads on to its last pass, so its culprit keeps its pin.
- A failure at the oldest landing read no longer makes a red the check's own.

## 0.7.45

- A `--paths` value is a path from the repository's root: `/src/` is declared as `src/`.
- An undo whose main moved under it decides again on that main, in the same pass.
- A pass tells and undoes main's reds, and plans post work, between its visits, once a minute.
- Over its ref budget, a runner cuts the oldest ended changes first.

## 0.7.44

- On a red main, a batch runs the red's checks and lands unless a member makes the red worse.
- A runner counts a peer present for its lease, so a presence that arrives late starts no second post check.
- Runners over the ref budget take compaction shards in an order of their own, so two seldom push one shard.
- A load run reads each landing from its batch, never from a later visit.

## 0.7.43

- With another runner live, a change takes a place even in an empty line, and later changes wait behind it.
- A change alone behind the head is checked on the main the head predicts, and lands on that check.
- A free push refused for a place another runner gave it takes that place and pushes again.
- A red check that never passed runs once where it was added: a pass bisects, a failure is its own.
- A load run's runners and agents end with it, however it ends.

## 0.7.42

- An origin forwards again, after 1 s and then 3 s, a push its hosted remote could not check.
- A retention-cut change moves whole into its shard with its chain and request, and leaves no ref.
- `ref_budget` defaults to 0: the retention window bounds the live refs; a budget holds the move back.
- A store deletes its local copy of a ref that a shard records.
- The load test splits each landing's lead into queue wait, check and publish, and keeps the runners' logs.

## 0.7.41

- A host judges its trunk rule once a push in its pre-receive hook; a serving origin removes the update hook.
- A fetch that lost its local ref update to another writer of the same store is tried again.
- A load test now measures lead time, hook time, live refs, status time, lost landings and undo at volume.

## 0.7.40

- A red's teller reads the logs and presences just before it tells, and counts itself only while live and serving.
- A change whose landing main never took opens again on its author's `bay merge`, ten minutes after its record.
- A runner judges a post check's owner by the presences its pass fetched, and no longer runs its peers' checks.

## 0.7.39

- `bay status --green-tip` names the newest landing of main with every post check green.
- Each check record names its CPU seconds and whether it was carried; the flow sums them per landing.
- A push the hosted remote refuses through an origin names the hosted remote's own reason first.

## 0.7.38

- A log joined again after a push answered a fault holds each terminal record once.

## 0.7.37

- A red reads a flaky merge as its pass when no run there failed a unit the red fails.

## 0.7.36

- A visit's terminal record goes only with its chain's push; a refused chain leaves it to the lander.
- Runners compacting at once each take shards of their own, so no compaction push loses its shard's lease.

## 0.7.35

- A check's `!` exclusions narrow what bay predicts it reads, so an excluded change passes the head.
- A compaction push sizes itself by its fixed cost and its cost per name, and leases only its shard.

## 0.7.34

- A changed-only check keys its record by its base's tree, so changes that wake it still batch.

## 0.7.33

- A runner reads a lowered ref budget on its next pass, not after its count expires.
- A compaction push moves as many names as the last push's time allows, near ten seconds a push.

## 0.7.32

- `bay merge --expedite <why>` runs a change next, alone, within the repository's `[expedite] per_day`.
- `bay queue` marks an expedite's place with `expedite`.

## 0.7.31

- A runner whose check gives no answer on its machine hands the change to another runner.
- A runner's compaction push moves one shard, at a bounded cost, on a pass that ran no operation.
- `bay status` names a red's automatic undo, or when a runner undoes it.
- The README leads with what bay does and a quick start, and the code backs each claim.

## 0.7.30

- Outside a push hook, bay's Git writes objects into the store, never an object directory its environment names.
- `bay doctor` names a ref whose object the store lacks, and how to recover it.

## 0.7.29

- A runner undoes the change that turned main red when no fix comes within `[red] undo_after_s`.

## 0.7.28

- The skill says what a new session hears, how each origin mode waits, and when to choose tail.

## 0.7.27

- A machine keeps fetched large files for a day; its next checks take them from disk, hashed first.

## 0.7.26

- A runner's queue retention no longer fails when another runner removed some of the same places first.
- A runner whose claim another runner took stops its checks at once and claims no batch member.

## 0.7.25

- A check's log names how long bay took to make its tree, and whether the tree was whole or part.
- A change merges past a head in its check when that check's records on main never read or listed it.

## 0.7.24

- A batch with footprint lanes ends at a change whose slowest check is slower than the head's slowest.
- A head lands the longest prefix of its batch that a check ahead of its turn already passed.

## 0.7.23

- A session never acks or wakes on a question it asked a person, and no session acks a closed talk.

## 0.7.22

- The agent hook refuses a fetch that copies every `refs/bay/*` ref into another namespace.
- A ref lock briefly held on the host at an evidence push is retried, never reported as a runner collision.
- A queue place another runner already released, or gave to another operation, no longer fails the batch that releases it.
- `bay start` reads a landing on main even when its landed marker is missing, and opens the card's next generation.

## 0.7.21

- A machine can cap its runner's share, `bay.runnerParallelChecks` and `bay.runnerAhead`; each only lowers the repository's value there.

## 0.7.20

- A landing's checked record and evidence ride its landing push, which saves one push to the host per landing.
- A host's hook judges trunk on the evidence a landing push carries, as well as stored evidence.

## 0.7.19

- An origin takes a place a third writer holds when two runners reserve it at once, so neither loops.

## 0.7.18

- New bytes written over a pinned file are pinned again at save and merge, so the store holds them.
- Old bytes left in a folder never undo a newer manifest line.

## 0.7.17

- A runner's journal names why a landing's push was refused, with the host's own reason.

## 0.7.16

- The evidence stage reads which policy and adapter paths changed outside bay in one git walk.
- Adapter paths match literally, so a path with `*` or a leading `:` names only the commits that changed it.

## 0.7.15

- A pass ends with its work; a presence push that outlasts it finishes beside the runner.
- `bay status --all` shows `stale` as null, and says why, when this store's copy of the presences is too old.

## 0.7.14

- A runner pushes its presence beside its pass, so an idle pass no longer waits for that push.

## 0.7.13

- A queued change names the head it waits behind and that head's holder, on the runner's line too.

## 0.7.12

- When its origin does not answer, a peer uses the hosted remote, unless the origin wrote there that it tails.
- An origin that tails writes `refs/bay-origin/tails` to its hosted remote first, and removes it when it works through again.
- A call whose ssh server sent no greeting is tried again, as one that reached no host.

## 0.7.11

- `bay host serve` moves to a newly installed bay between passes, as a runner does.
- Each command's time line also records how it wrote its result and how many bytes.

## 0.7.10

- A not-required check's reason no longer quotes its `when_paths`; it names any exclusion that dropped a path.

## 0.7.9

- A start after a landing that lost its merged claim opens the next generation, with or without `--new`.

## 0.7.8

- A runner no longer claims a change whose environments its machine serves only in part.
- A machine can set check-start load limits, `bay.checkStartLoad1` and `bay.checkStartCpuSome`; above either, its runner claims nothing.

## 0.7.7

- A runner's log that went apart from the remote's joins it again at its next push, never forced.
- A runner reads its own logs before it fetches them to find an event it already holds.

## 0.7.6

- The skill shows one script per change: start, edit, commit, merge, and a background wait.

## 0.7.5

- `bay merge --wait` hears of a runner's merge on another machine within one heartbeat.
- Before a merge, bay asks the asset store with main's plugin, not an older copy in the clone.
- Agent texts name one background wait, `bay merge <change> --wait=3600`, in place of status reads.

## 0.7.4

- `bay update` no longer trusts the key that signed 0.1.1 to 0.1.4.

## 0.7.3

- `bay host serve` fetches what it takes by object id, so a first sweep of many refs brings its pack.

## 0.7.2

- A batch whose push landed but answered a fault is merged in that pass, never yielded over its landing.

## 0.7.1

- An agent's idle wait tells an operation whose change landed as merged, whatever state its record was left in.

## 0.7.0

- `bay host <path> --upstream <url>` makes an origin: it takes a push only after the hosted remote takes it.
- `bay host serve <path>` keeps the origin current with what other writers push to the hosted remote.
- `[origin] url` in `.bay/config.toml` sends bay's refs and main through the origin; other refs keep their remote.
- With `git config bay.upstreamMode tail`, bay's refs reach the hosted remote after the origin takes them.
- A tailing origin names a ref another writer moved on the hosted remote a stray, then writes it over.
- `bay doctor` on an origin names its hosted remote and its mode, and goes red without its hook.

## 0.6.157

- `[runner] author = "Name <email>"` writes the commits bay makes on main; bay stays the committer.

## 0.6.156

- `bay doctor` names a shallow store, the commits in its boundary, and the command that ends it.
- A command's spent line keeps what the host said on each call it tried again.
- A merge fetches its change's chain once: the read it starts early is the one it uses.

## 0.6.155

- A machine pushes its live summary at once only when a session starts, ends or holds another change.
- A row that would soon read as stale also goes out at once.
- A change only in a row's time or state waits for the keep-alive: a sixth of the takeover window.

## 0.6.154

- An agent's idle wait wakes its session once with each queued operation's outcome: merged, refused with its reason, or failed.
- A wait whose agent ended wakes no one, and leaves the outcomes to the next wait.

## 0.6.153

- A prompt's hook checks for a live runner first: with one live, it reads no change record.
- A landing's records reach the box's refs only after its push: no other process can push them first.
- A change whose chain says landed is answered merged only once main holds its commit.

## 0.6.152

- The skill tells a script to start its merge wait without awaiting it and end: the later output wakes it.

## 0.6.151

- A session outside a view hears nothing at its start when nothing waits on it.
- A session that reads `bay status` again within 15 minutes hears once that one background wait replaces it.
- A command that only names `bay status` in quoted text or a here-document reads nothing.
- A landed change whose marker the remote lost counts as landed, and the next landing restores the marker.

## 0.6.150

- A landing's wake fetches no log and rides the next push of the log: two fetches and a push fewer.

## 0.6.149

- A change passes a head another runner holds only once that runner's lease names what its check covers.
- A batch passes over a place another runner holds, and each change whose check reads that place.
- A landing releases its runner's lease in its own push, so the next head waits on no push.

## 0.6.148

- A runner that joins the queue takes the place its change already holds: no duplicate places.

## 0.6.147

- A batch pushes its members' chain records and the log with main: three members take 7 pushes, not 8.
- A batch whose member was revised during its check still lands in one push, its records with it.

## 0.6.146

- A landing pushes its chain record and terminal record with main: one landing takes 5 pushes, not 6.
- A runner's journal line names each step's time and count of pushes and fetches.

## 0.6.145

- A landing whose chain its landing runner left checked is recorded on its chain, and runners stop visiting it.

## 0.6.144

- A change whose place a check with no clear answer released keeps its turn when it takes a place again.
- The host refuses a place that names a rank no such release gives.

## 0.6.143

- A runner checks alone, on main, a change behind the head that no planned batch check covers.
- A change that fails alone joins no batch: it runs alone at its turn, and its author is woken early.
- A check ahead of its turn stops when the line's head has no runner, so a runner takes it.

## 0.6.142

- A batch pushes its members' records and the log at once: three members take 8 pushes, not 11.
- The post work reads main, the registry and the evidence notes once for all its stages.

## 0.6.141

- A batch's culprit is refused at once on its carried failure, and runs none of its other checks.

## 0.6.140

- One live runner bisects a red post check, so two boxes never run the same bisect probes.

## 0.6.139

- A runner beats a long lease an eighth of the lease apart, not each heartbeat: fewer pushes per check.

## 0.6.138

- `bay queue` reads its rows' request times with no diff, so a store read is fast again.

## 0.6.137

- `bay queue` lists a change a runner checks with no place in the line under `taken`, and says so.
- `bay status` judges a lease's age when its copy of the remote was fetched, not when it is read.

## 0.6.136

- A change that could pass the head joins the head's batch when a check of that batch reads it.
- The setup page says a change to any check's `adapter` file wakes every check.

## 0.6.135

- A talk to an agent named show, round, answer or backbrief is refused: those are bay talk's options.

## 0.6.134

- A sweep never asks for this clone's own evidence notes, so notes not yet pushed are not downloaded again.
- A clone whose copy of main names a lost commit is reported damaged, not as bay not set up.

## 0.6.133

- A change passes the head only when no check of the head's batch reads it.
- A call to the remote that reached no host is tried again after one and three seconds.
- A sweep keeps the retention cut of an ended change, so it never fetches the same chain again.

## 0.6.132

- A second runner checks the next batch while the head is checked alone, and keeps to its lane.

## 0.6.131

- One start makes one change when the host refuses its push but keeps its chain.

## 0.6.130

- A start claims its intent's next generation while a checkpoint of its view pushes its chain.

## 0.6.129

- A read of a change whose runner's lease looks expired says so, and whether a live runner takes it over.

## 0.6.128

- A read of the line from this machine's copy starts the sweep when the copy is past its window.

## 0.6.127

- A read of the line reads the record of an ended change cut by retention once, not on every read.

## 0.6.126

- A read of the line reads the record of a merge request it found answered once, not on every read.

## 0.6.125

- A read of the line says whether it read the changes waiting for a runner.

## 0.6.124

- A session is not told of a refused or failed operation its change has since merged past.
- A read of the line at deadline zero lists the changes waiting for a runner, as last fetched here.

## 0.6.123

- A red post check is told by one live runner that serves its environment, not by each.
- A culprit a bisection pins after its suspects were told is told it broke the check.
- Another runner takes a post check from its owner a timeout after the tip merged, not after its last answer.

## 0.6.122

- A newer revision waiting when its change merges ends, and says `bay merge` in the view sends it next.
- The `--wait` help says a live runner takes a merge whose environments this checkout does not all serve.
- A merge waits while another session's start removes a merged change's view, then answers merged.
- Each change a batch merges wakes its author once, not only the batch's first change.

## 0.6.121

- `bay merge --wait` asked again after a merged change's view is removed answers merged, not `VIEW_INCOMPLETE`.
- A post, bisect or warm run names itself in its check request's `turn`.
- A post check runs on one live runner that serves its environment, not on each.

## 0.6.120

- A head needing environments no live runner serves together leaves the line, so the changes behind it merge.

## 0.6.119

- A runner started under a live runner's producer name is refused before it claims any change.
- A runner revisits a waiting change that names a repair only once main holds a red it answers.
- A change on a red check's paths runs the red's failed units too, so skipping them never clears it.
- A plain `bay merge --wait` handed to the runners ends at the progress deadline, or when its repository is gone.
- A change waiting for environments no live runner serves together says so, and says to tell the user.
- A change waiting for a post check's environment is taken once main is green on that check.

## 0.6.118

- A machine whose own check gives no answer hands the change to a live runner instead of blocking it.
- A start removes session records untouched for the retention window, with their state folders.

## 0.6.117

- The agent hook refuses a call only on purpose: a hook that fails or hangs lets it go on.
- The agent hook judges a tool call without starting Git, in tens of milliseconds.
- The shell guard reads quotes and heredocs as a shell does, and judges command substitutions.
- A runner answers a change merged when the line released it published, though its record still says checked.

## 0.6.116

- A check's kept files stay a day after last use, so the next check links them, not writes them.

## 0.6.115

- A runner does not revisit a head another runner holds while that runner's lease keeps beating.
- `bay update` names only what is left after it: `bay doctor` in each repository.

## 0.6.114

- `bay update` lists what each newer release brings and names the next steps to run.
- A red batch lands its first passing part at once, and the members after it go back to the line.
- A batch's search records each part's checks as it finishes, so a stopped runner loses none.

## 0.6.113

- A runner does not revisit a head another live runner serves until that runner or main's rules change.
- On macOS a check runs the developer tools' git, so a check that uses git works in the sandbox.
- A runner moving to a new binary leaves no exited git child behind.

## 0.6.112

- A runner reports a change another runner merged from that change's record, with one fetch and no push.
- A candidate built again after a stopped check never reuses an earlier candidate's number.

## 0.6.111

- A runner passes over a head it cannot serve, or one another runner holds, without fetching main.

## 0.6.110

- A change a red post check routes waits in its place for a runner that serves it.
- A busy worker's change keeps its place for another runner, after two hand-offs it rejoins the back.

## 0.6.109

- A runner stops a check as soon as main moves under it, and builds the change again.
- A start removes a day-old folder in the views directory that no view owns.
- A start prunes kept files no check tree links any more.

## 0.6.108

- After a landing, the next change in line starts with fewer Git calls and round trips.
- A landing records its change and its log in one push.
- `bay doctor` counts a view kept inside bay's own folder once.

## 0.6.107

- A change waits behind a head checked for two minutes, so the head is not checked again.
- A change after one whose work was already on main no longer says it waits for it.

## 0.6.106

- A change whose earlier revision already landed now ends as landed, so it no longer counts as live.

## 0.6.105

- A runner takes the next change in line within seconds of a landing, not at its next pass.
- A batch includes changes that joined the line after its pass first read it.
- `--interval-s` is now the longest a waiting runner sleeps between passes.

## 0.6.104

- Runners keep their lease on a ref of its own, so a change's history no longer grows with every heartbeat.
- A host running bay's hook takes this release before its runners: older hooks refuse the lease ref.
- A merge-time range's high end is now the 95th percentile, so fewer changes land later than it says.

## 0.6.103

- bay status says when each live change reaches main, from its draft on, with a range and speedups.
- The estimate's accuracy shows in the flow's recent section; each check environment shows its waiting changes, runners and check times.
- A draft says what its agent did last: edit, check, commit, command, idle or waiting on you.

## 0.6.102

- A store bay fetches into keeps its refs packed, so a fetch never walks thousands of loose refs.
- An ended change's view is freed after its window; its unsaved work is kept under `refs/bay/view-kept/`.
- A live `bay queue` asks the remote twice, not five times.

## 0.6.101

- A status read that repeats an unchanged answer says so once, and how to wait in one call.
- `bay merge --wait` keeps its time limit and says what to do when it returns still waiting.
- A change waiting on `--after` names what it waits for; `bay queue` no longer counts it as waiting.
- A saved status answer counts as current while no ref has moved, with no age and no refresh.
- A runner's visit to a change that only waits fetches and pushes nothing of its own.
- bay's store of saved answers stays within 256 MB.
- `bay waiting` fetches only what it lacks and keeps no scratch refs; `bay doctor` names crowded ref namespaces.

## 0.6.100

- `bay start` asks the remote twice, one fetch and one push, instead of four or five times.
- `bay status` and `bay status --all` keep history answers in a shallow store, two to six times faster.
- `bay status --deadline 0` answers at once from this machine's last answer, names its age, and refreshes behind.
- The bay skill is a short core with reference files beside it; `bay install` places the whole folder.

## 0.6.99

- `bay queue --deadline 0` says when this machine read the line, once its copy is a minute old.

## 0.6.98

- A view kept by an earlier bay's judgement is judged again, so a view holding only bay's commit goes.

## 0.6.97

- A head needing no check lands in the same pass when main moves under it, not a pass later.
- An ended change's view holding only bay's own commit is freed; the commit stays under a ref.

## 0.6.95

- `bay doctor` sizes check scratch and bay's own folder first, and says `null`, never 0, when out of time.

## 0.6.94

- A change in line that conflicts with main says so and names the fix, not "wait your turn".

## 0.6.93

- A refusal quotes the check's failing line, never a passing one.
- `bay queue --deadline 0` says how old its copy of the line is; `bay status` keeps it fresh.

## 0.6.92

- A check's scratch tree goes once its operation ends, in stores without a runner too.
- A store bay fetches into keeps few packs: past 50, bay compacts it in the background.

## 0.6.90

- A batch claims its members in one push and records them as checked in one more, not two each.

## 0.6.89

- `bay status` shows the last six hours: merges an hour, waits, work done again by cause, and time to main.
- A change a runner holds says how long since its claim.
- A change revised during its batch's check now merges with the batch under load too.

## 0.6.88

- A change revised during its batch's check merges as checked; the next `bay merge` sends the newer edits.
- `bay queue --deadline 0` and `bay doctor --deadline 0` answer at once from this machine, with their age.

## 0.6.86

- `bay status <change>` names a queued change's place, how many are ahead, and when it reaches main.

## 0.6.85

- A head is passed by at most three unrelated changes, counted while it checks or waits, not only on yields.

## 0.6.84

- `bay merge --wait=<seconds>` reads its change once a second, not five times, while it waits.
- A Git command killed at its time limit no longer leaves an index lock that fails the next merge.

## 0.6.83

- `bay merge --wait` behind a held change reads it once a heartbeat, not five times a second.
- A runner visits a change waiting in line again only when the line, main or the change moves.

## 0.6.82

- `bay status <change>` builds only that change's row, not the fleet's sections, so polling costs far less.

## 0.6.81

- `bay doctor` publishes its verdict only when it changed, or every ten minutes, not on every run.
- `bay start` of your own abandoned change opens it again, instead of answering ready while it stays abandoned.
- `bay status --all` names the machine it ran on in `this_machine`.
- `bay start` passes over a kept view whose change and files did not move, reading nothing of it.

## 0.6.80

- `bay start` judges a kept view of an ended change again only after something in it moved.

## 0.6.79

- `bay status` names on each live change the red checks of main its change touches (`red_on_paths`).
- `bay merge` reads the remote side by side before it writes: four waves of calls instead of seven.
- A runner keeps a live head's queue place past its deadline, up to twice it, while its chain moves.
- A runner removes a finished operation's queue places an hour after their release, not after the retention window.
- `bay status` keeps an ended change's view check until the view moves; `checked_s` says its age.
- `bay status` keeps evidence reads of unchanged notes, so a later read skips them.
- `bay status` reads each ref once, and none its listing of the changes just named.
- Each command records its time, Git time and network time in `.git/bay/spent/`, kept seven days.

## 0.6.77

- `bay status` answers at once from a sweep under 60 s old, while one shared sweep refreshes the store.
- `[status] serve_stale_s` sets that age; 0 makes each read wait for its own sweep.
- `bay start` reads the remote in one fetch after trunk, three round trips instead of five.

## 0.6.76

- `bay status` remembers each verified evidence signature, so a later read skips checking it again.

## 0.6.75

- `bay status` checks its views and describes its changes side by side, so a busy store answers sooner.

## 0.6.74

- A delivery talk closes once its recipient backbriefs `done` with a bay merge on trunk as evidence.

## 0.6.73

- Kept history answers are one small file each, so a command reads only the one it needs.
- `bay start --paths` holds a folder whose name has `[`, `*`, `?` or `\`, never folders its glob matches.
- A landing's post check reads `pass` once a run on a newer main tip passed it, naming that landing.
- A change whose start ended before its claim was pushed takes the intent's next free generation.
- `bay start <change> --fixes <change|check>` makes a live change the repair in place, keeping its id.
- Merging a landed change again answers `merged` from its record and writes no operation.
- A reliability talk closes once its recipient backbriefs `done` with evidence on trunk.

## 0.6.72

- A history answer that cannot change is kept in the store, so the next command reads it without Git.

## 0.6.71

- `bay status` starts far fewer Git processes: one object reader per run, and each fixed query once.

## 0.6.70

- The skill covers working in more than one repository; `--after` follows only the same repository.
- `bay doctor` no longer advises fetch commit-graph writes where the site turned them off.

## 0.6.69

- `bay install` leaves an up-to-date settings file unchanged; it no longer reorders bay's hook entries.

## 0.6.68

- A project may add its own conditions to bay's wait-for-talk hook; doctor and install keep them.

## 0.6.67

- `bay status` keeps answering at once when only runner and agent presence has moved.

## 0.6.66

- `bay status` answers at once, from its last answer, while nothing in the clone has moved.

## 0.6.65

- A batch's failing change is refused on the batch's own check when its checked files match, not rechecked alone.

## 0.6.64

- A change that merges past the head no longer joins its batch, so the head's check is never thrown away.

## 0.6.63

- `bay status` reads all its talks in one batch, not one Git call per entry.
- `bay status` no longer waits for a remote sweep that cannot finish before its deadline.

## 0.6.62

- The skill shows how to hand work to another agent without waiting for a merge.

## 0.6.61

- `bay status` no longer lists changes already on main whose records still read ready.

## 0.6.60

- A change whose files no check ahead of it reads merges while those checks still run.
- The hook after a tool batch no longer waits for its talk poll; talks arrive at the next hook.
- In a headless Claude Code run, the turn-end talk wait ends at once instead of holding the run.
- The hook before a tool call reads the trunk's name and tip once, not five times.
- A tool batch that only reads files skips the view's status read.

## 0.6.59

- Main's commit is titled by the agent's own first line; the intent titles it only when the agent wrote none.

## 0.6.58

- The skill says where one change's times are: `bay status <change>`, in `operation.timing`.

## 0.6.57

- A change already on main whose record missed its landing is no longer counted live, nor named oldest.
- `bay status` judges cycle time, queue wait and check time over the last 7 days, not 30.
- A red main's sentence says a change to its files runs the check first; it no longer says they wait.

## 0.6.56

- The skill gathers how to keep merges fast: waiting without a loop, one live change per file, adoption.
- It also lists a maintainer's settings for speed, with a worked example of a policy and config.

## 0.6.55

- A runner's heartbeat during a long check costs the same at its end as at its start.

## 0.6.54

- `CHECK_UNKNOWN` says why the check gave no answer, and `bay status` shows it on the receipt.
- `bay start <change>` says when it kept your edits and moved them onto the newest main.

## 0.6.53

- A runner no longer waits inside its pass while another runner holds a change; it looks again next pass.
- `bay start <change> --adopt` takes a change idle longer than the takeover window at once.
- `ABANDON_REFUSED` names the change's owner and you apart, and points to `--adopt` once the owner is gone.

## 0.6.52

- A runner's pass fetches the queue less often, and fetches again only what it reused.
- A runner lists the remote's refs for compaction at most hourly while under the ref budget.
- Before, every pass listed them all, about 1.7 seconds on a store of 30,000 refs.
- An approved change merges its approved candidate even when the runner's visit reads the remote again.

## 0.6.51

- A runner that cannot serve a change's check environment no longer takes it from the queue.
- Before, such runners kept taking it, each spending a minute to find no worker.

## 0.6.50

- `bay queue` no longer lists a later request of a merged change as arriving.
- No runner takes such a request, so the line showed a wait that only grew.

## 0.6.49

- A passed change whose queue place another runner gave up while it merged rejoins the queue.
- Before, it failed and another runner ran its check again.

## 0.6.48

- For a store with too many packs, `bay doctor` advises Git's incremental repack, not `git gc`.
- A `git gc` can drop trees a partial clone needs, and bay never fetches them back.

## 0.6.47

- A runner that takes a change another runner could not check keeps it until its lease ends.
- Other runners no longer take it mid-check, which could stop a change from ever merging.

## 0.6.46

- In Grok, bay's talk wait at a turn's end returns at once, so turns no longer stall on stop hooks.

## 0.6.45

- `bay merge --from <branch>` after its change ended unmerged opens a new change from the branch's tip.
- `bay start <intent>` after its change ended with nothing to add opens a new change.
- `bay merge` of a change that ended with nothing to add is refused `CHANGE_ALREADY_MERGED`, not a missing-folder error.

## 0.6.44

- `bay status` says since when the remote has not answered, instead of telling you to read again shortly.
- A stale `bay status` of one change says it is stale too.
- bay's fetches never start Git's auto maintenance, so frequent reads no longer pile up repacks.
- `bay runner install` prints one command that also schedules hourly Git maintenance for the repository.
- `bay doctor` names a store whose maintenance cannot run: a stale lock, too many packs, an empty ref.
- A looping runner whose repository was removed stops instead of retrying.

## 0.6.43

- A runner pushes a landing's evidence with its change record and its log without a fetch: three round trips fewer.
- `bay merge` refuses a new revision of a merged change `CHANGE_ALREADY_MERGED`, even when main read stale.
- A looping runner says why a pass failed and tries again at its next, instead of exiting.

## 0.6.42

- A claim left by a change's own `bay merge` that stopped is taken over after six heartbeats, not a lease.
- A runner's later merges in one pass read the remote once, not twice: about a quarter fewer fetches.

## 0.6.41

- A red check's notices say changes on its paths run it before they merge, not that they wait.
- `[policy] passes_red` is gone: a change on a red check's paths runs it first, so none needs a bypass.

## 0.6.40

- Nothing waits on a red main: a change on its paths runs that check first and merges unless worse.
- A landing names the red checks it ran before its merge in `detail.red_checked`.
- `MAIN_RED` is gone, with `operation.red_holds` and `operation.red_frees`.

## 0.6.39

- A failed check's sentence names the failed unit and its first line, at `bay merge` and in `bay status`.
- A change that edits the failed check's own files hears the check ran as main has it.
- `bay merge` refuses `MERGE_CONFLICT` before the change queues and before any input provider runs.
- An edit of the policy or a check's own files merges with the policy `revision` raised by bay.
- A refused policy edit says `POLICY_INVALID` with its next step, and wakes its session; never an empty block.

## 0.6.38

- `bay merge` refuses `UNDOES_MERGED` before the change queues, so an agent hears at once.
- A runner's line counts only its own operation's Git calls, not heartbeats or other changes.

## 0.6.37

- A change moving thousands of files no longer spends minutes checking what it would undo.
- Moving a file another change created is no longer refused as undoing that change.
- `UNDOES_MERGED` names every file and change it found at once, in `detail.also` beyond the first.

## 0.6.36

- A runner's line also names each Git command's slowest call.

## 0.6.35

- `bay update --check` no longer puts off a machine's next automatic update.

## 0.6.34

- A runner's line for each operation names the Git commands that took longest, with time and count.

## 0.6.33

- Two unrelated edits to the policy no longer collide on `revision`; bay merges them and writes the next number.

## 0.6.32

- `bay status` read past its deadline says it is from the last fetch, and never "Done".

## 0.6.31

- In a repository with no checks, `bay merge` pushes a change itself, in seconds, instead of waiting for a runner.
- A change to `.bay/` there still goes to a runner.
- A runner no longer moves config keys renamed in 0.4.0; `bay install` still does, and `bay doctor` names them.

## 0.6.30

- A new view sits outside your checkout, so tools looking up its parents never find the checkout's files.
- Agent products no longer treat a view as a protected `.git` path. A view already open stays where it is.
- `bay doctor` names views a deleted clone left behind; bay does not remove them.
- The guide says to declare a workspace's root files and lockfile with its paths.
- `bay install` from a development build no longer replaces an installed bay.
- `bay doctor` says where a clone's disk went, and what the next `bay start` would free.

## 0.6.29

- A session resumed without `BAY_ACTOR` keeps its name, so it is never refused its own view.
- Its hooks and its shell now agree, and it hears the talks sent to that name.
- A repository can list paths that merge past a red main, in `[policy] passes_red`; it starts empty.
- Such a change's result names each red check it passed, in `detail.passed_red`.
- `bay merge` pushes a change no pre-merge check covers itself, in seconds, instead of waiting for a runner.
- A machine with no disk floor set now has one of 5 GiB; `bay.minFreeMiB = 0` turns it off.
- `bay update` on a terminal shows the step it is on and its seconds.
- `bay status <change>` keeps what `UNDOES_MERGED` would undo, in `operation.undoes`.
- `bay talk --backbrief` with no `--outcome` no longer repeats the ask as its outcome.
- A change a red main holds hears which of its files hold it, in `operation.red_holds`.
- A talk to a name no record holds says so in its sentence, not only in its detail.
- `bay start --dry-run` says which checks and live changes some paths would meet, and writes nothing.
- `bay status --all` now counts machines green and red; before, it could say "Done" with machines red.

## 0.6.28

- A checkout behind main is no longer told its hooks are missing when main holds them.
- `bay doctor` reads `behind_main` there and says taking main is all it needs.
- A session outside a view hears to run `bay status` first, and who it acts as.
- It also hears when it falls back to the user name because `BAY_ACTOR` is not set.
- A view of an ended change kept for its work loses its ignored build output at the next `bay start`.
- Its edits, its untracked files, loose ignored files such as `.env`, and the view itself stay.
- `bay start` removes this clone's day-old half-written packs; before, only a runner's pass did.
- Below the disk floor, `bay start` frees those packs and ended views first, then measures again.
- A `DISK_LOW` refusal names the views it released in `detail.released_views`.
- A plain `bay status` now says who owes each open change's next step, and names those needing someone.
- Before, it could say "Done; nothing else is needed." with changes refused.
- A change a check left unanswered three times says bay stopped asking, never "Wait for it."
- `bay waiting` reads every change in one call: seconds, not minutes, on a large store.
- `bay waiting` says what waits for you and, for one change, the command that answers it.
- `bay start` states in `detail.pre_merge` whether a check will hold the change's merge, and names it.
- `bay doctor` names a pre-merge check every change waits for; it is advice, never red.
- A view holding read-only build output is now released; before, it stayed for good, unreported.
- Releasing a view no longer unregisters another worktree whose folder is briefly absent.
- A conflict found while a change waits in line now wakes its author once, through `[plugin.wake]`.
- A plain `bay status` also says how many talks you owe a reply, in `detail.talks_owed`.

## 0.6.27

- A view whose first checkout stopped before git wrote its index is judged against its commit.
- Only files that differ from that commit, or that it lacks, count as unsaved work.
- Before, `bay start` moved the whole view aside as unsaved and made it again.
- A change that failed the same units, for the same reasons, on two mains is not checked on a third.
- This holds only when each failing unit names a file the change changes; a new revision is checked.
- The refusal names those units in `detail.fails_as_before`.
- A waiver now carries to a rebuild of its change on a newer main.
- It carries only when the patch is the same and the check fails there the same way.
- The merge names the waiver in `coverage_gaps`, with `carried_from`, the candidate the approver waived.
- The checks the waived failure stopped run on the rebuild before it merges.
- When one of those fails, `bay waiting` asks the approver about that check only.
- A change refreshed with `bay start <change>` reads the waiver from the remote, so it carries too.
- Before, every merge on main voided a waiver that its change had not yet used.

## 0.6.26

- Under `signing = "approvals"`, a change to only the policy and its check scripts is a repair.
- Main's checks still judge it, and an enrolled approver may waive each one on that candidate.
- Its own new policy still runs every check, and none of those is waivable.
- A waiver is never a pass: the merge names it in `coverage_gaps` with the real verdict.
- Before, a fix main's checks could not judge waited with no way through.
- A check waived on its candidate runs no more.
- Before, a waived check with no clear answer ran again, and the merge failed.

## 0.6.25

- A post check no worker answered waits ten times what its try cost, from ten minutes to the hour.
- Before, it always waited the hour, so one 12 s try held its check that long.
- A check that holds changes still waits five minutes.
- With no proven culprit, a red post check is told to each merge on its paths since it last passed.
- Before, it was told to its first failure, a merge the check's paths may not name.
- With no merge on its paths, the first failure is told, as before.

## 0.6.24

- A hook polls the remote in a child, `bay live poll`, and waits for it at most 3 s.
- So a slow remote never makes a product drop a hook's output at its timeout.
- What a poll brings after the 3 s is told at a later hook; one poll runs at a time.
- A lockable edit's lock waits for the remote at most 10 s, then is refused `REMOTE_UNREACHABLE`.
- A wake line over 200 characters is cut at a word, marked `…`, and names where to read it all.
- A red owner's wake line keeps its fix command whole.
- A red failing on new units tells the merges on the check's paths since its previous failing run.
- A red post check whose newest failing run answered its failed units is asked what changed since that run's landing.
- A change's run that cannot read main's policy leaves it to a live runner and says `bay update`.
- A change's own run whose push the host refuses for permission leaves the operation to the runners, with no retry.
- An operation of a landed change is never live: a runner's presence no longer names it as `holding`.
- This release also carries 0.6.20 to 0.6.23, which were not published on their own.

## 0.6.23

- A post check's failure that a rerun follows says so in its record, and when the last rerun is due.
- Until then a red judgement reads the check as not yet answered: no red, hold or culprit.
- The rerun's pass makes the check flaky; its failure opens the red as before.
- A rerun whose record never comes, as when its runner died, opens the red once it is due.

## 0.6.22

- With a footprint, a red names no culprit when the pass and the first failure read the same bytes.
- Its say calls the check flaky, or its environment failed; the check's next run on main clears it.
- With `bisect_post`, a one-landing culprit standing on one record of the check is checked again at that landing.
- A pass there clears the red; a second failure confirms the culprit, and the check runs no third time.

## 0.6.21

- `bay status` waits for its sweep of the remote at most `--deadline` seconds (default 3).
- Past the deadline, a status answers from the store as the last sweep left it, with a `stale_read` warning.
- Every status names `fetched_at`, the time of its sweep, and `stale_s`, its age in seconds.
- A store runs one sweep at a time; a status that finds one running waits for it until its deadline.
- A sweep past the deadline runs to its end in its own process; the next status reads its result.
- A sweep's window starts at its end and lasts twice the sweep's time, from 15 s to 60 s.
- The sweep a status starts writes the coordination cache again; the agent hook judges writes against its trunk.
- The next runner pass reads an operation blocked `MERGE_OUTCOME_UNKNOWN` again.
- A candidate that landed is recorded landed; one that did not land is published once.
- A red never names as culprit a merge that changed the check itself; that merge's post ran the old check.
- The red says so, and the next `--fixes` change on the check's paths is judged by the new check.
- A note whose blob the store lacks is unreadable on the batch read of evidence notes too, never "no records".
- A status lists again the changes live before its sweep, so a change the sweep saw merge shows merged.
- A status whose sweep moves trunk to a tip with no config refuses with `CONFIG_MISSING` again.
- A status read lists the change chains by name and reads trunk's log once for the views it checks.
- It walks the changes' start times from Git's commit graph, so a read from the store does less work.
- A runner skips a post check on main's tip when another producer's counted record already answers it there.
- Its next run of that check asks about what changed since that answer.

## 0.6.20

- `bay status` asks the remote once: one dry-run fetch lists every namespace, and bay writes only the refs that moved.
- A status with nothing moved on the remote writes no ref.
- A status reads its sections side by side, and reads each chain's record once.
- A listing's sweep serves the status reads of its store for 15 s.
- A push from the store ends that window, unless the store holds each ref the push sent.
- A failed push always ends the window.
- A status served by that window names the sweep's time as its `fetched_at`.
- Offline, a status tries the one sweep, then fetches as before.

## 0.6.19

- `bay update` names the installed and the new version; a pin below the installed bay is never its target.
- Session start writes `BAY_ACTOR` only when the environment named it.
- A status of a change a fault stopped says why and what to do next.
- A wait on a stopped change names that change, and the runner parks it.
- `bay status` fetches its refs at once, and accepts this actor's talks beside them in two round trips.
- `bay status --since` fetches the log, the lanes and the talks at once.
- `bay status` judges main's red from the judgement the last status saved, reading only what moved.
- A records read asks a note only where its notes tree has directories; the flake window is one read.
- A listing checks only the reader's own views for leftovers.
- A status settles the chains it fetched in one read, and reads the landings' policies in one batch.
- A process reads each change record once; a later read of every change batches only the heads that moved.

## 0.6.18

- A runner does not claim an operation another runner blocked, until its re-arm reaches the remote.
- A runner visit that leaves a blocked operation unchanged writes no receipt to its change.

## 0.6.17

- `bay queue` counts no landed or abandoned change as unread after the retention cut drops its operations.
- A post check no landing of a full window requires is judged by its newest answer past the window.
- It stays `pending_beyond_window` while a landing there needs a run, or the reach holds neither answer nor the check's start.
- A retention cut of an abandoned change keeps the land request its record names, so the host takes it.

## 0.6.16

- A runner removes the half-written `objects/pack/tmp_*` files its own clone has held for a day.
- A wait on a change nobody submitted names that change and its actor, who must `bay merge` it.
- A runner visits such a wait again only once a chain it read moves.

## 0.6.15

- A red's fix names its check, its owner or its `--fixes` name, not a merge it failed on later.
- A change naming such a merge is the red's fix only when it changes the red's paths or check.

## 0.6.14

- An evidence read in a blob-less clone lists note paths in one git call, not one call per name.

## 0.6.13

- A runner's journal names each judgement of main's red that takes a minute or more.

## 0.6.12

- `bay runner drain` stops a runner between operations once its post pieces end.
- A red's fix is a change that names its check, its owner, or a change it failed on.
- A change that names a suspect merge is a red's fix only when it changes the red's paths or check.

## 0.6.11

- A fix for a red main runs first in a pass, ahead of changes submitted before it.
- `bay status` warns `single_machine_environment` when only one machine's runners serve a check environment.
- A wait on a red main names its check, the change to fix and any fix already on main.
- `detail.batch.stopped_at` names the change a batch ended at, when one entry ended it.

## 0.6.10

- The merge that added a red post check to the policy owns it, when the check never passed.
- Its `--fixes` name is that merge, and `suspect.check_added` names it; the walk stops there.

## 0.6.9

- A batch cut at a member that cannot join lands the members before it, after one more check.
- Its journal line names that member and why; `detail.batch.stopped` is `not_joined`.

## 0.6.8

- A post check unanswered for half the red window runs before a red check of its environment.

## 0.6.7

- A batch passes over a place this runner cannot read, and its journal line names it.
- The line checked ahead passes over such a place too, instead of ending there.

## 0.6.6

- A post check may retry its failed units (`retry_on_failure`); a pass then is flaky and turns no red.
- A retry that does not report each failed unit is unknown.
- `bay status` counts the flakes of post checks too; a bisect step does not retry.

## 0.6.5

- A policy change is routed by its own new checks too; a box that cannot run them leaves it.

## 0.6.4

- While main moved under a running repair, a change that skips the line waits for the repair.
- `bay start <change> --paths` declares the paths the change does not cover yet; it keeps its place.

## 0.6.3

- `bay queue` prints the live line head first as one `bay.queue/1` document, with changes no runner placed yet.
- When a post check turns main red, bay tells the change that owns it, once.
- A post check that reads history fetches the history of the paths a post run set aside.
- A repair passes a check whose fix waits for its run; it still waits for a red check.
- A red check no worker answered is tried again after five minutes, not an hour.
- A runner asks a check with no clear answer again once main moves, up to three candidates.
- A runner reaps each process it starts in the background, so it keeps no exited child.
- When a red's newest failure changed the check itself, the red says so and names the `--fixes` step.

## 0.6.2

- A red clears only when a check run passes after the fix; a fix's name alone no longer clears it.
- A fix answers a red only when it is newer than the red's newest failure.
- A fix may name the red's check, or any merge the red names; the runner and the host judge alike.
- While a fix waits for its run (`pending_fix`), changes on the check's paths wait too.
- That run is asked for the check's failed units again, over the paths changed since its last pass.
- A repair runs in the runner visit that places it.
- A box with no check sandbox leaves its operation to a live runner.
- `bay status` reads change records and post answers in batches, with far fewer git processes.
- A history check fetches every version of the files under a wildcard directory.
- `bay status --all` with no fetch record says to run `bay status` first.
- The adopt text says work in the takeover window stays with the change's actor.
- Every next step is 25 words or fewer.

## 0.6.1

- A superseded operation never takes its successor's place in line, and never runs.
- A `when_paths` glob that starts with `!` excludes the paths it matches.
- An approval asks only for the paths its `when_paths` list keeps; a red post check holds only those.
- `bay save --paths` saves only the edits under those paths, from any checkout, and leaves it as it was.
- A view refuses another actor's write; `bay start <change> --adopt` takes the change over.
- A red post check with no pass in its window reads back up to `[red] reach` commits for one.
- With no pass in that reach, the red row says how far it read; each runner reads it once.
- A red row says whether its owner is a proven culprit or only where the check was seen failing.
- A red post check asks its adapter to run its failed units again.
- Post checks of different environments run side by side; a runner moves to a new binary once they end.
- A check keyed by its commit keeps out of a batch only the members whose diff wakes it.
- A check that runs long says so in the runner's journal, once each interval.
- A copy of another change's chain is never a live change; `bay status` leaves it out of its lists.
- A broken policy on main judges talk by the last valid one; with none, the refusal names the fault.
- A history check reads every version of its paths in a partial clone.
- The README says talk is off until main's policy sets `[talk] enabled = true`.
- The release gate checks the changelog word rule before it compiles anything.

## 0.6.0

- Talk is off unless main's policy says `[talk] enabled = true`; `kinds`, `senders`, `recipients` and `wake` narrow it.
- `bay talk <who> "<what>"` asks in two words: a discovery talk, its reply owed by `[talk] follow_up_s` (one hour).
- The same open ask is one talk (`already_sent`); `--to-change` naming nothing is refused; approvers may be `who`.
- `--to` repeated or `--to-live` asks many as one round; `bay talk --round <id>` shows it; unseen names warn.
- `bay talk --backbrief <id> <status>` replies to a delivery or reliability talk; its notice names the command.
- `bay talk --answer <id> <value>` takes the value as an argument; `--value` stays; both together is refused.
- Each talk result says what happened: a dry run sends nothing; a send names who owes the reply, and when.
- `bay status --since` talk events carry the reply; a closed talk reads `closed`; a first read lists recent closes.
- `bay talk --show <id>` reads one talk and every reply, in order; it writes nothing.
- `bay help --json` names the talk contract; `bay status --all` lists open talks newest first, within 24 KiB.
- `bay install` adds `bay hook talk-wait` as an `asyncRewake` Stop hook, so an idle seat wakes when talk arrives.
- A 0.5.x box refuses a talk that carries `round` or `repeats`: update recipients before asking many at once.
- A runner places a new change in line within seconds, even while it checks another change.
- A change that waits for a red main keeps its place, is not claimed again, and lands first once green.
- A batch never carries a change whose paths main's red holds.
- A change that passes places main's red holds still takes a batch: none of the places it passes runs.
- A runner judges main's red reading only the landings whose post results changed since its last judgement.

## 0.5.46

- A head reads main again once it wins its claim, so a long wait leaves no stale plan.
- Once main moves under a head, a change that needs no check waits for that head to land.
- A change released after a fault says why: main moved under the batch, or what the host said.
- A head ahead of its turn (a repair, or a change that needs no check) lands alone.

## 0.5.45

- A red post check is asked about every change since its last pass, so the failing tests run again.

## 0.5.44

- A fix that names a red check's first failure runs ahead of the line, and its landing clears the red.
- A red post check runs again on each new tip of main, so a fix off its paths clears it.

## 0.5.43

- A post check that no worker answers waits an hour on that box, and the next post check runs meanwhile.
- `bay hook talk-wait` prints the talk line a prompt's notice gives: sender, reply time and the answer command.
- A sender's line for an answer shows the answer when it is a short plain word, never text.

## 0.5.42

- A check's tree is made in bay's state directory, never under `.git`, where TypeScript dropped its symlinks (TS2742).
- Stale check scratch is removed whole, read-only adapter copies too, and so are leftovers under `.git/bay/check`.
- A box read path that holds the checks' scratch refuses the check, as one over the repository does.

## 0.5.41

- Under `signing = "approvals"` a talk is sent, acked and answered unsigned, by actor name; no registry is needed.
- A clone fetches the key registry before it judges a talk, so a newly enrolled sender's talk arrives.
- `bay status` talk rows say `signed`: whether a key signed the sender, or the name is a claim.
- `bay status` fetches talks at most once per 30 s, as a session's hook does; inside, it says `not_due`.
- A talk's notice names its sender, when the reply is owed, and the command that answers a discovery talk.
- A talk judged by name, not by key, says so in its notice: `(name not verified)`.
- A session's first prompt tells the talk it accepted, not one prompt later.
- A talk's sender is told each ack, backbrief, answer and close once, on its next prompt.

## 0.5.40

- A box that serves no post check skips post work; each pass reads post records before its visits.

## 0.5.39

- A landing makes no log scan and no place re-check after its own publishing push.

## 0.5.38

- A head judges main red from the last judgement, reading only the landings and notes that moved.

## 0.5.37

- A batch the host refused while main stood still is pushed again as built, not rebuilt.
- A refused push's record names what the host said; a yield names its real cause.

## 0.5.36

- A refresh that conflicts moves the view to main with conflict markers; `bay merge` refuses markers left in.

## 0.5.35

- A post check is asked what changed since it last answered, and skipped when nothing wakes it.
- `bay status` of a merged change says it is on main.
- A runner's waiting visits reuse its last read of main and the queue; a head reads afresh.
- A post check that was not run says why in the runner's journal.

## 0.5.33

- A blob-less runner fetches a change whose files arrive as deltas, so no submitted change is left unread.
- A runner's journal names each change it could not read from the remote, with Git's words.
- Post work runs the check its box ran longest ago first, so no post check starves.

## 0.5.32

- A runner keeps its presence fresh while it runs a post check, so no other runner takes its work.
- A post check keyed by its commit no longer turns batching off; only pre-merge checks decide.
- A newer revision never takes a queue place already released; it joins at its own turn.
- A head left waiting for a worker is taken at once by a runner that serves it.
- A wait for a worker ends once main's policy no longer needs that environment for the change.
- A pass reads every chain its fetch refused in one more fetch, never one fetch each.
- The no-runner session line refreshes a stale record of runners first, so it is never said falsely.
- A head that cannot land refuses before its input providers run: merge first, then main's red.
- Main's red is judged once per tip in a runner, never once for each head.
- A runner's journal names its claim, batch, red, evidence and join steps, and each post check.

## 0.5.31

- A runner's journal line says how many seconds each step of a change took.
- A runner says when a rule keeps every batch off, naming the check keyed by its commit.
- `bay start` adopting a change reads the chain again when a runner moved it, instead of failing.
- A queued change already on main from a push around bay frees its place, so the line moves.

## 0.5.30

- A runner runs the post check that has gone longest unanswered first, so none starves while main moves.
- A failure's sentence keeps paths and git's own words whole, never rewriting them into bay's words.
- A change with a merged revision counts as ended, so runners stop retaking its other revisions.
- bay's sync pushes only change records with a valid change id, never a foreign copy.

## 0.5.29

- A runner runs its one post-merge check every pass again; in 0.5.28 a busy queue skipped them all.
- `bay start` on a change already on main is refused instead of reopening it, and its view is untouched.

## 0.5.28

- `bay update` reads with a GitHub token when one is set, else the release page, and says when to retry.
- A refresh or merge judges a change from the main its folder stands on, not an older recorded one.
- A runner does at most one post-merge check a pass, and none while it holds the queue's head.
- A check's scratch folder is removed however its run ends, and a runner clears folders untouched for six hours.
- Every post check on main's tip runs; before, only the first one in the policy did.
- A runner makes retention cuts after the queue's work, so they never hold up admission.
- `bay status <change>` says that change's own state, never "Done" for a change still in line.
- Status, wake lines and runner logs name a change by its intent, with its id.

## 0.5.25

- A clean view of a landed change is released even when its author committed in it.
- `bay start <change>` with `--after` or `--fixes` is refused, and names how to refresh in place.
- `--paths` refuses a comma-joined path that main does not hold.
- A status read fetches evidence notes in one round trip, not four.

## 0.5.24

- A runner fetches bay's records with their contents, so reading the queue costs no round trip per place.
- A runner that cannot read a change's request retries it later, and the change keeps its place.
- The skill and `bay help` say how to keep merges fast: submit once, fix in place, keep changes small.
- An agent hook reads git config once per directory, not once per call site.

## 0.5.22

- A batch is sized to the recent failure rate, about one member per expected failure, at most `batch.max`.

## 0.5.21

- A batch also skips a member that may not join it, or has ended, leaving it for its own turn.

## 0.5.20

- A batch passes over a member that conflicts and leaves it for its own turn, instead of ending there.

## 0.5.19

- A merging push the host refuses while main stands still is retried, and the change keeps its place.
- No operation of an abandoned or merged change runs, and its queue place is released.

## 0.5.18

- Other runners check the next batches while the head checks its own; each lands on that check in its turn.
- A runner pass ends after five minutes, so a newly submitted change gets its place within minutes.
- A plugin's script runs as committed on main, never from a runner's older checkout.
- `bay status` warns `wake_failing` when every recent wake failed, and names why.
- A batch records why it stopped, in `detail.batch.stopped` and the runner's journal.
- An unknown check result no longer turns batching off.
- The host's takeover window reads the last valid config while main's does not load.
- `VIEW_INCOMPLETE` says to copy back the files `bay start` kept aside.
- A runner's own log records not yet pushed are never fetched over.
- `LANE_LEAK`'s repair no longer says to reset the view; `bay start <change> --from` saves its edits first.

## 0.5.17

- `bay start` never deletes a view's unsaved files; it keeps them aside and names the place.
- Ignored files, such as `.env`, count as unsaved work and are kept too.
- A failed wake of a change's author records why it failed.

## 0.5.16

- A runner takes a queue head nobody holds between its own operations, not at its next pass.

## 0.5.15

- A batch and a prediction pass over a queued change whose pre-check already failed on that base.

## 0.5.14

- A change that fixes a red main runs ahead of the line, and the host takes it.
- A change that no pre-merge check covers merges in the next push, ahead of the line.
- A change on a red main's paths waits and is checked again once main is green.
- A new revision keeps its change's place in line, the head's place too.
- `bay status` describes only your own changes, reads every change in one batch, and lists fewer views.
- A change waiting without a place in line joins it at the start of a runner pass, not its end.
- While main's `.bay/config.toml` does not load, bay uses the last valid one, and each result says so.
- A change whose own `.bay/config.toml` does not load is refused before it waits in line.
- The skill says how to keep the queue moving, and how to read a batch merge and a red main.

## 0.5.13

- A runner releases every queue place whose operation has ended, anywhere in the line, each pass.
- While main's policy is invalid, changes are judged by the last valid one, and each result says so.
- A fix to an invalid policy merges through bay, judged by the last valid policy; its revision must still rise.
- A check whose tree is part of the candidate's is told that part's tree as `candidate.paths_tree`.

## 0.5.12

- A runner that lost a head to another leaves its place; a head that passed is never failed by it.
- A check that observes its reads gets files of its own, never links shared with other trees.
- `bay status` describes at most 20 changes, yours first, and names the rest, so an agent can read it whole.
- The next `bay start` releases a clean view of an ended change at once, not after the retention window.
- A pin (`bay.updateVersion`) is now the oldest version a machine runs; it follows every newer release.
- A machine checks for a new release hourly, and a runner checks too.
- A runner whose pin moves past a new binary moves to it at its next pass.
- A slow heartbeat never stalls copying a check's files.
- A check's tree links each file from one store per repository, so it is written once per machine.
- A runner releases a head whose operation already ended between its own operations, not at its next pass.
- A runner's pass skips changes that only wait far back in the line, so it reaches real work in minutes.
- A queue place a runner cannot release is named in its journal.
- A runner's journal line for a failed operation names its cause.
- bay trusts a second release key, so 0.x releases are signed as they are built.

## 0.5.9

- `bay status` reads each change's newest draft alone, never its whole chain, so long-lived changes stay fast.
- `bay status <change>` scans that change's own view only, never every view on the machine.
- Whether live changes merged is read from main's history once, never once per change.
- Reading a change's drafts stops at its first state again; 0.5.6 read main's whole history per change.

## 0.5.8

- `bay merge --from <branch>` takes a branch made outside bay in and merges it, in one step.
- A change waiting in line is told its place, never "next" from far back.
- A refresh onto a moved main keeps the draft's own message and author.
- `bay abandon --why <text>` keeps the reason in the signed abandon request.
- A runner takes a change waiting to rejoin the queue first in its pass, not last.
- A runner takes over a queue head whose runner stopped, between its own operations.
- A git call whose helper keeps its output open no longer hangs bay.

## 0.5.7

- A runner leaves a queue head it cannot serve to a live runner that can; the head keeps its place.

## 0.5.6

- `bay status` reads the runner logs and every chain once, in batches, so a long queue answers in seconds.
- A command never pushes a stale copy of a change the remote has moved past.
- A push of bay's records that the host refuses for a moment is tried twice more before it is refused.
- The runner writes one line per change it handled to its journal.
- A check request says whether it is the queue head's run or a pre-check, in `turn`.

## 0.5.5

- `bay doctor` counts a check's variables only for the environments this box serves.
- A merge whose change reached the remote from another push meanwhile is queued, never refused.
- `bay install --approver` under `signing = "all"` refuses before it makes any key.
- Under `signing = "approvals"`, an approved fix to the policy or its check scripts runs its own scripts.

## 0.5.4

- `bay start --from` with a branch rebased here is the refusal `BRANCH_DIVERGED`, naming both commits.
- A check with `first = true` runs before the others, and a failure there ends the run before any slow check starts.
- `bay install --approver <name>` sets a person up to approve in one run, and reads it back from the remote.

## 0.5.3

- The runner takes changes waiting for it oldest first, never in change-id order.
- A policy may state `[talk]` (`enabled`, `kinds` and more) ahead of 0.6.0; `bay status --all` names it.
- A queue head that main moved past gives its turn back, so a batch can merge.
- A batch refused because main moved is retried on the moved main, never a fault.
- bay's own record pushes skip the repository's pre-push hook; a push of main still runs it.
- `bay start --from` refuses a local branch with commits the remote's lacks, naming both.
- `bay start <change> --from <ref>` replaces that change's draft, so a rebase needs no new branch name.
- `bay start --from` with no `--paths` declares exactly the files the branch changes.
- Main's commit keeps a `--from` branch's author and messages; an amend of only the message is read.
- `bay status` names a check environment no live runner serves while work is queued.
- A runner's presence beats during one long check, not only between operations.
- A plain `bay status` lists live changes only, refreshed in one fetch; name a change to read any.

## 0.5.2

- `footprint = "observed"`: bay records what a check read, and reuses its result where those bytes are unchanged.
- `[runner] warm = true`: the runner runs observed checks on main's tip, so a change runs only what it reaches.
- A `[[hold]]` may have a `start`, so a window booked ahead, such as a match day, holds only then.
- A target no longer waits on a required check the commit's `when_paths` do not wake.

## 0.5.1

- With `[runner] post = true`, the runner runs post checks itself, once on main's newest tip.
- A runner's presence beats during a long pass, so a busy runner never reads as gone.

## 0.5.0

- Locks come from `.gitattributes` on main: mark a path `lockable`, as Git LFS does. `[locks]` is gone.
- A kind of file leaves Git by `bay-offload` in `.gitattributes`. `[plugin.assets] offload` is gone.
- An edit of `.gitattributes` made outside bay is named, as a policy edit is.

## 0.4.5

- Large files go to the remote's own store: `[plugin.assets]` needs no command.
- An https remote keeps them in parts, through Git's own login for that remote.
- `bay host` keeps them beside the repository; an ssh remote reaches them over Git's ssh.

## 0.4.4

- A push the remote refuses is named with the remote's reason, never as a moved change.
- A policy with `[assets] hold` needs an approval check over `.bay/`: only a person lifts a hold.
- One `bay approve` answers every approval check a change waits on; two no longer collide.

## 0.4.3

- With a key registry, a lock is signed by the agent's key; an unsigned lock holds nothing.
- A failed check ends the run: later checks are named `not_run`, so a cheap lint spares slow tests.
- `[assets] hold` keeps a file's stored bytes from any purge; a store asks `bay assets held <id>`.
- On a pinned machine, `bay install` from another bay version is refused `UPDATE_PINNED` and changes nothing.
- A runner moves its own renamed config keys at start, so it no longer runs as `local`.
- Doctor names each hook a newer bay adds that the project's settings lack, under `behind`.
- The question hook gets a 120 s timeout, so a hung bay never holds an agent for ten minutes.

## 0.4.2

- A push or fetch to a remote with many refs gets three minutes, not the local call's thirty seconds.
- `bay status --all` names why a session waits: a question, a permission prompt or its idle prompt.
- With a key registry, each question an agent asks becomes a talk; it closes when the session goes on.
- A person with an approver key answers an agent's question: `bay talk --answer <id> --value <answer>`.
- With `[agent] question_wait_s` set, a signed answer reaches the question tool as the person's answer.
- Update the host and runner to 0.4.2 before setting `question_wait_s`: an older bay refuses the key.

## 0.4.1

- A plain `git clone` saves and merges; no clone needs `bay install` of its own.
- main is the remote's default branch; a clone follows when that default moves.
- The skill says to save research, plans and reviews a person should read as a short file.
- A runner with a version pin never moves to another version when its binary changes.
- `bay merge` names the files main changed since your change began, and main's commit.
- A file main's `.gitattributes` marks `merge=union` merges both sides' lines; a change cannot mark its own.
- Under any agent product, an agent's own `bay save` acts as its session, so its own lock never holds it.
- A change's refusal is told to the session that holds it while it is live, not every agent.
- `bay status --all` names each session's agent product, and lists the locks held now with their holders.
- A change that would put back what another merged change replaced is refused `UNDOES_MERGED`, naming it.
- `[plugin.assets] offload = ["**/*.pdf"]` keeps a kind of file out of Git, whatever its size.

## 0.4.0

The last renames before the first user; scripts and configs that use the old names need the new ones.

- The key class `executor` is `runner`: `bay enrol runner`, `bay doctor --role runner`.
- Git config `bay.executorKey`, `bay.executorName` and `bay.executorSandbox` are `bay.runnerKey`, `bay.runnerName` and `bay.runnerSandbox`.
- `bay install` moves the old config keys to the new names; `bay doctor` names any left.
- A registry signed with an `executor` file keeps working; the next `bay enrol runner` rewrites it.
- `bay status --fleet` is `bay status --all`; `bay status --heads` is `bay status --branches`.
- `bay host init <path>` is `bay host <path>`.
- `bay hook` is no longer listed in `bay --help`; `bay install` writes it for the agent.
- `WORKSPACE_INCOMPLETE` is `VIEW_INCOMPLETE`.
- `retry_when` takes one of seven values: `by_itself`, `after_wait`, `after_fix`, `after_person`, `after_setup`, `after_new_main`, `never`.
- `bay help --json` lists agent products in `detail.agents`, not `detail.adapters`.
- Every change record is written as `bay.change/1`; records stored as `/2` to `/4` are still read.
- Every result sentence says what happened first, then why, then one step.
- Lock and offline refusals print one clean line.
- A lock is granted only on the newest copy of its file; an older copy is refused `INPUT_CHANGED`.
- A change to a lockable file merges only if it held the lock; otherwise `LOCK_NOT_HELD`.
- `bay save` takes the locks of the lockable files it saves; a released lock keeps its history.
- With `[plugin.assets]` and `over_limit = "offload"`, a new file over `max_file_mib` never enters Git.
- The plugin stores its bytes; `.bay-assets` names them by SHA-256 and size, at save, merge and checkpoint.
- `bay plugin test assets -- <command>` checks a store plugin: put, put again, get, unknown.
- Saved large files come back by hash: in another clone at `bay install`, in views, and read-only in checks.
- `examples/assets/folder-store` keeps large files in any folder, such as a shared drive.
- A save refused after a large file was stored leaves the folder as it was.
- Two changes adding large files never conflict on `.bay-assets`: it merges line by line.
- Main's commit keeps the agent's own commit message from the view, with its `Open:` lines.
- `bay start --paths .` (or `/`) is a view of the whole tree; it takes new files anywhere.
- A large file merges only when its store holds it; otherwise `ASSET_MISSING`.
- A store may purge a file's bytes and keep its line; a clone names it and goes on.
- `[assets] keep` in the policy says how long a store keeps generated files.
- `bay plugin test assets` also checks `exists`, and optional range `get` and `purge`.
- A merge's lock guard counts only the lock's current holder, and only if it named the change.
- A command name in a sentence is said as typed (`bay merge`, never "bay combine").
- Grok, which runs a project's Claude Code hooks, has its shell and file writes judged as Claude Code's.
- A check runs without a file its store purged; one purge never blocks later merges.

## 0.3.8

- A bay host no longer refuses a push when it judges two pushes at once.

## 0.3.7

- `bay save` and `bay start` take what the work is, in a few words; a card id still works.
- Saving again with the same words goes on with the same change.
- Each entry of `bay help --json`'s word list now says what it `means` and which names to `avoid`.
- Plain sentences lead with the effect: "Nothing was added: a check did not pass."
- A refusal without a code says "Nothing was changed:" and why, not "Something went wrong".

## 0.3.6

- `[locks] paths` in `.bay/policy.toml` names files that never merge, such as images or binaries.
- Each such file is edited in one session at a time, across machines.
- The first edit takes its lock on the remote; another machine's edit is refused `PATH_HELD`, naming the holder.
- A lock ends when its session stops, or after the takeover window.
- Offline, an edit of a locked path is refused `REMOTE_UNREACHABLE`.
- A runner never moves to a new bay that lacks its command; it keeps running and says why.

## 0.3.5

Results print the new words everywhere; scripts that read the old field names need the new ones.

- `freshness.trunk` is `freshness.main`; `detail.trunk` and `trunk_*` fields say `main`.
- `landed`, `landing` and `landings` fields say `merged`, `merge` and `merges`; `published` is `is_merged`.
- A change's state `landed` and an operation's `published` print as `merged`.
- `waiting_for` says `runner` and `runner_capacity`; `executors` in the fleet view is `runners`.
- Events `trunk_red`, `trunk_not_linear` and `unattributed_landing` are `main_red`, `main_not_linear` and `outside_merge`.
- The notice `landed_on_your_paths` is `merged_on_your_paths`; the warning `no_live_executor` is `no_live_runner`.
- `bay status --heads` classes main as `main` and merged branches as `merged`; doctor's `trunk-hook` row is `main-hook`.
- A completion profile's dimension `published` is `merged`, in results and in `[profile.<name>] require`.
- Notes, event ids and the hook's notice text say merge, main and runner too.
- The key class keeps its name, `executor`, wherever it is printed, as `bay enrol executor` takes it.
- Records already stored in Git keep their names and are still read.

## 0.3.4

- The README is rewritten for a newcomer: one word per idea, one branch, no agent branches.
- `bay help`, install and refusal texts say merge where they still said land.

## 0.3.3

- `bay enrol` refuses a key that was removed, under any name, before it signs or pushes anything.
- `bay doctor` is red, `REGISTRY_UNREADABLE`, when the key registry breaks a rule, and names the repair.
- `bay enrol --remove` repairs a registry that enrols a removed key again.
- Fixed: on a remote that is not a bay host, 0.3.2 could push a registry no bay command could read.
- The config names the branch bay serves `main = "<branch>"`; `trunk` is an unknown key now.
- Git config `bay.main` replaces `bay.trunk`. A bay host without it guards the branch its `HEAD` names.
- The skill and README say main is the one branch you name, and agents never create branches.
- They show a `dev → staging → production` repository: bay merges into `dev` and promotes along the chain.

## 0.3.2

- `bay enrol --remove <class> <name> --reason rotated|revoked` removes a key, and records why.
- A rotated key's records made before its removal still count; a revoked key's records count nowhere.
- The host refuses a registry version that undoes a removal, and a removed key is never enrolled again.
- A plain sentence names a broken file by its path, such as `.bay/config.toml`, not as bay's records.

## 0.3.1

- Every help text, next step, doctor note and the skill say merge, main, runner, plugin and machine.
- `bay help` shows values you may leave out, as `--wait[=<SECONDS>]`; `help --json` marks them `value_optional`.
- `bay help` names each argument by its placeholder, such as `<PUBLIC_KEY_FILE>`.
- `bay share` and a talk's send push all their refs or none.
- An unchecked merge no longer counts as a check run in `detail.flow`.
- A config may no longer name the bay it needs: `bay = "<version>"` is an unknown key now.
- A config that names another main says to run `bay install --main`.
- A shell command the hook denies names `SHELL_DENIED` and its next step.
- Every recorded agent payload is held to the hook contract: exits, reasons and time.
- `POLICY_INVALID` and the skill say how to repair a broken policy: a merge signed by the registry key.
- The skill says each agent sets `BAY_ACTOR` to its enrolled name under full signing.

## 0.3.0

One name per idea. Old names are removed, not aliased, so update scripts and settings files together.

- `bay land` is `bay merge`; the decision `landed` is `merged`.
- `bay watch` is `bay status --since [<cursor>]`; `--landed` is `--merged`.
- `bay executor` is `bay runner`, and `[executor]` in the config is `[runner]`.
- `bay adapter test` is `bay plugin test`; plugins are configured as `[plugin.<kind>] command, timeout_s`.
- `bay approve --reject` is `bay reject <change>`; `--trunk` is `--main` on `bay install` and `bay host init`.
- Gone: `start --resume`, `land --abandon`, `--observe`, `--intent-revision`, `status --stranded` and `status --heads --prune`.
- `[[freeze]]` is `[[hold]]`; a hold with no `target` holds main.
- Hook moments are renamed, such as `tool.before` and `turn.end`; `bay install` rewrites the entries.
- `bay doctor` names hook entries an older bay wrote, under `old_names`; a tool call under an old name is refused.
- A tool call refused under a wrong hook name says to run `bay install`, not to update bay.
- Reason codes say main and merge: `MAIN_MOVED`, `MAIN_RED`, `MAIN_HELD`, `CHANGE_NOT_MERGED`, `OUTSIDE_MERGE`, `RUNNER_KEY_MISSING`.
- `QUEUED` replaces two queue codes; `TALK_REFUSED` replaces seven talk codes, with `detail.why`.
- `TOOL_BELOW_FLOOR` and `TOOL_ABSENT` name the tool in `detail.tool`: git, bay, claude or codex.
- A lane change's checks end `ok` with the verdicts; it still never merges.
- Results no longer carry `published` or `next`; `receipts` is `evidence`.
- A throughput lever turns evidence reuse on; `evidence_reuse` is needed only for reuse alone.

## 0.2.17

- `bay status --fleet` shows each machine's last `bay doctor` verdict, and `ready` counts the fleet's green and red.
- `bay doctor` publishes this machine's verdict on its presence record, so the fleet view needs no ssh.
- `unattributed` counts the landings that went around bay per writer, under `by_writer`.
- `detail.flow` adds queue wait and check time, p50 and p90, from the records bay keeps.
- A config may name the bay it needs, `bay = "<version>"`; an older bay then says to update.
- `[policy] reuse_unsigned = true` lets unsigned evidence be reused and batched; results still name their trust.
- `bay install` and `bay update` put the skill in every Claude config directory found; doctor checks each one.
- `git config --global --add bay.claudeConfigDirs <dir>` names a config directory bay cannot find itself.
- `bay help` and `bay help --json` say what each command writes, and what it never writes.
- The hook refuses a force push spelled as a short-flag cluster, such as `-fu` or `-vf`, not only `-f`.
- A tool call that reaches `bay hook` under an unknown or wrong name is refused, never let through.
- `bay install` in a clone says when its hook entries still have to land on main.
- Doctor's and `HOOKS_MISSING`'s recovery name landing the settings file; `bay save`'s repair says `bay start <change>`.

## 0.2.16

- `bay help --json` declares the Codex adapter too: its events, timeout, and that its hooks fail open.
- Doctor's `off` hooks row names both agent products, `claude` and `codex`.
- A refused enrolment says "The approver name is a short lower-case word", not "A approver".
- `bay install --machine` says what it writes, and that it never writes hook entries or a project's settings.
- With a tracked `.claude/settings.json`, doctor's hooks recovery names landing the change that commits bay's entries.
- The skill gives the order for rolling bay's hooks out to many machines.

## 0.2.15

- One word list: `bay help --json` exports the words a person never sees, and the word said instead.
- A plain sentence says "main" for the trunk, never "the shared copy"; help text says main too.
- At a terminal, bay shows the plain sentence first and no JSON; a pipe or `--json` gets the document.
- `bay --help` is the same grouped page as `bay help`.
- "view" joins the words a person never sees; it is said as "folder".
- `bay help` shows `bay update --version`; next steps say `bay start <change>`, the one verb.
- A test budgets bay's commands, flags, reason codes and plain words; growth must say what it simplifies.

## 0.2.14

- `bay help --json` declares each agent adapter: its events, which can block, how each fails, and what it cannot see.
- An executor outcome the author must act on wakes them once through `[wake] command`; `land --wait` wakes nothing.
- `bay.wake/1` gains `cause`: `talk` or `outcome`; talk requests keep every field they had.
- `[agent] product = "codex"`: bay reads Codex's hooks as a sensor; they fail open, so main stays the guard.
- `AGENT_ABSENT` and `AGENT_BELOW_FLOOR` name a missing or old agent product other than Claude Code.
- `bay status` names the flow: live changes per actor, landings, cycle time, the oldest change and the approval queue.
- `[limits] max_waiting_approvals` caps how many changes wait for a yes; a change needing one is refused `WIP_LIMIT`.

## 0.2.13

- `bay help` shows every command, subcommand and flag on one page, grouped for people, agents and admins.
- `bay enrol <class> <name> <key.pub>` adds one key to the key registry; no Git plumbing is needed.
- The skill has an agent-led section for setting up bay for a team.
- `bay start <change>` picks up an existing change; `--resume` still works.
- `bay abandon [<change>]` gives a change up; `bay land --abandon` still works.
- `bay prune` deletes landed branches; `bay status` never deletes, and `status --heads --prune` still works.
- `bay status --heads` also names stranded local branches and worktrees whose folder is gone.
- After `bay approve`, `say` names who adds the change next; it no longer says nothing else is needed.
- A plain sentence names a Git path as "bay's records", never as a path that does not exist.
- `bay doctor` no longer calls a repository with no agent hook green; its hooks row reads `off`.
- Doctor is red when a trunk bay lands on also holds landings that went around bay, and counts them.
- `bay status` names `guard.hook`, and `unattributed` counts the landings that came `through_bay`.

## 0.2.12

- A land that loses a race on its change chain reads the chain again; it no longer fails.
- A resubmit while an executor records an attempt is now queued, with one request, never two.

## 0.2.11

- A check marked `waivable = true` can be waived on one candidate by an enrolled approver.
- `bay approve <change> --waive <check> --why <text>` records a signed waiver; a reason is required.
- `bay waiting` lists each waivable failed check with its real verdict and the command that waives it.
- A waiver is never a pass: the landing names it in `coverage_gaps` with the real verdict.
- Targets such as `staging` never count a waiver toward promotion.
- A refused check now shares its evidence, so an approver on another machine reads the real verdict.

## 0.2.10

- Under `signing = "approvals"`, a second machine now lands; it no longer fails with "producer local collides".
- A clone with no `bay.producerName` takes its own, `local-<id>`, and keeps it in its git config.

## 0.2.9

- Every refusal names its next step in `next_step`; `bay help --json` lists each reason's next step.
- `bay status` names the next step of a blocked operation.

## 0.2.8

- Reading a change's chain from the remote never moves local work back; no command forces it.
- Several executors on one queue no longer fail with "the change chain kept moving".
- A local chain head the remote moved apart from is set aside under `refs/bay/kept/`, never lost.
- A process's own chain writes the remote never took are taken back when it finishes.
- After a candidate moves, `bay approve` says the answer still holds while the approved files are unchanged.
- `--wait=SECONDS` watches only while the land waits in the queue for an executor; other results return at once.

## 0.2.7

- An approval now holds while the files it covers are unchanged; unrelated landings no longer ask again.
- A landing names each approval it carried from an earlier candidate under `carried_approvals`.
- When gated files change, `bay status` and the refusal name them under `set_aside`.
- `[[check]] carry = false` asks for an approval on every candidate.
- `allowed` now uses four words: read, refresh, repair, wait.
- `bay start <intent>` after a landing opens the next change; `--new` is no longer needed there.
- `bay land --wait=SECONDS` and `bay undo --wait=SECONDS` watch that long, then return while the run continues.
- `bay land <change>` takes the change positionally; `--change` and `--observe` still work.

## 0.2.6

- Without a key registry, an approval now blocks promotion and status the same way it already blocks landing.
- bay stops with an error when Git cannot find a commit, instead of treating it as not an ancestor.
- Policy reads file names with spaces or non-ASCII characters correctly.
- A hung adapter is killed with every process it started, never leaving children behind.
- `say` repeats a message's first sentence whole or not at all, so it never flips meaning.
- After `bay approve`, with an executor running, bay says the executor's next pass lands it.
- 0.2.5 was never released; its changes below arrive with 0.2.6.

## 0.2.5

- `bay waiting` lists the changes waiting for your approval, with candidate, paths and a diff summary.
- `bay approve <change>` signs and pushes your approval of the exact pending candidate.
- `bay approve --reject --why <text>` records a signed no; the change is blocked, naming you.
- Once a person approves a change, the executor's next pass lands it; nobody runs `bay land` again.
- If main moved after the approval, the change is rebuilt and waits for approval of the new candidate.
- Every result now carries `say`: one plain sentence saying what happened and what to do next.
- A policy `[limits]` table caps file size, files touched and added lines per change.
- A change over a limit is refused `CHANGE_TOO_LARGE` before any check runs.
- Checks can read box directories named with `bay.checkReadPath`, read-only; `bay doctor` lists them.
- `bay executor install` writes a launchd agent or systemd user unit for the executor, and starts nothing.
- Agents hear once when changes are queued and no executor is running.
- The skill tells agents how to work with people who are not developers: save, waiting, approve, undo.
- A replaced evidence record, such as an unsigned copy followed by the signed one, now counts as a change.

## 0.2.4

- `bay save <intent>` lands the edits made in the main checkout as one change.
- After a save lands, the main checkout fast-forwards to the new main when nothing is in the way.
- A refused save leaves the main checkout's files exactly as they were, and names the change if one opened.
- `[policy] signing = "approvals"` signs only approvals: small teams land without agent, executor or producer keys.
- Under approvals-only signing, landings and check evidence run unsigned and results say `trust: "approvals"`.
- Under approvals-only signing, evidence reuse and batching are off, because no producer signs.
- An approval still counts only when an enrolled approver's key signed it.
- `bay doctor` shows the signing mode.
- A dependency that ends `no_effect` is met: its dependent lands, never `DEPENDENCY_ABANDONED`.
- A check reading history with `baseline = "base"` now matches its base record by commit, never by tree.

## 0.2.3

- `bay start --after <change>` lands a change only after the named changes landed on main.
- A dependent change waits queued with `DEPENDENCY_PENDING` and holds no queue place meanwhile.
- A dependency that ends without landing refuses its dependent with `DEPENDENCY_ABANDONED`.
- The dependent's main commit names each dependency in a `Bay-After:` trailer.
- `[executor] parallel_checks = N` runs up to N of a candidate's checks at once; default 1.
- A check may set `materialize = "changed"` to see only the files a change touched, plus its `paths`.
- Such a check's request says `"materialized": "changed"`, and its evidence is keyed by commit.
- `bay status --heads --prune` runs an optional `[heads] on_prune` adapter after each delete, from trunk's copy.
- A failing prune adapter never undoes the prune or stops it; each branch records the adapter's outcome.
- `bay start --from <branch>` takes the remote's tip when it has one, and fails if the remote cannot be listed.
- A `--from` branch touching undeclared paths is refused as `PATHS_UNDECLARED`, naming them.
- bay finds landings that an outside merge pushed off trunk's first-parent line, by ancestry.
- Red judgement, culprits and targets read that landing line; undo finds such a landing by ancestry.
- `bay status` warns `trunk_not_linear` for such merges in the red window; `bay watch` names each new one once.

## 0.2.2

- A check request now names its base commit, the change, its actor and the change's commit messages.
- A check declaring `inputs = ["history"]` reads repository history through a temporary, read-only Git directory.
- History-reading checks are keyed by commit, so their evidence never stands for another commit.
- `bay start --from <branch>` takes in a branch made outside bay; it lands as one checked commit.
- `bay status --heads` lists every remote branch as trunk, target, lane, landed, stale or unique.
- `bay status --heads --prune` archives each landed branch under `refs/bay/archive/heads/`, then deletes it under a lease.
- Only branches shown merged by ancestry or equal patches are pruned, never by Change-Id alone.
- A `[[freeze]]` naming the trunk holds it: only fixes and reverts land until its end.
- A `[hold] command` adapter can hold the trunk; an unreadable answer counts as held.
- Held changes wait queued with `TRUNK_HELD`; `bay status` shows the hold in `detail.hold`.
- A check with `baseline = "base"` fails a change only on failures its base does not share.
- Pre-existing failures land named under `coverage_gaps` as `baseline_failures`, never as a pass.
- After `bay land --abandon`, `bay start <intent> --new` claims the next generation, superseding the abandoned change.
- `bay start --resume` refuses an abandoned change once a newer generation of its intent exists.
- Re-opening a change with plain `bay start` reports `behind`, the trunk commits it missed, with a hint to resume.

## 0.2.1

- A land whose `[executor] command` cannot start or refuses now ends `failed`, and nothing lands it later.
- That failure names the executor command and its reason, never `git`.
- The agent hook now denies a `git push` to any promotion target, in every refspec form.
- A `[[target]]` with `advance = true` is fast-forwarded by the executor to its newest promotable commit.
- A live change's session hears once when another change lands on its declared paths, and should refresh.
- `bay start` refuses `WIP_LIMIT` when an actor already holds `[agent] max_live_changes` live changes.
- Below the box's `bay.minFreeMiB` floor, `bay start` refuses `DISK_LOW`; a check there ends `infra_failure` naming it.
- `bay doctor` names a `gc.log` that blocks automatic garbage collection.

## 0.2.0

Scale
- An executor pass costs the same however many closed changes and finished queue places the repository holds.
- After the retention window, the executor removes finished queue places below the head, always keeping the highest.
- Terminal records and `bay status` show an operation's submit, queue, head, check and publish times.

Red trunk
- `[red] window = N` in `.bay/config.toml` sets how many trunk commits red and unattributed judgements read.
- A post check unanswered in that window shows as `red_pending`, never as clear; it refuses no landing.
- A red post check names its `suspect` range: the last pass, the first failure, and the landings between.
- `[executor] bisect_post = true` bisects a red post check's suspect range, recording each run as post evidence.
- The bisect reruns the suspect once to rule out a flake, in at most log2(n) + 1 runs.
- A red pinned to one landing names it `culprit` with each run's verdict; it owns the red and `TRUNK_RED`.

Promotion
- `[[target]]` in `.bay/config.toml` names promotion targets such as `staging`, with required checks and a soak.
- `[[freeze]]` holds a target until its end; meanwhile only a `Fixes:` or `Reverts:` landing is promoted.
- `bay status` lists each target's tip, drift, lag, checks, freeze and newest promotable commit under `detail.targets`.
- `bay watch` names a target that moves as `target_moved`, or `target_unpromotable` when the commit fails its rule.
- A bay host refuses a push that moves a target to an unpromotable commit, with `PROMOTION_REFUSED`.

Lanes
- `[[lane]]` in `.bay/config.toml` names sandbox lane refs, such as `refs/heads/research/*`.
- `bay start --lane <name>` opens a lane change: its checks run against trunk, and it never lands.
- A lane change's land is refused `LANE_NEVER_LANDS`, carrying its check verdicts; the host hook refuses it too.
- A change whose view reaches a lane's commits off trunk is refused `LANE_LEAK`, naming lane and commits.
- The agent hook denies merge, cherry-pick, checkout and restore from a lane ref in other views.
- `bay status`, the fleet map and `bay watch` name a forge merge of lane work as `lane_leak`.
- A lane change's view is released after the lane's shorter `window_s`.

Approval
- A `[[check]]` with `kind = "approval"` and `when_paths` needs a person's signed yes for those paths.
- A new `approver` key class in the registry signs `approval` records, and nothing else.
- An approver runs `bay evidence record --kind approval` on the exact candidate commit a land names.
- A change on those paths is held with `APPROVAL_PENDING` until an enrolled approver's record arrives.
- `bay status` and the refusal name who can approve and the candidate commit to approve.
- A rejection blocks the change as `CHECK_FAILED`, naming the approver.
- An approval signed by any other key never counts, and the host refuses it.
- Without a key registry, no approval counts, and the refusal says so.
- A change elsewhere lands without an approval; quarantine sets an approval check aside like any check.

Actor proof
- `[agent] require_actor_proof = true` in `.bay/policy.toml` refuses land `ACTOR_UNPROVEN` when actors share an agent key.
- The remedy is a hardware agent key, or one OS account per actor. Off by default.
- `bay doctor`'s key-custody row shows `require_actor_proof`, and whether land is refused on this box.

Overlaps
- `bay start` lists live changes declaring overlapping paths in `detail.overlaps`, with intent, actor and paths.
- Session start names the same overlaps for the view's change; neither refuses.
- A queued change's early merge conflict reaches its session's agent once, with the paths.

Throughput
- `[executor] ahead = N` checks queued entries ahead of their turn, on the bases the entries before them predict.
- An entry whose prediction held lands on that evidence with no new check run; a missed prediction is ignored.
- `footprint = true` on a policy check carries its record to a later candidate whose read set is byte-identical.
- `[executor] footprint_lanes = true` checks a queued entry beside the head when their paths are disjoint.
- Landings stay in queue order; a carried record names the record it was carried from.
- `[executor] batch = { min, max, max_failure_rate }` checks the queue head and entries behind it as one tree.
- A passing batch lands in one push; each member keeps its own commit, `Change-Id` and `Bay-Batch` trailer.
- A failing batch bisects on the same tip, lands its passing prefix, and checks the culprit alone.
- No batch forms while the lane's recent failure rate is above `max_failure_rate`, default 0.3.
- A bay host admits a `Bay-Batch` commit only within a whole batch under a config that sets `batch`.

Flaky checks
- `retry_on_failure = N` in a `[[check]]` reruns a failed check on the same tree, up to N times.
- A failure then a pass is `flaky`: every run stays in evidence, never a plain pass.
- `allow_flaky = true` lets a flaky check land, named in `coverage_gaps` with its runs; otherwise `CHECK_FLAKY`.
- `[[quarantine]]` takes `owner` and `since`; `bay status` lists each with owner, age and overdue.
- `bay status` counts each check's flaky landings over the red window under `detail.flakes`.

Executor presence
- Each executor pass publishes its presence: version, machine, environments, last pass, operation held and queue depth.
- `bay status --fleet` lists `executors`, each with its age and whether it is `stale`.
- `bay status` warns `no_live_executor` when operations are queued and no executor presence is fresh.
- `bay doctor --role executor` shows the executor's own presence and how its last push went.

## 0.1.15

- `bay land --wait` waits for another process's run of its operation and returns its outcome, not an early `ok`.
- `bay help --json` lists every command, flag and reason code, read from the binary itself.
- It includes the JSON Schema of `bay.result/1`, also kept as `schemas/bay.result.schema.json`.
- An executor pass costs the same however many closed changes and finished queue places the repository holds.
- After the retention window, the executor removes finished queue places below the head, always keeping the highest.

## 0.1.14

- `bay watch` never judges red from a registry it cannot read; it says `red_unread` and keeps its cursor.
- `bay watch` says `talks_unread` when it cannot read talks, instead of listing none.

## 0.1.13

- A live summary a blob-less cache cannot read is named in the fleet map, never shown as missing.
- `bay start` fails naming an unreadable live summary, never missing the session that holds the change.
- An unreadable `.bay/policy.toml` shows as `quarantines.unread` in `bay status`, never as no quarantines.
- A view's files hold their blobs' exact bytes, whatever `core.autocrlf` the box sets.

## 0.1.12

Partial clones
- An unreadable `.bay/policy.toml` is an error naming it: land never says POLICY_MISSING, status never reads red as clear.
- The same holds for the committed config, registry key files, executor logs, queue entries, evidence notes and requests.
- A red judgement bay cannot make shows as `red: {"unread": why}` in `bay status` and the fleet map.

Docs
- The README, skill and demo say main and merge; bay's commands keep trunk and land.

## 0.1.11

Talk
- The fleet map lists open talks, and each session counts the talks its actor owes and is owed.
- `bay watch` lists when one of your talks arrives, is answered, turns lost or stale, and closes.
- The fleet map's actors include the senders and recipients of open talks.
- A talk's row in `bay status` names the change a delivery talk is about.

Landing
- `bay status` shows a queued change its merge conflict with trunk before it reaches the head.
- The conflict's paths are in `operation.conflict`; the change keeps its place. It is not pushed to the agent.
- A resubmission racing a background executor on one machine lands once, never panics or leaves an operation running.
- An executor that faults after claiming an operation gives the claim back, so another takes it at once.

Views
- With `[view] warm_history = true`, `bay start` and `--resume` fetch the declared paths' history, and say how much.
- Below Git 2.54 the history warm-up is skipped, and the result names that floor.

Repository
- `bay host init` takes the object format of the repository it runs in, else Git's default.
- `log.showSignature` on a box no longer adds signature lines to what bay reads.

Adapters
- `bay adapter test check|wake|notify -- <command>` runs bay's contract cases against a connector, as bay runs it.
- Each case names what was sent, what came back and why; the command exits 0 only when all pass.
- A late, noisy or environment-dependent answer is named, with what bay would record for it.

Update
- `bay update` installs at once, even while an executor holds an operation; `UPDATE_IN_USE` is gone.
- The daily background check no longer waits for a running executor either.
- Each release is kept under `$XDG_DATA_HOME/bay/versions/`; updates keep the newest three and every running executor's.
- An executor's operation starts child `bay` processes from its own version, ending on the version it began with.
- On Unix, between operations, a looping executor execs its new binary and names the move in `detail.reexec`.

## 0.1.10

Speed
- `bay host init` sets the host to keep a commit-graph with changed-path Bloom filters, refreshed by Git's maintenance.
- `bay install` in a clone keeps its commit-graph fresh on fetch and writes the first one with Bloom filters.
- Evidence reads run two Git processes per tree, however many producers record evidence.

Doctor
- The `store` row reports the commit-graph: disabled, missing, no Bloom filters, or ok, and whether fetches keep it. Advisory.

Status
- `bay watch --since` judges a red trunk from its cursor, reading only new landings and moved evidence.

Partial clones
- On a blob-less cache, a view fetches only its declared paths and hook settings, also on resume.
- With Git 2.45+, Git never fetches a missing object inside bay's reads; bay fetches its files by name.
- A bay file a blob-less cache cannot fetch is an error naming the file, never a silent default.

## 0.1.9

Before you upgrade a bay-hosted trunk's clients, upgrade the host. Older hosts refuse an expired talk's close.

Status
- `bay status` and the fleet map name and count recent trunk merges and pushes that did not land through bay.
- `bay watch`, outside a view, lists an `unattributed_landing` event for each landing outside bay.

Landing
- Racing starts for one intent make one change: a same-name start adopts it, the others get `CHANGE_SUPERSEDED`.
- `bay undo` never rewinds this store's copy of the undone change's chain.

Talk
- A talk read after its `expires` closes as expired: the notice prints `EXPIRED`, and no reply is owed.
- Expiry is judged by the ack's commit time, so a talk read in time still owes its reply.
- `bay status` shows an unread talk past its `expires` as `expired`, never `lost`.
- `bay land` and `bay undo` list open talks about that change in `detail.open_talks`, and never block on them.

## 0.1.8

Speed
- Commands run two to four times faster: bay no longer waits a fixed 20 ms for each Git call.

Doctor
- `key-custody` lists the actors whose sessions run under this account, and how a signature proves who signed.
- Several actors under one account that can read the agent key make `key-custody` degraded, not red.
- A red `sandbox` row names the AppArmor profile fix when the kernel restricts user namespaces.

Views
- `bay start` releases clean views of landed, abandoned or no-effect changes once past the retention window.
- A view with changes, own commits, a lock, a live session, a broken worktree, or your directory is kept.

Evidence
- `bay evidence record` keeps a record whose push failed, and pushes it on the next run.
- It catches up when another clone recorded under the same name first, and reports a divergence.

Talk
- A reviewer's later finding on a change supersedes its open talk there, so the author sees one.

Sandbox
- On macOS, a check's own scratch under `/private/var` is no longer read as a reach outside.

Trunk health
- `bay status --fleet` lists the red checks, and marks each session or change working on red paths.
- `bay watch` lists `trunk_red` when a post check turns trunk red, and `trunk_red_cleared` when it clears.

## 0.1.7

Before you upgrade a bay-hosted trunk's clients, upgrade the host. Older hosts refuse an ack that names its wake.

Trunk health
- Added a red trunk: a failed post-publication check makes its paths red, owned by the landing that broke it.
- A landing on red paths is refused `TRUNK_RED`, naming the owner and the ways out.
- A fix, undo or supersede of the owner always lands. A later pass or a quarantine clears it too.
- `bay status` lists the red checks. `bay evidence record` takes `--environment` to answer a post check.

Talk
- `bay status` lists each open talk you sent or must answer: who owes the reply, ages, and standing.
- A talk with no ack within 24 hours is `lost`, and one past its `follow_up` is `stale`. Both stay listed.
- Added the wake adapter, `[wake] command`. Its answer is recorded on the ack, and the sender sees it.
- A wake adapter that fails or takes over 5 seconds is recorded `uncertain`. It is never called twice.
- Added `bay hook talk-wait`: an idle wait that polls for talks and exits 2 when one arrives.
- A live session's hooks fetch talks at most once every 30 seconds.

Doctor
- Changed `hook-overrides`: another tool's hooks for bay's events are listed, not red. They run beside bay's.
- `hook-overrides` is red only for `disableAllHooks` or `allowManagedHooksOnly`.

## 0.1.6

Before you upgrade a bay-hosted trunk: upgrade its host first. Older bays cannot read the new `no_effect` state.

Landing
- Added `no_effect`: a change whose work is already on trunk publishes nothing. Before, it published an empty commit.
- Changed a lost push reply with trunk then unreadable to `PUBLISH_OUTCOME_UNKNOWN`, never `failed`. The next land reconciles.
- Changed a held ref lock on the remote into a retry. A lock never released ends `PUBLISH_RETRY_EXHAUSTED`.
- Fixed an executor that retried forever while a reftable lock blocked every ref update.
- Fixed a merge Git could not read being reported as `MERGE_CONFLICT` with no paths. It is now a fault.
- Added `freshness` to the results of `start`, `land` and `undo`.
- Added `elapsed_s`, `receipts` and `next` to an asynchronous land, and `elapsed_s` and `next` to status.

Evidence and review
- Added `bay evidence record`, the write path for an outside producer or reviewer.
- Records are signed whole, findings included. A rerun writes nothing, and records over 64 KiB are refused.
- Added `bay.reviewerName` and `bay.reviewerKey`. A review record is signed by the reviewer key only.
- Added reviewer delivery talks: a reviewer tells a landing's author what it found, with no agent key.
- A reviewer talks only about a landing it holds a review record on.
- Added `[[dimension]]` to the policy: a site's own completion dimension, such as `reviewed`.
- A profile may require a site dimension. The landing verdict never reads it.
- A rejection is answered only by a landing that names the change, never by a later pass.
- Changed evidence readers to ignore a record of a schema major they do not know. Executors refuse such a request.

Updates and robustness
- Changed `bay update` to step through the newest release it can verify after a key rollover.
- Every file bay replaces now survives a crash whole.
- Every Git call runs in the C locale, so translated Git messages are read correctly.
- Fixed a check whose shell could not start being reported as reaching outside its sandbox.
- Added doctor rows: the object store and its maintenance, and a hosted trunk on the `files` ref format.
- The doctor `key-custody` row also covers `bay.reviewerKey`.
- `scripts/release.sh publish` tags the commit it built, even if trunk moved since.

Repository
- Added CONTRIBUTING, SECURITY, a code of conduct, issue and pull request templates, and a public AGENTS.md.

## 0.1.5

The first release signed by the hardware release key. Every release before it was signed by the old key.

Checks
- Fixed checks on macOS 27, where every check aborted at start under the 0.1.4 sandbox.
- Added a unit `reason` to check results. A refusal and `bay status` show why each failed unit failed.
- A reason over 2 KB makes the run `infra_failure`. bay never cuts a reason or copies raw check output.

## 0.1.4

Builds for Linux (x86_64 and aarch64, musl) and macOS. Apple silicon is tested; Intel (x86_64) is built but not yet run on an Intel Mac.

Known issue: on macOS, checks fail to start (`CHECK_UNKNOWN`). Use 0.1.3 on Macs, or 0.1.5.

Before you upgrade an executor: checks now run in an allow-list sandbox with no network. A check that reads outside its candidate and adapter now fails as `infra_failure`. List extra files in `[[check]] paths`. Set `network = true` in the base policy for a check that needs the network.

Release keys
- Added a second trusted release key, held in hardware, beside the current one. This release is signed by the current key.
- Changed `bay update` to trust a list of release keys, so a key can roll over. A later release drops the old key.
- Added a doctor `key-custody` row and `KEY_EXPOSED`. It flags a signing key that agent sessions on this account can read.
- Added a `reviewer` key class. A `review` record verifies only against the reviewer file, and a reviewer key never signs a check.
- Changed the registry read to refuse a reviewer name that is also a producer or an agent.

Checks
- Changed the check sandbox to an allow-list. A check sees its candidate, its adapter and system files, never `HOME` or `.git`.
- Changed checks and input providers to run with no network unless `[[check]] network = true` says so at the base.
- Added `stage = "post"` to `[[check]]`. A post-publication check never blocks a landing, and status shows it `pending` until its record arrives.
- Added `when_paths` to `[[check]]`. The check runs only when the candidate's own diff touches a matching path.
- Changed a policy or adapter change to require every check, whatever its `when_paths`. A skipped check is listed under `not_required`.
- Added `producers` to `[[check]]`. A record from a producer the list leaves out does not count.
- Added `bay.checkEnvironment`, the environments a box serves. An operation no box can serve waits with `CHECK_UNAVAILABLE`.
- Added the adapter's `unavailable` answer. It writes no evidence and never counts toward a queue deadline.
- Changed materialization in a blob-less clone to fetch all absent blobs in one batch, not one fetch per file.
- Added `refs/bay/inflight/<op id>`, a local ref that keeps a candidate safe from maintenance until its operation ends. It is never pushed.

Landing and history
- Added `bay start <intent> --fixes <change>`. The landing carries a `Fixes:` trailer, and an unlanded target is `CHANGE_NOT_LANDED`.
- Added `CHANGE_HELD`. A same-name `bay start` waits while another live session holds the change, instead of adopting it.
- Added `EVIDENCE_WITHDRAWN`. A bay-hosted trunk refuses a notes push that drops or changes an earlier record.
- Added `trust` (`unsigned` or `signed`) to the land result, check refusals and `bay status`.
- Added `require_signed = true` to a completion profile. Then a dimension that rests only on unsigned records is `unknown`.

Hooks and sessions
- Added `HOOK_INPUT_INVALID`. The pre-tool hook denies a payload it cannot read.
- Changed the shell deny list to catch denied Git commands inside `bash -c`, `sh -c`, `env`, `xargs`, `sudo` and `exec`.
- Added `SHELL_DENIED` and Agent Hooks verdicts to session rows. A denied command is recorded by its shape, never its text.
- Added `PATH_HELD`. Two sessions in one tree cannot overwrite each other's claimed paths; other views are never refused.
- Changed `bay install` to write a 30-second timeout on the pre-tool hook, so a hung hook denies quickly.
- Changed the installed hook command to exit 0 on a box without bay. Where bay is installed, its deny still blocks.
- Changed views to hold `.claude/settings.json`, so a session started in a view runs bay's hooks.
- Added draft checkpoints at `SessionEnd` and after an idle interval (`[hooks] checkpoint_idle_s`). A killed session loses at most one interval.
- Added a `SessionStart` notice when the tree is behind trunk on its instruction files (`AGENTS.md`, `CLAUDE.md` by default).
- Added a notice, given once, when a talk to the session's actor arrives.
- Added `permission_mode` to session rows and the fleet map. bay's deny still holds under `bypassPermissions`.
- Added `actor_source` to results and session rows, and `[agent] require_actor = true`, which refuses `ACTOR_UNNAMED`.

Status, watch, talk and evidence
- Added `bay status --stranded`: local branches and worktrees whose commits no remote holds. It reads only.
- Added `bay status --lineage [<range>]`: the `Reverts:`, `Supersedes:` and `Fixes:` pairs on a trunk range.
- Added `behind_commits` and `session_age_s` to each session in `bay status --fleet`.
- Added `bay watch --landed`: landings after a cursor, each with its base, actor and time. Commits outside bay are marked.
- Added `bay evidence missing --kind <k> --producer <p>`: trunk commits no record of that kind and producer covers.
- Added `bay talk --to-change <change>`. It reaches the change's lander from bay's record, and refuses an `UNATTRIBUTED_LANDING`.
- Added the `answered` talk close. A delivery talk closes when a fix, revert or supersede of its change lands.

Doctor
- Added `bay doctor --role executor`. It judges the box as an executor and exits 10 when a row is red.
- Added doctor rows `agent-hooks`, `hook-overrides`, `repository`, `environments` and `config`.
- Changed `bay executor run` to refuse with `GIT_BELOW_FLOOR` below Git 2.50.

Configuration
- Changed `.bay/policy.toml` to refuse an unknown key with `POLICY_INVALID`, naming the key, its table and its line.
- Retired `[check] command` in `.bay/config.toml`. The policy names each check's command, and doctor lists the old key as ignored.

## 0.1.3

Builds for Linux (x86_64 and aarch64, musl) and macOS. Apple silicon is tested; Intel (x86_64) is built but not yet run on an Intel Mac.

- Changed where bay reads `.bay/config.toml`: only from the trunk's committed copy, never from a work tree or a change.
- Added `bay install --trunk <name> --remote <name>`, which records where bay finds the trunk on this clone.
- Added `CONFIG_MISSING`: a repository with no config at its trunk is refused, naming where bay looked.
- Added `POLICY_MISSING`: a change never lands without a policy at its base, unless that policy says `unchecked = true`.
- Changed checks to materialize the candidate without a tar of the whole tree, so large repositories check quickly.
- Added `paths` and `materialize_timeout_s` to `[[check]]`; a materialization that runs over is `infra_failure`.
- Added the bay skill under `CLAUDE_CONFIG_DIR` when it is set, and doctor checks it there.
- Changed `bay talk --help` to say agent, not actor.
- Changed `bay update` to take the newest release that has a build for this machine. Releases are no longer split into stable and latest.
- Fixed the bay skill: it now lists watch, talk, status --fleet and land --wait. 0.1.2 had them, but its skill told agents not to run them.
- Removed update channels: `--channel`, `BAY_UPDATE_CHANNEL` and `bay.updateChannel` are no longer read, and doctor names one that is still set.

## 0.1.2

Builds for Linux (x86_64 and aarch64, musl) and macOS. The macOS builds were added on 19 October 2026, from the same commit. Apple silicon is tested; Intel (x86_64) is built but not yet run on an Intel Mac.

- Added `bay status --fleet`: every session on every machine, from signed live summaries, with its change, state and age.
- Added `bay watch [--since <cursor>]`: landings, events and invalidations since a cursor, so a missed notice never hides one.
- Added `bay talk`: a structured ask to another actor, acked by the recipient's own key, with supersede and answers.
- Added named inputs: `bay start --input <kind>:<name>`, and land refuses work whose inputs moved until it is repaired.
- Added the stale-write refusal: the Claude Code hook refuses a write that a stale input covers, from local data only.
- Added the Stop refusal: a session is asked once to checkpoint before it stops with unsaved edits in its view.
- Added hook notices: a refusal or failed check reaches the session once, as one line, within a byte budget.
- Added evidence reuse with `evidence_reuse = "exact-inputs"`: a check on identical inputs is not run again.
- Added runtime evidence and completion profiles, so status never calls a change done while a required part is missing.
- Added `BAY_UPDATE_VERSION` and `BAY_UPDATE_CHANNEL`, which pin one process's updates on a shared login.
- Added a session work record per agent that lists the files each step wrote.
- Changed checks to fail as `infra_failure` on a box with no sandbox, unless the box sets `bay.executorSandbox none`.
- Changed bay to compile for Windows; Windows builds come in a later release.
- Fixed the release script: a new MINOR or MAJOR needs the owner's approval through `BAY_RELEASE_APPROVED`.

## 0.1.1

Builds for Linux (x86_64 and aarch64, musl) and macOS. The macOS builds were added on 19 October 2026, from the same commit. Apple silicon is tested; Intel (x86_64) is built but not yet run on an Intel Mac.

- Added `bay undo <change>`: it lands a new, checked change that reverses one landing; history stays.
- Added check cost: each evidence record keeps the check's seconds, and `bay status` sums them per operation and landing.
- Added `bay update`: it replaces bay with a signed, verified release and never with an unverified download.
- Added a daily background update check from `bay status` and `bay doctor`, off with `BAY_DISABLE_AUTOUPDATE=1`.
- Added box-level update settings in global Git config: `bay.updateVersion`, `bay.updateChannel` and `bay.updateAuto`.
- Added `UPDATE_IN_USE`: an update waits while an executor on the box holds an operation.
- Added `bay install --machine`, which installs only the binary and the bay skill.
- Added the bay skill to `bay install`, and a doctor row that reports a skill that does not match.
- Added `bay status --fleet`, which fails closed until the fleet refs have been fetched.
- Added a `Bay-Session` trailer on landed commits; the actor trailer now carries the bare actor name.
- Added `changed_paths` to the check request, so a check can judge only what a change touched.
- Added `POLICY_INVALID` for a policy bay cannot judge by, and `declared_empty` for a check that selects nothing.
- Added `[[quarantine]]` to set aside a check that is already red on trunk.
- Changed checks to start from a fixed environment, which is part of each check's definition.
- Added `CHECK_UNAVAILABLE`: a queue head with no capable worker waits outside the queue.
- Added `REGISTRY_CHANGED` handling: a revoked key re-signs the same tree and reruns only commit-keyed checks.
- Changed the bay skill to list only the commands this version has.
- Changed `bay doctor` to say "Claude adapter not configured" when the adapter is absent.
- Changed `bay doctor` outside a repository to report the box's own rows instead of an error.
- Changed `.bay/config.toml` loading: an unknown key is an error that names it.
- Changed session start to report the change's state and open refusals from local data only.
- Fixed `bay host init` on Git below 2.54: it refuses with `GIT_BELOW_FLOOR` and creates nothing.
- Fixed a cancel or newer revision that races a landing: the losing operation says it was superseded.
- Fixed a request signed under a registry version that is not on the registry chain: it is refused.
- Changed evidence reading: fields a later version adds are kept and signed over, so newer records still verify.
- Fixed release archives: they carry no extended attributes, so Linux tar unpacks them without warnings.

## 0.1.0-pilot.1

- Added the first build: `bay start`, `land`, `status`, `doctor`, `install`, `share`, `host init` and `executor run`.
- Added signed release assets: one archive per platform, `VERSION`, `SHA256SUMS` and `SHA256SUMS.sig`.
- Added macOS and Linux builds for ARM and Intel.
