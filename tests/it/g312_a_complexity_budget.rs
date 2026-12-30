//! G312: bay grows only on purpose: a complexity budget.
//!
//! bay's passion is to feel simple while it is powerful underneath, and simplicity erodes one
//! reasonable addition at a time. So the surface a person or an agent must learn is counted
//! here from the contract, `bay help --json`: the commands and the flags that are not hidden
//! (an alias kept for old callers is hidden, and not counted), the reason codes, and the words
//! of the one word list. A change that adds to any of them fails this test until the same commit
//! raises the budget below, with one line on the step it takes away from someone (`AGENTS.md`:
//! "a new command or flag must take a step away from someone, not add one"). A change that
//! removes surface lowers the budget the same way, so the budget never hides slack.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/main.rs`: add a flag to a command (one flag more).
//! - `src/result.rs`: a new row in the reason table (one reason more).

use crate::support;

use std::collections::BTreeSet;

use serde_json::Value;
use support::TestBox;

/// The budget. Raise a number only in the commit that adds the surface, and add its line.
///
/// - 0.2.15: the counts bay had when the budget began.
/// - G317, one reason (`BAY_BELOW_FLOOR`), folded into `TOOL_BELOW_FLOOR` in 0.3.0; G317 itself
///   is removed in 0.3.1 (decision: no project floor), with no count of its own left.
/// - 0.3.0, one name per idea (G325): `watch` is `status --since` (one read command), and
///   `approve --reject` is `reject` (the person's two words); `start --resume`, `land
///   --abandon`, `status --stranded` and `status --heads --prune` are gone, each covered by the
///   command that already did it. Fifteen reasons fold into four (a queue's turn, a tool below
///   its floor, an absent tool, a refused talk), and a lane change's checks end `ok`, so its
///   refusal is gone.
/// - 0.3.2, two flags (`enrol --remove`, `--reason`): removing a key was a hand-built, registry
///   signed Git commit; now it is one command that records why.
/// - 0.4.0, two commands fewer: `host init` is `host` (one word for the one step), and the
///   agent hook `bay hook`, which `bay install` writes and no one types, is hidden from `--help`.
/// - 0.4.3, two commands (`assets`, `assets held`): each store walked main's history
///   and judged the hold globs itself before a purge; now bay answers in one place.
/// - 0.5.4, one flag (`install --approver`): a person who approves set
///   up two keys, three config lines and two enrolments by hand, seven steps a non-technical
///   person got wrong; now it is one run that reads its result back from the remote.
/// - 0.5.8, one flag (`merge --from`, seen 2026-10-26): a branch made outside bay
///   (ten dependency-bot PRs) took `start --from`, then copying its change id into `merge`; now
///   it is one command, so no PR has to be merged around bay.
/// - 0.5.8, one flag (`abandon --why`, seen 2026-10-26): an audit of abandoned work
///   asked each seat why it gave a change up; now the reason is in the signed request.
/// - 0.6.0, one flag (`talk --show`, T6): a talk and its replies were read with `git show` and
///   `git log -p` on its ref, which every notice had to spell out; now it is one bay command.
/// - 0.6.0, three flags (`talk --to`, `--to-live`, `--round`, U4): a census of 40 seats was 40
///   talks and a sub-agent merging 40 prose replies; now it is one round and one table.
/// - 0.6.0, five flags (`talk --backbrief`, and its optional `--outcome`, `--first-step`,
///   `--unclear`, `--reason`, A6): a delivery or reliability talk had no reply command at all,
///   so its recipient answered outside bay; now it is `bay talk --backbrief <id> <status>`, and
///   the four optional fields have defaults.
/// - 0.6.1, one flag (`save --paths`, B3): a seat in its own worktree landed one folder by
///   starting a change, copying the edits into its view and merging; now it is one command.
/// - 0.6.1, one flag (`start --adopt`, B4): a seat that took another seat's view over wrote in it
///   unnoticed, under the other seat's change; now the take-over is one named step that the
///   result records.
/// - 0.6.3, one command (`queue`): a person or a third-party tool read the line from `bay
///   status` and the queue refs by hand; now it is one `bay.queue/1` document.
/// - 0.6.12, one command and one flag (`runner drain`, `--cancel`, G589): a restart to bring a
///   runner new settings ended it by signal inside the check it ran; now one command asks it to
///   stop between operations, and `--cancel` takes the ask back.
/// - 0.6.21, one flag (`status --deadline`, G619): at a high load a status read waited for its
///   sweep of the remote (about 34 s), and every seat's `bay status` timed out by its caller; now
///   it answers by its deadline from the store and names how old that is.
/// - 0.6.29, one flag (`start --dry-run`, G662): to learn whether a check would hold some paths,
///   an agent opened a change or read the policy by hand; now it asks, and nothing is written.
/// - 0.6.88, two flags (`queue --deadline`, `doctor --deadline`, G756): a panel showing a busy
///   person their line and their machine's health waited 23 s and 15 s for these two reads; now
///   `--deadline 0` answers at once from this machine, as `status --deadline` already did.
/// - 0.7.0, one command and two flags (`host serve`, its `--once`, `host --upstream`): a fleet
///   far from its hosted remote sent every push and read of bay's refs there, about 2.7 s a push;
///   now `bay host <path> --upstream <url>` makes an origin near it, `bay host serve` keeps the
///   two current, and `--once` runs one pass whose result a check reads.
/// - 0.7.32, two flags (`merge --expedite <why>`, `undo --expedite <why>`): a hotfix
///   on a green main waited behind the whole line (repairs go first only on a red main, and a
///   hold stops every other change); now it runs next, alone, logged with its reason, inside a
///   daily budget. One flag takes the reason, so an expedite with no reason cannot be asked.
/// - 0.7.39, one flag (`status --green-tip`, G926): a promotion to staging picked a tip of main
///   by hand, and could pick one whose post checks were red or still running; now one read names
///   the newest tip with every post check green.
/// - 0.7.62, three flags (`runner run --check`, its `--tip`, G982; `runner drain --hold`, G980):
///   to move a post check to a new runner, its owners waited for the election to give that runner
///   a tip; now one command runs the check there once. A drained runner that its service started
///   again took work 15 s later; now `--hold` keeps it stopped until `--cancel`.
/// - 0.7.63, one command and one flag (`follow`, `follow --stop`, G985): a session that ran
///   for days in its worktree read old instruction files and old code, and its seat moved the
///   worktree by hand or started over in a fresh one; now the worktree moves to main at each
///   session's start, whenever that loses nothing.
/// - 0.7.67, one command and two flags (`look`, `look --paths`, `look --end`, G986): a grade
///   or a review of one commit opened a change for a tree it never edited, and held a slot of the
///   live-change limit while it read; now one command writes that commit's tree read-only,
///   shared on the machine, with no change, and `--end` removes it.
/// - 0.7.85, two flags (`save --commit`, its `--no-wait`, G1070): a producer that makes its
///   edits as commits, with no checkout to save from, opened a change, copied each commit into
///   its view and merged it; now one command lands the commit with no view, and `--no-wait`
///   answers once it is in line.
/// - 0.7.102, two flags (`talk --option`, its `--multi-select`, G1130): a question asked with
///   no question tool held no choices, so the person read them in the text and typed an answer
///   back; now the talk holds the same choices the question tool shows.
/// - 0.7.106, one flag (`abandon --adopt`, G1142): giving up a change whose actor was gone took
///   `start <change> --adopt`, which made a view, then `abandon`; now one command takes the
///   change over and gives it up, and makes no view.
/// - 0.7.115, one flag (`status --checks`, G1164): learning which checks refuse changes, and
///   how often, took reading every runner's event log by hand; now one read counts each check's
///   refusals over a month, its flaky ones apart, and names its newest.
/// - 0.7.117, one command and one flag (`host takeover`, its `--accept-loss`, G1166): a fleet
///   whose origin's machine was down landed nothing until it came back; now its peer origin
///   takes over, and `--accept-loss` takes over from a copy too old to hold every landing.
/// - 0.7.118, one flag (`merge --message`, G1168): an agent committed its edits in its view to
///   say what it did, naming an identity a permission check refuses, and amended bay's
///   `checkpoint` after a refresh, so a person typed each commit; now the merge takes the words.
/// - 0.7.137, one command (`host handover`, G1204): moving main to the peer origin took a
///   takeover only once its holder stopped answering, so a person stopped the holder's machine;
///   now the holder hands main over while both answer.
/// - 0.7.139, one flag (`status --otlp`, G1218): a fleet that wanted bay's flow of work in its
///   metrics store read bay.result/1 with a script of its own; now one flag prints the flow as
///   OTLP JSON a collector takes.
/// - 0.7.139, one flag (`start --part`, G1229): a second seat on a card another seat's live
///   change worked on was refused, so it waited for the merge or named no card; now it opens a
///   change of its own on the card.
/// - 0.7.153, four commands (`objects`, `objects join`, `leave`, `prune`, G1255): each clone
///   of one project on a machine held its own copy of every object, so a machine with seven
///   clones held seven copies; now they borrow from one store, and its prune keeps what each needs.
/// - 0.7.163, one flag (`undo --message`, G1276): a site that undoes a merge for a person could
///   not say in main's commit who asked or why; now the undo takes the words, as a merge does.
/// - 0.7.169, one flag (`status --waits`, G1290): a team that wanted to be faster timed each
///   step with scripts of its own; now one read ranks the waits from submit to running.
/// - 0.7.171, one command and three flags (`pause --for`, `--why`, `--over`, G1300): an open
///   change showed only its age, so a team asked each agent what held it; now the agent says it
///   once, and the time it waited is summed by what it waited for.
/// - 0.7.171, one flag (`status --stuck`, G1298): an agent that keeps a group of agents working
///   put four reads together to find what stood still; now one read says it, with its exit code.
/// - 0.7.175, one flag (`talk --no-reply`, G1316): an agent that only tells another something
///   made that agent write an answer to close the talk, or held one of its 20 open talks to it;
///   now the read closes it.
/// - 0.7.175, one flag (`talk --first-time`, G1320): a talk to a mistyped name was sent and read
///   by nobody; now bay refuses it with the nearest names, and this flag sends to a new name.
/// - 0.7.175, one flag (`talk --pass`, G1319): an agent asked for another's work answered "ask X",
///   and the asker sent it again; now it hands the talk on, and the asker hears the reply.
/// - 0.7.177, one flag (`talk --waiting`, G1332): a tool that watches over agents asked each
///   one's mail as that agent, which marked it read; now one read lists what waits, and marks none.
/// - 0.7.181, one command and four flags (`setup`, its `--check`, `--network`, `--yes`, `--agent`,
///   G1347): a newcomer copied three files by hand, edited a command in two places and tried the
///   check on a sample; now one command finds the tests, runs them once and writes the files.
/// - 0.7.182, one flag (`talk --no-wait`, G1361): a program that sends urgent talks to many agents
///   stood still up to 90 s for each one that was away; now it sends and goes on.
/// - 0.7.183, one flag (`status --actor`, G1350): a panel read an agent's work by running bay under
///   that agent's name, which could take its talks; now it looks under its own name.
const COMMANDS: usize = 41;
const FLAGS: usize = 132;
/// - 0.3.3, one reason (`REGISTRY_UNREADABLE`): a registry no version rule allows made every
///   command fail with a raw error; doctor now names it and the repair.
/// - 0.4.0, one reason (`LOCK_NOT_HELD`): an edit of a file that never merges,
///   made around its lock, reached the merge and lost someone's work there; it is refused first.
/// - 0.4.0, one reason (`ASSET_MISSING`): a merge could name bytes no store held,
///   and every later clone and check found the file gone; it is refused first.
/// - 0.4.1, one reason (`UNDOES_MERGED`): a change written from an older copy of a
///   file merged cleanly and took another agent's merged work off main; it is refused first.
/// - 0.5.4, one reason (`BRANCH_DIVERGED`, the 0.5.3 acceptance finding): a `--from` branch
///   rebased here came back as a bare failure with no next step; now it is a refusal that names
///   both commits and says which `--from` takes which.
/// - 0.6.1, one reason (`VIEW_NOT_YOURS`, B4): a second seat committed in another seat's view and
///   the work went to merge under the other seat's change, found only later; it is refused first.
/// - 0.6.40, one reason fewer (`MAIN_RED`, G677): a change on a red main runs the red check before
///   its merge instead of waiting, so the wait and its reason are gone.
/// - 0.6.119, one reason (`PRODUCER_SHARED`, G807): a runner started under a live runner's
///   producer name ran each check it took, up to 16 minutes, before its evidence collided; it is
///   refused at start, naming the other runner.
/// - 0.7.8, one reason (`BOX_BUSY`): an operator who saw runners start checks on a
///   machine already at load1 30 stopped them by hand; now the machine sets its limits once, and
///   its runner waits below them and says why.
/// - 0.7.32, one reason (`EXPEDITE_REFUSED`): an expedite bay cannot grant leaves the
///   change in line as a plain arrival, and the agent must know it did not go first.
/// - 0.7.72, one reason (`CHECK_READ_PATH_REFUSED`, G1002): a runner whose read path covered the
///   checks' scratch failed every check in 0 s for 98 minutes while doctor read green; now doctor
///   is red and status names the overlap.
/// - 0.7.73, one reason (`UPSTREAM_BEHIND`, G1003): an origin that no longer waits on its hosted
///   remote for main can leave it behind, or find another writer's commit there; doctor is red
///   and names which.
/// - 0.7.79, one reason (`PATH_NOT_WRITABLE`, G1058): any actor could change any path, and a
///   path that only some may change asked a person through an approval check, after its checks
///   ran; now a policy's `[[access]]` rule refuses that edit first, and names who may make it.
/// - 0.7.117, three reasons (`ORIGIN_NOT_HOLDER`, `PEER_ANSWERS`, `PEER_COPY_STALE`, G1166): a
///   fleet whose origin's machine was down landed nothing until it was back; now a peer origin
///   copies it and takes over, a push to the one that does not hold main goes to the one that
///   does, and a takeover that could lose work says so first.
/// - 0.7.125, one reason (`CHANGE_ABANDONED`, G1177): a start after its own abandon took the
///   abandoned edits back with no word, and the next merge landed them; now the start stops and
///   names both ways on: take the work up, or start fresh.
/// - 0.7.153, one reason (`BORROWER_UNREADABLE`, G1255): a prune in a shared object store that
///   cannot read a clone that borrows from it would delete objects that clone needs; it deletes
///   nothing, and names the clone.
/// - 0.7.171, one reason (`WORK_STOPPED`, G1298): what `status --stuck` exits 10 with, so a
///   timer acts only when something stands still.
/// - 0.7.175, one reason (`TALK_UNREAD`, G1317): an urgent talk to an agent whose session had
///   ended read as sent, and its sender waited for nothing; now the send says nobody read it.
/// - 0.7.187, one reason (`COMMAND_INVALID`, G1371): a mistyped flag under `--json` left stdout
///   empty, so an agent had to find the cause in another stream; now the result names it.
/// - 0.7.218, one reason (`CLOUD_REFUSED`, G1411): an agent in a hosted session pushed, fetched
///   and read an answer with a page of Git commands; now `bay merge` does it, and says plainly
///   what such a session cannot do.
const REASONS: usize = 77;
const WORDS: usize = 7;

/// The commands of the contract that are not hidden, nor under a hidden command.
fn commands(contract: &Value) -> Vec<&Value> {
    let all = contract["detail"]["commands"].as_array().unwrap();
    let hidden: Vec<&str> = all
        .iter()
        .filter(|command| command["hidden"] == true)
        .filter_map(|command| command["command"].as_str())
        .collect();
    all.iter()
        .filter(|command| {
            let path = command["command"].as_str().unwrap_or_default();
            let top = path.split(' ').next().unwrap_or_default();
            command["hidden"] != true && !hidden.contains(&top)
        })
        .collect()
}

#[test]
fn the_surface_a_person_or_an_agent_learns_stays_within_its_budget() {
    let test_box = TestBox::new();
    // `bay_ok` adds `--json`: this is `bay help --json`.
    let contract = test_box.bay_ok(test_box.path(), &["help"]);
    let shown = commands(&contract);
    // A flag is counted once per command that takes it; clap's own --help and --version are not.
    let flags: BTreeSet<String> = shown
        .iter()
        .flat_map(|command| {
            let path = command["command"].as_str().unwrap_or_default().to_owned();
            command["args"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|arg| arg["hidden"] != true && arg["positional"] != true)
                .filter(|arg| {
                    !(matches!(arg["name"].as_str(), Some("help" | "version"))
                        && arg["takes_value"] != true)
                })
                .map(move |arg| format!("{path} {}", arg["name"].as_str().unwrap_or_default()))
        })
        .collect();
    let reasons = contract["detail"]["reasons"].as_array().unwrap().len();
    let words = contract["detail"]["words"].as_array().unwrap().len();
    let counted = (shown.len(), flags.len(), reasons, words);
    assert_eq!(
        counted,
        (COMMANDS, FLAGS, REASONS, WORDS),
        "bay's surface changed (commands, flags, reasons, words). If that is on purpose, set the \
         budget in tests/it/g312_a_complexity_budget.rs in this same commit, with one line on the \
         step it takes away from someone."
    );
}
