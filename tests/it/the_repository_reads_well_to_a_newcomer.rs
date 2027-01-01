//! A person who opens this repository for the first time finds a short README whose links open,
//! examples that work as they stand, and no citation of a document they cannot read.
//!
//! Guards to mutate: a link in `README.md` to a file that is not there; `examples/first-check`
//! with a check that reports no unit; a comment that cites a private document; the demo's check
//! with an adapter that reads the request by a pattern (seen 2027-01-01: no change merged in it).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::{TestBox, result_json};

/// The README's most lines: it says what bay is and how to start, and links to the docs for the
/// rest, whose one home they are.
const README_LINES: usize = 320;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Every text file under `dir`, folders first.
fn files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, found);
        } else if path
            .extension()
            .and_then(|kind| kind.to_str())
            .is_some_and(|kind| ["rs", "md", "py", "sh", "toml", "yml"].contains(&kind))
        {
            found.push(path);
        }
    }
}

/// GIVEN the pages a newcomer reads first
/// WHEN each relative link in them is followed
/// THEN its file is there, and the README is short enough to read in one sitting.
#[test]
fn the_first_pages_are_short_and_their_links_open() {
    let readme = read(&root().join("README.md"));
    let lines = readme.lines().count();
    assert!(
        lines <= README_LINES,
        "README.md has {lines} lines, over {README_LINES}: explain it in the docs and link there"
    );
    let mut missing = Vec::new();
    for page in [
        "README.md",
        "CONTRIBUTING.md",
        "SECURITY.md",
        "AGENTS.md",
        "examples/README.md",
    ] {
        let page = root().join(page);
        for link in read(&page).split("](").skip(1) {
            let link = link.split([')', ' ']).next().unwrap_or_default();
            let file = link.split('#').next().unwrap_or_default();
            if file.is_empty() || file.contains(':') {
                continue;
            }
            if !page.parent().unwrap().join(file).exists() {
                missing.push(format!("{}: {link}", page.display()));
            }
        }
    }
    assert!(missing.is_empty(), "links to nothing: {missing:#?}");
}

/// GIVEN the tracked source, tests, examples and pages
/// WHEN they are read for the names of documents that are not in this repository
/// THEN none is cited: a comment says the reason itself.
#[test]
fn nothing_cites_a_document_a_reader_cannot_open() {
    // Written in parts, so this file does not find itself.
    let private = [
        ["BACK", "LOG "],
        ["ROAD", "MAP"],
        ["kick", "start"],
        ["rul", "ing R"],
        ["wner rul", "ing"],
        ["owner's rul", "ing"],
        ["fleet fin", "ding"],
        ["rulings-", "open"],
        ["`plans", "/"],
    ]
    .map(|parts| parts.concat());
    let mut found = Vec::new();
    for dir in [
        "src", "tests", "examples", "tools", "scripts", "docs", "skills",
    ] {
        files(&root().join(dir), &mut found);
    }
    for page in ["README.md", "CONTRIBUTING.md", "AGENTS.md", "SECURITY.md"] {
        found.push(root().join(page));
    }
    let mut cited = Vec::new();
    for path in found {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for (at, line) in text.lines().enumerate() {
            // A section sign with no name before it is a section of nothing here.
            let section =
                line.contains('\u{a7}') && !["RFC", "HOOKS"].iter().any(|to| line.contains(to));
            if section || private.iter().any(|name| line.contains(name.as_str())) {
                cited.push(format!("{}:{}: {}", path.display(), at + 1, line.trim()));
            }
        }
    }
    assert!(cited.is_empty(), "{cited:#?}");
}

/// The commands the README's step `step` prints, as a newcomer pastes them.
fn printed(step: &str) -> String {
    let readme = read(&root().join("README.md"));
    let at = readme.find(&format!("**{step}. ")).expect("the step");
    let block = readme[at..].split("```sh\n").nth(1).expect("its commands");
    block.split("```").next().unwrap_or_default().to_owned()
}

/// GIVEN a pushed repository with one Python test
/// WHEN the commands of the README's steps 2 and 3 run as they are printed, and a first change merges
/// THEN each command passes, and main holds the hooks and the change.
#[test]
fn the_quick_start_runs_as_printed_and_merges_a_change() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    // The commands are printed for Claude Code; the host of this test may hold only Codex (G1430).
    test_box.fake_claude(Some("2.1.302"));
    // Every test repository gets a bay config; a newcomer's project has none.
    std::fs::remove_dir_all(repo.join(".bay")).unwrap();
    std::fs::write(
        repo.join("test_first.py"),
        "import unittest\n\nclass First(unittest.TestCase):\n    def test_it(self):\n        \
         self.assertTrue(True)\n",
    )
    .unwrap();
    test_box.git_ok(&repo, &["add", "test_first.py"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "A test"]);
    test_box.git_ok(&repo, &["push", "-q", "origin", "HEAD:main"]);
    let git = test_box.git(&repo);
    let bay = Path::new(env!("CARGO_BIN_EXE_bay")).parent().unwrap();
    let mut shell = std::process::Command::new("/bin/sh");
    shell.current_dir(&repo).env_clear();
    let mut path = vec![bay.to_path_buf()];
    for (name, value) in git.get_envs() {
        let Some(value) = value else { continue };
        if name == "PATH" {
            path.extend(std::env::split_paths(value));
        } else {
            shell.env(name, value);
        }
    }
    let ran = shell
        .env("PATH", std::env::join_paths(path).unwrap())
        .args(["-e", "-c", &(printed("2") + &printed("3"))])
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
    let main = test_box.git_ok(&repo, &["ls-tree", "-r", "--name-only", "origin/main"]);
    assert!(main.contains(".claude/settings.json"), "{main}");

    let started = test_box.bay_ok(&repo, &["start", "fix the login page", "--paths", "src/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::create_dir_all(view.join("src")).unwrap();
    std::fs::write(view.join("src/login.txt"), "fixed\n").unwrap();
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait=60"]));
    assert_eq!(
        (code, &merged["decision"]),
        (0, &"merged".into()),
        "{merged}"
    );
}

/// GIVEN the repository the README's demo builds, and its two agents, each with a service on port 8080
/// WHEN the first merges, then the second, and the second moves its service and merges again
/// THEN the second is refused once, for the port both use, and main holds both changes.
#[test]
fn the_demo_plays_as_the_readme_shows_it() {
    let test_box = TestBox::new();
    let demo = test_box.path().join("demo");
    let bay = Path::new(env!("CARGO_BIN_EXE_bay")).parent().unwrap();
    let git = test_box.git(test_box.path());
    let mut setup = std::process::Command::new("/bin/sh");
    setup.current_dir(test_box.path()).env_clear();
    let mut path = vec![bay.to_path_buf()];
    for (name, value) in git.get_envs() {
        let Some(value) = value else { continue };
        if name == "PATH" {
            path.extend(std::env::split_paths(value));
        } else {
            setup.env(name, value);
        }
    }
    let ran = setup
        .env("PATH", std::env::join_paths(path).unwrap())
        .arg(root().join(".github/demo/setup-two-agents.sh"))
        .arg(&demo)
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let app = demo.join("app");
    let view = |card: &str, service: &str| {
        let started = test_box.bay_ok(&app, &["start", card, "--paths", "services"]);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        std::fs::write(view.join("services").join(service), "port = 8080\n").unwrap();
        view
    };
    let (a, b) = (view("CARD-1", "web.conf"), view("CARD-2", "api.conf"));
    let merge = |view: &Path| result_json(test_box.bay(view).args(["merge", "--wait=60"])).1;

    assert_eq!(merge(&a)["decision"], "merged");
    let refused = merge(&b);
    assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");
    let said = refused["say"].as_str().unwrap();
    assert!(said.contains("port 8080 is used twice"), "{said}");
    std::fs::write(b.join("services/api.conf"), "port = 8081\n").unwrap();
    let merged = merge(&b);
    assert_eq!(merged["decision"], "merged", "{merged}");
}
