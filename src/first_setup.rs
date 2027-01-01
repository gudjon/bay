//! `bay setup` (G1347): one command takes a project to its first checked change.
//!
//! It reads the project's own files to find the command that runs its tests, and shows that
//! command and the files it would add. With `--yes` it runs the check once on the last commit, in the
//! sandbox every check runs in, and writes the files only when that run passed. It never
//! overwrites a bay file, commits or pushes: the person does that, with the line it prints.
//!
//! A project with two test commands, or none, is asked for one (`--check`); nothing is guessed. A
//! check has no network of its own. When the project's lockfile names packages from outside, the
//! check fetches them, so its entry says `network = true` and the plan says so before the yes.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::adapter::{self, Tried};
use crate::git::Git;
use crate::result::{BayResult, Decision};

/// The check program: the file of `examples/first-check`, so the two cannot differ.
const CHECK_PY: &str = include_str!("../examples/first-check/check.py");
const CHECK_PATH: &str = ".bay/check.py";
const CONFIG_PATH: &str = ".bay/config.toml";
/// The directories a check's tools are read from before a tool's own directory is added.
const TOOL_DIRS: [&str; 3] = ["/usr/local/bin", "/usr/bin", "/bin"];
/// What joins two steps of one check command (`check.py` splits it there).
const THEN: &str = " && ";

/// What the command line asks for.
#[derive(Default)]
pub struct Ask {
    /// The test command, when the person names it.
    pub check: Option<String>,
    /// Let the check use the network.
    pub network: bool,
    /// Run the check and write the files.
    pub yes: bool,
    /// `claude` or `codex`: whose hooks to turn on.
    pub agent: Option<String>,
}

/// `bay setup`.
#[must_use]
pub fn setup(dir: &Path, ask: &Ask) -> BayResult {
    run(dir, ask).unwrap_or_else(BayResult::failed)
}

/// The check bay would add.
struct Plan {
    /// The steps, joined by [`THEN`].
    command: String,
    network: bool,
    /// The search path the check gets.
    path: Vec<String>,
    agent: &'static str,
}

fn run(dir: &Path, ask: &Ask) -> Result<BayResult, String> {
    let git = Git::new(dir);
    let info = git
        .repo_info()
        .map_err(|_| "This folder is not in a Git project. Run git init, commit your files, then run this again.")?;
    if info.bare {
        return Err("This is a bare repository. Run bay setup in a checkout of it.".to_owned());
    }
    let root = PathBuf::from(&info.toplevel);
    let git = Git::new(&root);
    let head = git
        .run(&["rev-parse", "--short", "--verify", "HEAD"])
        .map_err(|_| "This project has no commit yet. Commit your files, then run this again.")?;
    let kept: Vec<&str> = [CONFIG_PATH, crate::policy::POLICY_PATH, CHECK_PATH]
        .into_iter()
        .filter(|path| root.join(path).symlink_metadata().is_ok())
        .collect();
    if !kept.is_empty() {
        let mut result = BayResult::ok(json!({"setup": "kept", "kept": kept}));
        result.human = Some(format!(
            "This project already has {}. bay setup changed nothing.\nRun bay doctor to see what is still missing.",
            kept.join(", ")
        ));
        return Ok(result);
    }
    let plan = plan(&root, ask)?;
    let files = files(&plan);
    let lists = crate::shared_lists::find(&git);
    if !ask.yes {
        return Ok(naming(planned(&git, &plan, &files, ask), &lists));
    }
    let tried = adapter::try_on(&root, &files)?;
    if !tried.passed {
        return Ok(not_passed(&plan, &tried, &head));
    }
    write_all(&root, &files)?;
    let mut detail = json!({"setup": "ready", "check": plan.command, "network": plan.network,
        "ran_on": head, "seconds": tried.seconds,
        "wrote": files.iter().map(|(path, _)| path).collect::<Vec<_>>()});
    // The files are the point; the machine's part can be run again, so its failure is said, not
    // fatal.
    let installed = crate::install::install_with(&root, false, &crate::install::Trunk::default());
    let on_machine = installed.decision == Decision::Ok;
    if !on_machine {
        detail["install"] = json!(installed.detail);
    } else if plan.agent == "codex"
        && let Some(home) = crate::platform::home()
    {
        // Main holds no config yet, so install did not know that this project is one of Codex.
        crate::install::codex_guide(Path::new(&home), true, &mut detail);
    }
    let hooks = crate::install::hooks_for(&git, &root, plan.agent == "codex")?;
    let remote = git.run(&["remote"]).is_ok_and(|out| !out.trim().is_empty());
    let mut next = vec![format!("git add {} {hooks}", files_named(&files))];
    next.push("git commit -m \"Set up bay\"".to_owned());
    if !remote {
        next.push("git remote add origin <the address of an empty repository>".to_owned());
    }
    let main = main_of(&git, info.branch.as_deref());
    next.push(format!("git push -u origin HEAD:{main}"));
    if !on_machine || !remote {
        next.push("bay install".to_owned());
    }
    next.push("bay start \"<your first change>\" --paths <the paths it edits>".to_owned());
    detail["wrote"]
        .as_array_mut()
        .expect("a list")
        .push(json!(hooks));
    detail["next"] = json!(next);
    if plan.agent == "codex" {
        detail["trust_note"] = json!(crate::agent_settings::CODEX_TRUST_NOTE);
    }
    let mut result = BayResult::ok(detail);
    result.human = Some(
        format!(
            "The check passed on your last commit ({head}) in {} s: {}\nbay wrote {} {hooks}.\n\nNow run:\n  {}",
            tried.seconds,
            plan.command,
            files_named(&files),
            next.join("\n  ")
        ) + &trust(plan.agent),
    );
    Ok(naming(result, &lists))
}

/// `result` with the lists everybody adds to (G1391), when there are any.
fn naming(mut result: BayResult, lists: &[String]) -> BayResult {
    if lists.is_empty() {
        return result;
    }
    if let Some(detail) = &mut result.detail {
        detail["shared_lists"] = lists
            .iter()
            .map(|path| json!({"path": path, "gitattributes": crate::shared_lists::mark(path)}))
            .collect();
    }
    if let Some(human) = &mut result.human {
        human.push_str(&crate::shared_lists::advice(lists));
    }
    result
}

fn files_named(files: &[(String, String)]) -> String {
    let names: Vec<&str> = files.iter().map(|(path, _)| path.as_str()).collect();
    names.join(" ")
}

/// Main's name: what install wrote, else the branch the person is on.
fn main_of(git: &Git, branch: Option<&str>) -> String {
    git.run(&["config", "--local", "--get", crate::repo::TRUNK_KEY])
        .ok()
        .filter(|name| !name.is_empty())
        .or_else(|| branch.map(str::to_owned))
        .unwrap_or_else(|| "main".to_owned())
}

fn planned(git: &Git, plan: &Plan, files: &[(String, String)], ask: &Ask) -> BayResult {
    let mut again = "bay setup --yes".to_owned();
    if let Some(check) = &ask.check {
        again = format!("bay setup --check \"{check}\" --yes");
    }
    if ask.network {
        again.push_str(" --network");
    }
    if ask.agent.is_some() {
        again.push_str(" --agent ");
        again.push_str(plan.agent);
    }
    let network = if plan.network {
        "\nIt downloads the packages your lockfile names, so it may use the network."
    } else {
        ""
    };
    // G1429: each file it writes in the project is in the plan, the hooks' too, and the install
    // it makes for this user is named.
    let hooks = crate::install::hooks_path(plan.agent == "codex");
    let mut writes: Vec<&str> = files.iter().map(|(path, _)| path.as_str()).collect();
    writes.push(hooks);
    let guides: Vec<String> = crate::platform::home().map_or_else(Vec::new, |home| {
        crate::skill::config_dirs(Path::new(&home), git)
            .into_iter()
            .chain(crate::skill::codex_dir(
                Path::new(&home),
                plan.agent == "codex",
            ))
            .map(|dir| dir.join("skills").join("bay").display().to_string())
            .collect()
    });
    let agents_told = if guides.is_empty() {
        String::new()
    } else {
        format!(
            "\nIt also installs bay for you, as `bay install` does: the program in ~/.local/bin and its guide for your agent in {}.",
            guides.join(" ")
        )
    };
    let mut result = BayResult::ok(json!({"setup": "planned", "check": plan.command,
        "network": plan.network, "agent": plan.agent, "path": plan.path,
        "would_write": writes, "guides": guides, "next": again}));
    result.human = Some(
        format!(
            "bay would check each change with: {}{network}\nIt would add {} and {hooks}, which turns on bay's hooks for {}.{agents_told}\nNothing is written yet.\n\nTo run the check once and write the files: {again}\nFor another test command: bay setup --check \"<command>\"",
            plan.command,
            files_named(files),
            plan.agent
        ) + &trust(plan.agent),
    );
    result
}

fn not_passed(plan: &Plan, tried: &Tried, head: &str) -> BayResult {
    let mut result = BayResult::new(Decision::Failed).with_detail(json!({"setup": "check_failed",
        "check": plan.command, "network": plan.network, "ran_on": head, "why": tried.why,
        "output": tried.output}));
    let network = if plan.network {
        ""
    } else {
        "\nIt had no network. If it must download packages, add --network."
    };
    result.human = Some(format!(
        "The check did not pass on your last commit ({head}), so bay wrote nothing: {}\n{}\n\n{}\n\nA check sees only the files Git holds, in a clean folder, and each file is read-only.{network}\nFix it, or name another command: bay setup --check \"<command>\" --yes",
        plan.command, tried.why, tried.output
    ));
    result
}

/// Whether this computer has Claude Code: on `PATH`, as the caller, or used before by this user (an
/// editor's or the desktop app's own copy is not on `PATH`).
fn has_claude_code() -> bool {
    crate::platform::on_path("claude")
        || std::env::var_os("CLAUDECODE").is_some()
        || crate::platform::home()
            .is_some_and(|home| Path::new(&home).join(".claude").join("projects").is_dir())
}

/// What a person who uses `agent` does before its hooks run (G1233), for the end of a text.
fn trust(agent: &str) -> String {
    if agent == "codex" {
        format!("\n\n{}", crate::agent_settings::CODEX_TRUST_NOTE)
    } else {
        String::new()
    }
}

/// Reads the plan from the project's files and the command line.
fn plan(root: &Path, ask: &Ask) -> Result<Plan, String> {
    // G1430: a project with neither agent's folder gets the one agent this computer has.
    let codex = ask.agent.as_deref().map_or_else(
        || match (root.join(".codex").is_dir(), root.join(".claude").is_dir()) {
            (_, true) => false,
            (true, false) => true,
            (false, false) => crate::platform::on_path("codex") && !has_claude_code(),
        },
        |named| named == "codex",
    );
    let agent = if codex { "codex" } else { "claude" };
    let test = if let Some(check) = &ask.check {
        let check = check.split_whitespace().collect::<Vec<_>>().join(" ");
        if check.is_empty() {
            return Err(
                "Name the command that runs your tests: bay setup --check \"<command>\"".to_owned(),
            );
        }
        if check.contains(['"', '\'', '|', ';', '>', '<', '$', '`', '*']) {
            return Err(format!(
                "bay runs a check without a shell, so it cannot run: {check}\nPut that line in a script in the project, and name the script."
            ));
        }
        check
    } else {
        let found = found(root);
        match found.as_slice() {
            [only] => only.clone(),
            [] => {
                return Err("bay found no test command in this project. Name one: bay setup --check \"<command>\"".to_owned());
            }
            several => {
                return Err(format!(
                    "bay found more than one test command:\n  {}\nName the one that must pass: bay setup --check \"{}\"",
                    several.join("\n  "),
                    several[0]
                ));
            }
        }
    };
    let (fetch, fetches) = packages(root, &test);
    let mut path: Vec<String> = TOOL_DIRS.iter().map(|dir| (*dir).to_owned()).collect();
    for step in test.split(THEN) {
        if let Some(own) = tool_dir(root, step)?
            && !path.contains(&own)
        {
            path.insert(0, own);
        }
    }
    let command = fetch.map_or_else(|| test.clone(), |fetch| format!("{fetch}{THEN}{test}"));
    Ok(Plan {
        command,
        network: fetches || ask.network,
        path,
        agent,
    })
}

/// Each test command the project's own files name.
fn found(root: &Path) -> Vec<String> {
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap_or_default();
    let mut found = Vec::new();
    // A Makefile that names a test target is the project's own word for "the tests".
    if ["Makefile", "makefile", "GNUmakefile"]
        .iter()
        .any(|name| read(name).lines().any(|line| line.starts_with("test:")))
    {
        found.push("make test".to_owned());
        return found;
    }
    let package: serde_json::Value =
        serde_json::from_str(&read("package.json")).unwrap_or_default();
    // npm writes a test script that only fails into each new package.json.
    if package["scripts"]["test"]
        .as_str()
        .is_some_and(|script| !script.contains("no test specified"))
    {
        found.push(format!("{} run test", node_manager(root)));
    }
    if root.join("Cargo.toml").is_file() {
        found.push("cargo test".to_owned());
    }
    if root.join("go.mod").is_file() {
        found.push("go test ./...".to_owned());
    }
    let project = read("pyproject.toml");
    if root.join("pytest.ini").is_file() || project.contains("pytest") {
        found.push(if root.join("uv.lock").is_file() {
            "uv run --frozen pytest".to_owned()
        } else {
            "python3 -m pytest".to_owned()
        });
    } else if python_tests(root) {
        found.push("python3 -m unittest".to_owned());
    }
    found
}

/// Whether `python3 -m unittest` would find a test: a `test*.py` at the top, or in a package
/// named `test` or `tests`.
fn python_tests(root: &Path) -> bool {
    let holds = |dir: &Path| {
        std::fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("test")
                    && Path::new(name.as_ref())
                        .extension()
                        .is_some_and(|kind| kind == "py")
            })
        })
    };
    holds(root)
        || ["test", "tests"]
            .iter()
            .any(|dir| root.join(dir).join("__init__.py").is_file() && holds(&root.join(dir)))
}

fn node_manager(root: &Path) -> &'static str {
    let has = |name: &str| root.join(name).is_file();
    if has("pnpm-lock.yaml") {
        "pnpm"
    } else if has("yarn.lock") {
        "yarn"
    } else if has("bun.lock") || has("bun.lockb") {
        "bun"
    } else {
        "npm"
    }
}

/// The step that fetches the packages `test` needs, and whether the check needs the network: read
/// from the lockfile, never guessed.
fn packages(root: &Path, test: &str) -> (Option<String>, bool) {
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap_or_default();
    let has = |name: &str| root.join(name).is_file();
    match test.split_whitespace().next().unwrap_or_default() {
        "npm" | "npx" | "node" if read("package-lock.json").contains("\"node_modules/") => {
            (Some("npm ci".to_owned()), true)
        }
        // A library often keeps no lockfile, and its tests still need its packages.
        "npm" if !has("package-lock.json") && names_packages(&read("package.json")) => {
            (Some("npm install --no-package-lock".to_owned()), true)
        }
        "pnpm" if has("pnpm-lock.yaml") => {
            (Some("pnpm install --frozen-lockfile".to_owned()), true)
        }
        "yarn" if has("yarn.lock") => (Some("yarn install --frozen-lockfile".to_owned()), true),
        "bun" if has("bun.lock") || has("bun.lockb") => {
            (Some("bun install --frozen-lockfile".to_owned()), true)
        }
        // Cargo and Go fetch as they build. A library's Cargo.lock is often left out of Git.
        "cargo" => (
            None,
            !has("Cargo.lock") || read("Cargo.lock").contains("source = \"registry+"),
        ),
        "go" => (None, has("go.sum")),
        "uv" => (None, has("uv.lock")),
        _ => (None, false),
    }
}

/// Whether a `package.json` names a package to install.
fn names_packages(package: &str) -> bool {
    let package: serde_json::Value = serde_json::from_str(package).unwrap_or_default();
    ["dependencies", "devDependencies"].iter().any(|kind| {
        package[*kind]
            .as_object()
            .is_some_and(|named| !named.is_empty())
    })
}

/// The directory of a step's program when it is outside [`TOOL_DIRS`]; `None` for one of the
/// project's own files. A program this machine lacks is said now, not as a failed check.
fn tool_dir(root: &Path, step: &str) -> Result<Option<String>, String> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    tool_dir_of(root, step, &TOOL_DIRS.map(Path::new), &dirs)
}

/// [`tool_dir`] on a machine whose system directories are `system` and whose `PATH` is `dirs`.
fn tool_dir_of(
    root: &Path,
    step: &str,
    system: &[&Path],
    dirs: &[PathBuf],
) -> Result<Option<String>, String> {
    let program = step.split_whitespace().next().unwrap_or_default();
    if program.contains('/') {
        return if root.join(program).is_file() {
            Ok(None)
        } else {
            Err(format!(
                "This project has no file {program}. Name the command that runs your tests: bay setup --check \"<command>\""
            ))
        };
    }
    let held = |dir: &Path| dir.join(program).is_file();
    let of_system = system.iter().copied().find(|dir| held(dir));
    let dir = of_system
        .or_else(|| {
            dirs.iter()
                .map(PathBuf::as_path)
                .find(|dir| dir.is_absolute() && held(dir))
        })
        .ok_or_else(|| format!("{program} is not on this computer's PATH. Install it, or name another command: bay setup --check \"<command>\""))?;
    // rustup's `cargo` is a stand-in that reads the person's home, which a check does not have.
    // Its toolchain's own directory holds the real one. A Linux package puts it in `/usr/bin`.
    if dir.join("rustup").is_file()
        && let Ok(real) = std::process::Command::new(dir.join("rustup"))
            .args(["which", program])
            .current_dir(root)
            .output()
        && real.status.success()
        && let Some(own) = Path::new(String::from_utf8_lossy(&real.stdout).trim()).parent()
        && own.is_absolute()
    {
        return Ok(Some(own.display().to_string()));
    }
    Ok(of_system.is_none().then(|| dir.display().to_string()))
}

/// The files bay adds, as (path, text).
fn files(plan: &Plan) -> Vec<(String, String)> {
    let quoted = |value: &serde_json::Value| value.to_string();
    let network = if plan.network {
        "network = true                  # it downloads the packages the lockfile names\n"
    } else {
        ""
    };
    let policy = format!(
        "# What must pass before a change reaches main. bay reads this file from main.\nrevision = 1                    # an integer; every policy change raises it\n\n[[check]]\nid = \"tests\"\nenvironment = \"{}\"\ncommand = {}\nadapter = [\"{CHECK_PATH}\"]     # every file that decides a pass, run from the base\nexpected_minimum = 1            # the least units the check must report\ntimeout_s = {}\npath = {}\n{network}",
        environment(),
        quoted(&json!(format!("{CHECK_PATH} {}", plan.command))),
        adapter::TRY_TIMEOUT_S,
        quoted(&json!(plan.path)),
    );
    let config = format!("[agent]\nproduct = \"{}\"\n", plan.agent);
    vec![
        (CONFIG_PATH.to_owned(), config),
        (crate::policy::POLICY_PATH.to_owned(), policy),
        (CHECK_PATH.to_owned(), CHECK_PY.to_owned()),
    ]
}

/// This machine's check environment, as the examples write one.
fn environment() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Writes each file, and refuses one that appeared since the plan was made.
fn write_all(root: &Path, files: &[(String, String)]) -> Result<(), String> {
    for (path, text) in files {
        let file = root.join(path);
        let said = |error: std::io::Error| {
            format!("{path}: {error}. Remove what bay setup wrote in .bay, then run it again.")
        };
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(said)?;
        }
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        if path == CHECK_PATH {
            use std::os::unix::fs::OpenOptionsExt as _;
            open.mode(0o755);
        }
        std::io::Write::write_all(&mut open.open(&file).map_err(said)?, text.as_bytes())
            .map_err(said)?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The guard to mutate: the `rustup` test in `tool_dir_of`, for `/usr/bin` too.
    #[test]
    fn a_rustup_of_the_system_still_gives_its_toolchains_own_directory() {
        // GIVEN a system directory where `cargo` is rustup's stand-in, beside a common program
        let at = tempfile::tempdir().unwrap();
        let system = at.path().join("usr-bin");
        std::fs::create_dir(&system).unwrap();
        let rustup = "#!/bin/sh\n[ \"$2\" = cargo ] && echo /toolchain/bin/cargo\n";
        for (name, text) in [("rustup", rustup), ("cargo", ""), ("npm", "")] {
            crate::platform::write_program(&system.join(name), text);
        }
        let dir = |step: &str| tool_dir_of(at.path(), step, &[&system], &[]).unwrap();

        // THEN cargo runs from its toolchain, and the common program needs no directory
        assert_eq!(dir("cargo test").as_deref(), Some("/toolchain/bin"));
        assert_eq!(dir("npm test"), None);
    }
}
