//! `bay` with no command answers with the few commands to begin with.
//!
//! It printed a usage error with every command on one line, hidden ones too, and nothing of
//! where a person new to bay begins.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/main.rs` `page_asked`: answer `None` for no words (clap's list comes back).
//! - `src/guide.rs` `first_page`: name a command bay does not have.

use crate::support;

use support::TestBox;

#[test]
fn bay_alone_names_the_first_commands_and_stays_an_error() {
    // GIVEN a computer with bay
    let test_box = TestBox::new();

    // WHEN bay runs with no command, in this folder and for another one
    for args in [&[][..], &["-C", "."][..]] {
        let out = test_box.bay(test_box.path()).args(args).output().unwrap();
        let page = String::from_utf8(out.stderr).unwrap();

        // THEN it is a usage error, on stderr alone
        assert_eq!(out.status.code(), Some(2), "{page}");
        assert!(out.stdout.is_empty(), "{page}");

        // AND the page is short, and each command it names is one bay has
        assert!(page.lines().count() <= 20, "{page}");
        let named: Vec<&str> = page
            .lines()
            .filter_map(|line| line.strip_prefix("  bay "))
            .filter_map(|rest| rest.split_whitespace().next())
            .collect();
        assert_eq!(named, ["start", "merge", "status", "install", "doctor"]);
        for command in named {
            let help = test_box
                .bay(test_box.path())
                .args([command, "--help"])
                .output()
                .unwrap();
            assert!(help.status.success(), "{command}");
        }
        assert!(page.contains("bay help"), "{page}");
        assert!(page.contains("getbay.io/docs/quickstart"), "{page}");
    }
}

#[test]
fn a_program_that_names_no_command_still_reads_a_usage_error() {
    // GIVEN a program, which asks for the result document
    let test_box = TestBox::new();

    // WHEN it names no command
    let out = test_box
        .bay(test_box.path())
        .arg("--json")
        .output()
        .unwrap();

    // THEN it is a usage error and not a page for people
    assert_eq!(out.status.code(), Some(2));
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(said.contains("requires a subcommand"), "{said}");
}
