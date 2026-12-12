//! G103. Each fact has one definition.
//!
//! A fact defined twice drifts (verbs-and-size ruling § 2), so this test fails when a second
//! definition appears, for a fixed list of facts:
//!
//! - every reason code is declared once, in `src/result.rs`, and no other source file holds a
//!   string literal that is a reason code: a refusal names its code through `Reason`;
//! - every bay ref namespace (`refs/bay/…`, `refs/notes/bay/…`) is spelled in one module,
//!   `src/names.rs`, and every other module builds its names from that module's constants;
//! - every flag `INTERFACES` § 1 documents is in the `--help` of its command.
//!
//! Test-only code is not a definition: an item whose `cfg` holds only in a test build, inline
//! or in a file of its own, may spell a code or a ref name in its fixtures.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use bay::result::Reason;

/// The flags of `INTERFACES` § 1, by command.
const FLAGS: &[(&[&str], &[&str])] = &[
    (&[], &["-C", "--json", "--version", "--help"]),
    (&["start"], &["--paths", "--new", "--fixes"]),
    (&["merge"], &["--wait"]),
    (&["undo"], &["--wait"]),
    (&["status"], &["--all"]),
    (&["update"], &["--version", "--check"]),
    (&["host"], &["--main", "--object-format"]),
    (&["runner", "run"], &["--once", "--interval-s"]),
    (&["share"], &["--remote", "--bundle"]),
];

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Every `.rs` file under `dir`, with its path relative to `src/`.
fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let name = path
                .strip_prefix(src())
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

/// The source of each file without its test-only items (`without_test_items`), and without
/// each file that a test-only `mod name;` declares.
fn production_sources() -> Vec<(String, String)> {
    let mut all = Vec::new();
    sources(&src(), &mut all);
    let mut test_files = Vec::new();
    for (name, text) in &mut all {
        let (kept, declared) = without_test_items(name, text);
        *text = kept;
        test_files.extend(declared);
    }
    all.retain(|(name, _)| !test_files.contains(name));
    all.sort();
    all
}

/// Whether a `#[cfg(…)]` predicate holds only in a test build: `test`, or an `all(…)` with
/// such a part. `not(test)` and `any(test, …)` hold outside a test build too.
fn test_only(predicate: &str) -> bool {
    if predicate == "test" {
        return true;
    }
    let Some(parts) = predicate
        .strip_prefix("all(")
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return false;
    };
    let (mut depth, mut part, mut found) = (0, String::new(), false);
    for c in parts.chars().chain(std::iter::once(',')) {
        match c {
            ',' if depth == 0 => {
                found |= test_only(part.trim());
                part.clear();
            }
            '(' => {
                depth += 1;
                part.push(c);
            }
            ')' => {
                depth -= 1;
                part.push(c);
            }
            _ => part.push(c),
        }
    }
    found
}

/// `text` of the file `name` with each top-level item whose `#[cfg(…)]` is test only made blank
/// lines, so line numbers stay; and the files a test-only `mod name;` declares. An item ends at
/// the `}` that closes its first `{`, or at a `;` outside any bracket before that, counted in
/// code only (`lex`). An item with no end is kept.
fn without_test_items(name: &str, text: &str) -> (String, Vec<String>) {
    let base = match name.rsplit_once('/') {
        Some((dir, "mod.rs")) => format!("{dir}/"),
        None if name == "lib.rs" || name == "main.rs" => String::new(),
        _ => format!("{}/", name.trim_end_matches(".rs")),
    };
    let code = lex(text).1;
    let code: Vec<&str> = code.split_inclusive('\n').collect();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let (mut out, mut declared, mut i) = (String::with_capacity(text.len()), Vec::new(), 0);
    while i < lines.len() {
        let test_cfg = lines[i]
            .trim_end()
            .strip_prefix("#[cfg(")
            .and_then(|rest| rest.strip_suffix(")]"))
            .is_some_and(test_only);
        let mut j = i + 1;
        while j < lines.len() && (lines[j].starts_with("#[") || lines[j].starts_with("//")) {
            j += 1;
        }
        let end = if test_cfg { item_end(&code, j) } else { None };
        let Some(end) = end else {
            out.push_str(lines[i]);
            i += 1;
            continue;
        };
        let item = lines[j].trim_end();
        let unscoped = ["pub(crate) ", "pub "]
            .iter()
            .find_map(|vis| item.strip_prefix(vis))
            .unwrap_or(item);
        if let Some(module) = unscoped
            .strip_prefix("mod ")
            .and_then(|rest| rest.strip_suffix(';'))
        {
            declared.push(format!("{base}{module}.rs"));
            declared.push(format!("{base}{module}/mod.rs"));
        }
        out.push_str(&"\n".repeat(end + 1 - i));
        i = end + 1;
    }
    (out, declared)
}

/// The line on which the item that starts on line `start` of `code` ends: the `}` that closes
/// its first `{`, or a `;` outside any bracket before that.
fn item_end(code: &[&str], start: usize) -> Option<usize> {
    let (mut braces, mut brackets) = (0usize, 0usize);
    for (at, line) in code.iter().enumerate().skip(start) {
        for c in line.chars() {
            match c {
                ';' if braces == 0 && brackets == 0 => return Some(at),
                '(' | '[' => brackets += 1,
                ')' | ']' => brackets = brackets.checked_sub(1)?,
                '{' => braces += 1,
                '}' => {
                    braces = braces.checked_sub(1)?;
                    if braces == 0 {
                        return Some(at);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Whether the `r` at `at` opens a raw string: no identifier goes on before it, but for one
/// `b` or `c` prefix (`br"…"`, `cr#"…"#`).
fn raw_start(chars: &[char], at: usize) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let start = match at.checked_sub(1).map(|before| chars[before]) {
        Some('b' | 'c') => at - 1,
        _ => at,
    };
    start == 0 || !word(chars[start - 1])
}

/// The raw string whose `r` is at `at`: its body, and the index past its closing quote and
/// hashes (the end of `chars` when it is not closed). None when no `"` follows the `r` and
/// its `#`s.
fn raw_string(chars: &[char], at: usize) -> Option<(String, usize)> {
    let mut j = at + 1;
    let mut hashes = 0;
    while chars.get(j) == Some(&'#') {
        hashes += 1;
        j += 1;
    }
    if chars.get(j) != Some(&'"') {
        return None;
    }
    let mut body = String::new();
    j += 1;
    while j < chars.len() {
        if chars[j] == '"' && (1..=hashes).all(|k| chars.get(j + k) == Some(&'#')) {
            return Some((body, j + 1 + hashes));
        }
        body.push(chars[j]);
        j += 1;
    }
    Some((body, j))
}

/// The string literals of Rust source `text`, with their line numbers, outside comments.
fn literals(text: &str) -> Vec<(usize, String)> {
    lex(text).0
}

/// The string literals of Rust source `text`, with their line numbers, outside comments; and
/// `text` with each comment, char literal and string literal made spaces, newlines kept, so what
/// is left is code. Raw strings, byte strings, char literals and lifetimes are told apart;
/// escapes are kept as written.
fn lex(text: &str) -> (Vec<(usize, String)>, String) {
    let chars: Vec<char> = text.chars().collect();
    let mut code = chars.clone();
    let blank = |code: &mut Vec<char>, from: usize, to: usize| {
        for c in code.iter_mut().take(to).skip(from) {
            if *c != '\n' {
                *c = ' ';
            }
        }
    };
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 1);
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\n' => {
                line += 1;
                i += 1;
            }
            '/' if next == Some('/') => {
                let from = i;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                blank(&mut code, from, i);
            }
            '/' if next == Some('*') => {
                let from = i;
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    if chars[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
                i += 2;
                blank(&mut code, from, i);
            }
            '\'' => {
                // A char literal ('x', '\n', '"'); otherwise a lifetime or label.
                let from = i;
                if next == Some('\\') {
                    // Past the backslash and the escaped char, to the closing quote.
                    i += 3;
                    while i < chars.len() && chars[i] != '\'' {
                        i += 1;
                    }
                    i += 1;
                    blank(&mut code, from, i);
                } else if chars.get(i + 2) == Some(&'\'') {
                    i += 3;
                    blank(&mut code, from, i);
                } else {
                    i += 1;
                }
            }
            'r' if (next == Some('"') || next == Some('#')) && raw_start(&chars, i) => {
                let Some((body, end)) = raw_string(&chars, i) else {
                    i += 1;
                    continue;
                };
                out.push((line, body));
                line += chars[i..end].iter().filter(|&&c| c == '\n').count();
                blank(&mut code, i, end);
                i = end;
            }
            '"' => {
                let start_line = line;
                let mut body = String::new();
                let mut j = i + 1;
                while j < chars.len() && chars[j] != '"' {
                    if chars[j] == '\\' {
                        body.push(chars[j]);
                        j += 1;
                    }
                    if chars[j] == '\n' {
                        line += 1;
                    }
                    body.push(chars[j]);
                    j += 1;
                }
                out.push((start_line, body));
                blank(&mut code, i, j + 1);
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    (out, code.into_iter().collect())
}

#[test]
fn the_lexer_finds_literals_and_skips_comments_chars_and_lifetimes() {
    let text = "// \"IN_COMMENT\"\nfn a<'b>(x: &'b str) -> char { let _ = r#\"RAW\"#; let _ = br#\"BY\"TE\"#; let _ = '\"'; let _ = \"PLAIN\\\"Q\"; '\\'' }\n/* \"BLOCK\" */ const C: &str = \"LAST\";\n";
    let found: Vec<String> = literals(text).into_iter().map(|(_, text)| text).collect();
    assert_eq!(found, ["RAW", "BY\"TE", "PLAIN\\\"Q", "LAST"]);
    let code = lex(text).1;
    assert!(code.contains("fn a<'b>(x: &'b str)") && code.contains("const C: &str ="));
    assert!(
        ["IN_COMMENT", "RAW", "BY", "TE", "PLAIN", "BLOCK", "LAST"]
            .iter()
            .all(|word| !code.contains(word))
    );
    assert_eq!(code.len(), text.len());
}

#[test]
fn production_code_leaves_out_test_only_items_and_the_files_they_declare() {
    let text = "\
fn kept() -> &'static str {
    \"refs/bay/kept\"
}

#[cfg(all(test, unix))]
mod inline {
    const A: &str = \"refs/bay/inline\";
}

#[cfg(not(test))]
fn not_test() {}

#[cfg(any(test, unix))]
fn any_test() {}

#[cfg(all(unix, all(test, target_os = \"linux\")))]
#[allow(dead_code)]
fn nested() {
    let _ = \"refs/bay/nested\";
}

#[cfg(test)]
fn one_line() { let _ = \"refs/bay/one\"; }

#[cfg(test)]
mod file;

#[cfg(test)]
mod tests {
    const B: &str = \"refs/bay/tests\";
}

fn after() -> &'static str {
    \"refs/bay/after\"
}
";
    let (kept, files) = without_test_items("check.rs", text);
    let line_of = |needle: &str| text.lines().position(|line| line.contains(needle)).unwrap() + 1;
    assert_eq!(
        literals(&kept),
        vec![
            (line_of("refs/bay/kept"), "refs/bay/kept".to_string()),
            (line_of("refs/bay/after"), "refs/bay/after".to_string()),
        ]
    );
    assert!(kept.contains("fn not_test") && kept.contains("fn any_test"));
    assert_eq!(kept.lines().count(), text.lines().count());
    assert_eq!(files, ["check/file.rs", "check/file/mod.rs"]);
    assert_eq!(
        without_test_items("lib.rs", "#[cfg(test)]\nmod t;\n").1,
        ["t.rs", "t/mod.rs"]
    );
    assert_eq!(
        without_test_items("run/mod.rs", "#[cfg(test)]\nmod t;\n").1,
        ["run/t.rs", "run/t/mod.rs"]
    );
}

#[test]
fn every_reason_code_is_declared_once_in_result_rs() {
    let sources = production_sources();
    let codes: Vec<&str> = Reason::ALL.iter().map(|reason| reason.code()).collect();
    let (_, result_rs) = sources
        .iter()
        .find(|(name, _)| name == "result.rs")
        .unwrap();
    let declared = literals(result_rs);
    for code in &codes {
        let count = declared.iter().filter(|(_, text)| text == code).count();
        assert_eq!(
            count, 1,
            "{code} is declared {count} times in src/result.rs"
        );
    }
    let mut second = Vec::new();
    for (name, text) in &sources {
        if name == "result.rs" {
            continue;
        }
        for (line, literal) in literals(text) {
            if codes.contains(&literal.as_str()) {
                second.push(format!(
                    "src/{name}:{line}: \"{literal}\" (name it as Reason::…code())"
                ));
            }
        }
    }
    assert!(
        second.is_empty(),
        "a reason code defined outside src/result.rs:\n{}",
        second.join("\n")
    );
}

#[test]
fn every_bay_ref_namespace_is_spelled_in_names_rs() {
    let mut second = Vec::new();
    let mut in_names = 0;
    for (name, text) in production_sources() {
        for (line, literal) in literals(&text) {
            if literal.contains("refs/bay/") || literal.contains("refs/notes/bay/") {
                if name == "names.rs" {
                    in_names += 1;
                } else {
                    second.push(format!("src/{name}:{line}: \"{literal}\""));
                }
            }
        }
    }
    assert!(in_names > 0, "src/names.rs spells no bay ref namespace");
    assert!(
        second.is_empty(),
        "a bay ref namespace spelled outside src/names.rs (use its constants):\n{}",
        second.join("\n")
    );
}

#[test]
fn every_flag_interfaces_1_documents_is_in_help() {
    let mut missing = Vec::new();
    for (command, flags) in FLAGS {
        let output = Command::cargo_bin("bay")
            .unwrap()
            .args(*command)
            .arg("--help")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "bay {command:?} --help: {output:?}"
        );
        let help = String::from_utf8(output.stdout).unwrap();
        for flag in *flags {
            let shown = help
                .split(|c: char| c.is_whitespace() || c == ',' || c == '=' || c == '[')
                .any(|word| word == *flag);
            if !shown {
                missing.push(format!("bay {} {flag}", command.join(" ")));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "flags INTERFACES § 1 documents that --help does not show:\n{}",
        missing.join("\n")
    );
}
