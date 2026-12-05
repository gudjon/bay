//! S9 part A (BACKLOG 451): whether a change to a file touches only comments no tool reads.
//!
//! [`same_logic`] is true only when the comment-blind forms of the two sides are equal. The form
//! drops each comment no tool reads: a line comment keeps its newline, and a block comment leaves
//! one space, so `a/**/b` never reads as `ab`. In code, never inside a string, it cuts the spaces
//! at the end of a line, makes each run of inner spaces one space and removes a line that holds
//! only spaces. It keeps every byte of a string, and the indent of a Python line (Python reads it).
//! Rust and TOML read no indent.
//!
//! A wrong "comment only" lets a logic change pass with no person, and a wrong "logic" only asks a
//! person once more. So each doubt reads as logic: an extension outside the table, bytes that are
//! not UTF-8 or hold a NUL, a construct the lexer does not model, a string or comment still open at
//! the end, and a comment a tool reads (rustdoc, a Python directive, a shebang, a coding line). v1
//! models Rust, Python and TOML.

use std::collections::BTreeSet;
use std::ops::Range;

use crate::git::Git;

/// The languages the lexer models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Python,
    Toml,
}

impl Lang {
    /// The language of `path` by its extension, or `None` for a file the lexer does not model.
    #[must_use]
    pub fn of(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next().unwrap_or(path);
        match name.rsplit_once('.')?.1 {
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            "toml" => Some(Self::Toml),
            _ => None,
        }
    }
}

/// What one span of a file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Code: compared after the space rules.
    Code,
    /// A string, or a comment a tool reads: compared byte for byte.
    Kept,
    /// A line comment no tool reads: dropped; the newline after it is code.
    Line,
    /// A block comment no tool reads: one space.
    Block,
}

/// Words that make a Python comment one a tool reads, in lower case.
const PYTHON_DIRECTIVES: [&str; 12] = [
    "type:", "noqa", "pragma", "pylint:", "fmt:", "isort:", "ruff:", "mypy:", "pyright:", "nosec",
    "pyre-", "pytype:",
];

/// True only when `old` and `new`, the two sides of one regular file at `path` with one mode,
/// differ only in comments no tool reads and in spaces outside strings. The caller judges an add, a
/// delete, a rename, a mode change, a symlink and a gitlink: each is logic.
#[must_use]
pub fn same_logic(path: &str, old: &[u8], new: &[u8]) -> bool {
    let Some(lang) = Lang::of(path) else {
        return false;
    };
    match (blind(lang, old), blind(lang, new)) {
        (Some(old), Some(new)) => old == new,
        _ => false,
    }
}

/// The most covered files [`comment_only`] reads; each file past it reads as logic.
pub const MAX_FILES: usize = 64;

/// The most blob bytes, both sides of every file, [`comment_only`] reads; each file past it
/// reads as logic.
pub const MAX_BYTES: u64 = 8 << 20;

/// S9: of the changes from `from` to `to` (two commits or two trees), the paths `covers` names
/// that changed only in comments no tool reads, and whether a path `covers` names changed in
/// logic. A path counts only as a modified regular file with one mode on both sides, in a
/// language the lexer models, within [`MAX_FILES`] and [`MAX_BYTES`]. An add, a delete, a mode
/// or type change, a symlink, a gitlink, a blob that cannot be read and a path that is not UTF-8
/// (which `covers` cannot judge) read as logic. One `diff-tree`, one `cat-file --batch-check`
/// and one `cat-file --batch`.
///
/// # Errors
///
/// A git fault, or a `diff-tree` answer this cannot read.
pub fn comment_only(
    git: &Git,
    (from, to): (&str, &str),
    covers: &dyn Fn(&str) -> bool,
) -> Result<(BTreeSet<String>, bool), String> {
    let out = git
        .run_bytes(
            &["diff-tree", "-r", "-z", "--no-renames", from, to],
            &[],
            None,
        )
        .map_err(|error| error.message())?;
    let (candidates, mut logic) = covered_candidates(&out, covers)?;
    if candidates.is_empty() {
        return Ok((BTreeSet::new(), logic));
    }
    let mut input = String::new();
    for (_, old, new) in &candidates {
        input.push_str(old);
        input.push('\n');
        input.push_str(new);
        input.push('\n');
    }
    let sizes = git
        .run_with(
            &["cat-file", "--batch-check=%(objectsize)"],
            &[],
            Some(input.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let sizes: Vec<Option<u64>> = sizes.lines().map(|line| line.parse().ok()).collect();
    let mut read = Vec::new();
    let mut total: u64 = 0;
    for (at, candidate) in candidates.into_iter().enumerate() {
        let size = sizes
            .get(2 * at)
            .copied()
            .flatten()
            .zip(sizes.get(2 * at + 1).copied().flatten())
            .map(|(old, new)| old + new);
        match size {
            Some(size) if total + size <= MAX_BYTES => {
                total += size;
                read.push(candidate);
            }
            _ => logic = true,
        }
    }
    let names: Vec<String> = read
        .iter()
        .flat_map(|(_, old, new)| [old.clone(), new.clone()])
        .collect();
    let blobs = git.objects(&names).map_err(|error| error.message())?;
    let mut only = BTreeSet::new();
    for (at, (path, _, _)) in read.into_iter().enumerate() {
        match (blobs.get(2 * at), blobs.get(2 * at + 1)) {
            (Some(Some(old)), Some(Some(new))) if same_logic(&path, old, new) => {
                only.insert(path);
            }
            _ => logic = true,
        }
    }
    Ok((only, logic))
}

/// A covered path that may be comment-only, with its old and new blob ids.
type Candidate = (String, String, String);

/// The covered paths of a `diff-tree -r -z` raw answer that may be comment-only, and whether a
/// covered path is logic by its record alone.
fn covered_candidates(
    out: &[u8],
    covers: &dyn Fn(&str) -> bool,
) -> Result<(Vec<Candidate>, bool), String> {
    let mut candidates = Vec::new();
    let mut logic = false;
    let mut fields = out.split(|&byte| byte == 0);
    while let Some(meta) = fields.next() {
        if meta.is_empty() {
            continue;
        }
        let path = fields
            .next()
            .ok_or_else(|| "diff-tree gave a record with no path".to_owned())?;
        let Ok(path) = std::str::from_utf8(path) else {
            logic = true;
            continue;
        };
        if !covers(path) {
            continue;
        }
        match raw_blobs(meta) {
            Some((old, new)) if Lang::of(path).is_some() && candidates.len() < MAX_FILES => {
                candidates.push((path.to_owned(), old, new));
            }
            _ => logic = true,
        }
    }
    Ok((candidates, logic))
}

/// The old and new blob ids of one raw `diff-tree` record (`:<mode> <mode> <id> <id> <status>`)
/// when it is a modified regular file with one mode on both sides; else `None`.
fn raw_blobs(meta: &[u8]) -> Option<(String, String)> {
    let meta = std::str::from_utf8(meta).ok()?.strip_prefix(':')?;
    let mut words = meta.split(' ');
    let (old_mode, new_mode, old, new, status) = (
        words.next()?,
        words.next()?,
        words.next()?,
        words.next()?,
        words.next()?,
    );
    let regular = matches!(old_mode, "100644" | "100755");
    (words.next().is_none() && status == "M" && regular && old_mode == new_mode)
        .then(|| (old.to_owned(), new.to_owned()))
}

/// The comment-blind form of `bytes`, or `None` when the lexer cannot read them to their end.
#[must_use]
pub fn blind(lang: Lang, bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))?;
    let parts = parts(lang, text)?;
    Some(fold(lang, text, &parts))
}

/// The spans of `text` in order, which cover it whole, or `None` on a construct the lexer does not
/// model.
#[must_use]
pub fn parts(lang: Lang, text: &str) -> Option<Vec<(Range<usize>, Part)>> {
    let mut lexer = Lexer {
        text,
        bytes: text.as_bytes(),
        at: 0,
        code_from: 0,
        out: Vec::new(),
    };
    match lang {
        Lang::Rust => lexer.rust()?,
        Lang::Python => lexer.python()?,
        Lang::Toml => lexer.toml()?,
    }
    lexer.flush_code(text.len());
    Some(lexer.out)
}

/// Every delimiter the lexer reads is ASCII, and no byte of a longer UTF-8 char is, so it steps by
/// byte and each span starts and ends on a char.
struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    /// The byte the lexer reads next.
    at: usize,
    /// Where the open code span starts.
    code_from: usize,
    out: Vec<(Range<usize>, Part)>,
}

impl Lexer<'_> {
    fn flush_code(&mut self, end: usize) {
        if end > self.code_from {
            self.out.push((self.code_from..end, Part::Code));
        }
    }

    /// Records `start..end` as `part`, after the code before it.
    fn span(&mut self, start: usize, end: usize, part: Part) {
        self.flush_code(start);
        self.out.push((start..end, part));
        self.at = end;
        self.code_from = end;
    }

    /// Whether an identifier char comes just before the byte at `self.at`, an ASCII one.
    fn ident_before(&self) -> bool {
        self.text[..self.at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    }

    fn rust(&mut self) -> Option<()> {
        while let Some(&byte) = self.bytes.get(self.at) {
            let start = self.at;
            let next = self.bytes.get(start + 1).copied();
            match (byte, next) {
                (b'/', Some(b'/')) => {
                    let end = line_end(self.bytes, start);
                    let doc = matches!(self.bytes.get(start + 2), Some(b'/' | b'!'));
                    self.span(start, end, if doc { Part::Kept } else { Part::Line });
                }
                (b'/', Some(b'*')) => {
                    let end = rust_block_end(self.bytes, start)?;
                    let third = self.bytes.get(start + 2).copied();
                    let doc = third == Some(b'!') || (third == Some(b'*') && end != start + 4);
                    self.span(start, end, if doc { Part::Kept } else { Part::Block });
                }
                (b'"', _) => {
                    let end = escaped_end(self.bytes, start + 1, b'"')?;
                    self.span(start, end, Part::Kept);
                }
                (b'\'', _) => self.rust_quote()?,
                (b'r' | b'b' | b'c', _) if !self.ident_before() => {
                    match rust_raw_open(self.bytes, start) {
                        Some((from, hashes)) => {
                            let end = rust_raw_end(self.bytes, from, hashes)?;
                            self.span(start, end, Part::Kept);
                        }
                        None => self.at += 1,
                    }
                }
                _ => self.at += 1,
            }
        }
        Some(())
    }

    /// At a `'`: a char literal (kept) or a lifetime or label (code).
    fn rust_quote(&mut self) -> Option<()> {
        let start = self.at;
        let rest = &self.text[start + 1..];
        let mut chars = rest.chars();
        match chars.next() {
            Some('\\') => {
                // '\n', '\'', '\u{1F600}': the char after the backslash, then the close within 8
                // bytes.
                let after = 1 + chars.next()?.len_utf8();
                let close = rest[after..].find('\'').filter(|&close| close <= 8)?;
                self.span(start, start + 1 + after + close + 1, Part::Kept);
            }
            Some(c) if chars.next() == Some('\'') => {
                self.span(start, start + 1 + c.len_utf8() + 1, Part::Kept);
            }
            _ => self.at += 1,
        }
        Some(())
    }

    fn python(&mut self) -> Option<()> {
        let head = line_end(self.bytes, line_end(self.bytes, 0) + 1);
        while let Some(&byte) = self.bytes.get(self.at) {
            let start = self.at;
            match byte {
                b'#' => {
                    let end = line_end(self.bytes, start);
                    let part = if python_kept(&self.text[start..end], start, head) {
                        Part::Kept
                    } else {
                        Part::Line
                    };
                    self.span(start, end, part);
                }
                b'\'' | b'"' => {
                    let end = python_string_end(self.bytes, start, false)?;
                    self.span(start, end, Part::Kept);
                }
                b'a'..=b'z' | b'A'..=b'Z' if !self.ident_before() => {
                    match python_prefix(self.bytes, start) {
                        Some((quote, fields)) => {
                            let end = python_string_end(self.bytes, quote, fields)?;
                            self.span(start, end, Part::Kept);
                        }
                        None => self.at += 1,
                    }
                }
                _ => self.at += 1,
            }
        }
        Some(())
    }

    fn toml(&mut self) -> Option<()> {
        while let Some(&byte) = self.bytes.get(self.at) {
            let start = self.at;
            match byte {
                b'#' => self.span(start, line_end(self.bytes, start), Part::Line),
                b'"' | b'\'' => {
                    let end = toml_string_end(self.bytes, start)?;
                    self.span(start, end, Part::Kept);
                }
                _ => self.at += 1,
            }
        }
        Some(())
    }
}

/// The index of the newline at or after `from`, or the end.
fn line_end(bytes: &[u8], from: usize) -> usize {
    bytes
        .get(from..)
        .and_then(|rest| rest.iter().position(|&byte| byte == b'\n'))
        .map_or(bytes.len(), |offset| from + offset)
}

/// The end of a string that a backslash escapes in, from `from` (after its open quote) to just
/// after `quote`, or `None` when it is open at the end.
fn escaped_end(bytes: &[u8], from: usize, quote: u8) -> Option<usize> {
    let mut at = from;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'\\' => at += 2,
            _ if byte == quote => return Some(at + 1),
            _ => at += 1,
        }
    }
    None
}

/// The end of a Rust block comment at `start`, which nests, or `None` when it is open at the end.
fn rust_block_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = start;
    while at + 1 < bytes.len() {
        match (bytes[at], bytes[at + 1]) {
            (b'/', b'*') => {
                depth += 1;
                at += 2;
            }
            (b'*', b'/') => {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => at += 1,
        }
    }
    None
}

/// At `start`, the open of a raw string `r#"` (also `br` and `cr`, with any count of `#`): the
/// index after its quote and its count of `#`, or `None` when no raw string starts there (`r#type`
/// is a raw identifier).
fn rust_raw_open(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut at = start;
    if matches!(bytes[at], b'b' | b'c') {
        at += 1;
    }
    if bytes.get(at) != Some(&b'r') {
        return None;
    }
    at += 1;
    let hashes = bytes[at..].iter().take_while(|&&byte| byte == b'#').count();
    at += hashes;
    (bytes.get(at) == Some(&b'"')).then_some((at + 1, hashes))
}

/// The end of a raw string whose content starts at `from`, closed by a quote and `hashes` of `#`,
/// or `None` when it is open at the end.
fn rust_raw_end(bytes: &[u8], from: usize, hashes: usize) -> Option<usize> {
    let close: Vec<u8> = std::iter::once(b'"')
        .chain(std::iter::repeat_n(b'#', hashes))
        .collect();
    let offset = bytes[from..]
        .windows(close.len())
        .position(|window| window == close.as_slice())?;
    Some(from + offset + close.len())
}

/// Whether a Python comment is one a tool reads: a shebang, a coding line (line 1 or 2, PEP 263) or
/// a directive. `head` is the end of line 2.
fn python_kept(comment: &str, start: usize, head: usize) -> bool {
    let lower = comment.to_ascii_lowercase();
    (start == 0 && comment.starts_with("#!"))
        || (start < head && lower.contains("coding"))
        || PYTHON_DIRECTIVES.iter().any(|word| lower.contains(word))
}

/// At `start`, a Python string prefix (r, u, b, f, t and their pairs, in any case) just before a
/// quote: the quote's index, and whether the string has fields (f and t).
fn python_prefix(bytes: &[u8], start: usize) -> Option<(usize, bool)> {
    let len = bytes[start..]
        .iter()
        .take(3)
        .take_while(|&&byte| byte.is_ascii_alphabetic())
        .count();
    let quote = start + len;
    if len > 2 || !matches!(bytes.get(quote), Some(b'\'' | b'"')) {
        return None;
    }
    let prefix = bytes[start..quote].to_ascii_lowercase();
    let known = matches!(
        prefix.as_slice(),
        b"r" | b"u" | b"b" | b"f" | b"t" | b"br" | b"rb" | b"fr" | b"rf" | b"tr" | b"rt"
    );
    known.then(|| (quote, prefix.iter().any(|byte| matches!(byte, b'f' | b't'))))
}

/// The end of a Python string whose open quote is at `open`, or `None` when it is open at the end,
/// a one-quote string meets a newline, or a field holds a construct the lexer does not model. A
/// backslash keeps the next byte in the string, in a raw string too.
fn python_string_end(bytes: &[u8], open: usize, fields: bool) -> Option<usize> {
    let quote = bytes[open];
    let triple = [quote; 3];
    let long = bytes.get(open..open + 3) == Some(&triple[..]);
    let width = if long { 3 } else { 1 };
    let mut at = open + width;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'\\' => at += 2,
            b'\n' if !long => return None,
            _ if byte == quote && (!long || bytes.get(at..at + 3) == Some(&triple[..])) => {
                return Some(at + width);
            }
            b'{' if fields => {
                at = if bytes.get(at + 1) == Some(&b'{') {
                    at + 2
                } else {
                    field_end(bytes, at)?
                };
            }
            _ => at += 1,
        }
    }
    None
}

/// The end of an f-string field at `open` (its `{`), which nests, or `None` when it holds a quote,
/// a `#`, a newline or a backslash (PEP 701 lets each in; v1 does not model them).
fn field_end(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, &byte) in bytes[open..].iter().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + offset + 1);
                }
            }
            b'\'' | b'"' | b'#' | b'\n' | b'\\' => return None,
            _ => {}
        }
    }
    None
}

/// The end of a TOML string at `start`: basic (a backslash escapes) or literal, on one line or
/// long. A long string's close may carry one or two more quotes, which are its content.
fn toml_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let quote = bytes[start];
    let escapes = quote == b'"';
    let triple = [quote; 3];
    let long = bytes.get(start..start + 3) == Some(&triple[..]);
    let mut at = start + if long { 3 } else { 1 };
    while let Some(&byte) = bytes.get(at) {
        let run = bytes[at..]
            .iter()
            .take_while(|&&next| next == quote)
            .count();
        match byte {
            b'\\' if escapes => at += 2,
            b'\n' if !long => return None,
            _ if byte == quote && !long => return Some(at + 1),
            _ if byte == quote && run >= 3 => return (run <= 5).then_some(at + run),
            _ if byte == quote => at += run,
            _ => at += 1,
        }
    }
    None
}

/// The form of `text` from its spans.
fn fold(lang: Lang, text: &str, parts: &[(Range<usize>, Part)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut line = Line {
        indent: lang == Lang::Python,
        ..Line::default()
    };
    for (range, part) in parts {
        let piece = &text[range.clone()];
        match part {
            Part::Line => {}
            Part::Block => line.code(' ', &mut out),
            Part::Kept => {
                for c in piece.chars() {
                    line.put(c);
                }
            }
            Part::Code => {
                for c in piece.chars() {
                    line.code(c, &mut out);
                }
            }
        }
    }
    line.end(&mut out);
    out
}

/// One line of the form while it is read.
#[derive(Default)]
struct Line {
    /// Whether the line keeps its indent.
    indent: bool,
    /// The line so far.
    text: String,
    /// The code spaces read since the last char put.
    gap: String,
    /// Whether the line holds a char that is not a code space.
    open: bool,
}

impl Line {
    fn code(&mut self, c: char, out: &mut String) {
        match c {
            '\n' => self.end(out),
            ' ' | '\t' | '\r' | '\x0c' => self.gap.push(c),
            _ => self.put(c),
        }
    }

    fn put(&mut self, c: char) {
        if self.open {
            if !self.gap.is_empty() {
                self.text.push(' ');
            }
        } else {
            if self.indent {
                self.text.push_str(&self.gap);
            }
            self.open = true;
        }
        self.gap.clear();
        self.text.push(c);
    }

    /// Writes the line, unless it holds only spaces. A space after a backslash at the end stays:
    /// Python reads a backslash and a newline as one line, and a backslash and a space as an error.
    fn end(&mut self, out: &mut String) {
        if self.open {
            out.push_str(&self.text);
            if self.text.ends_with('\\') {
                out.push_str(&self.gap);
            }
            out.push('\n');
        }
        self.text.clear();
        self.gap.clear();
        self.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::{Lang, Part, blind, parts, raw_blobs, same_logic};

    /// (old, new, whether the logic is the same) for one file of each language.
    type Cases = [(&'static str, &'static str, bool)];

    fn judge(path: &str, cases: &Cases) {
        for (old, new, want) in cases {
            assert_eq!(
                same_logic(path, old.as_bytes(), new.as_bytes()),
                *want,
                "{path}: {old:?} -> {new:?}"
            );
        }
    }

    const RUST: [(&str, &str, bool); 24] = [
        ("fn f() {}\n// note\n", "fn f() {}\n// another note\n", true),
        ("fn f() {}\n", "// new\nfn f() {}\n", true),
        // A char literal that holds a quote opens no string.
        (r#"let c = '"'; // x"#, r#"let c = '"'; // y"#, true),
        (r##"let s = r#"// x"#;"##, r##"let s = r#"// y"#;"##, false),
        ("a(); /* x /* y */ z */ b();\n", "a(); b();\n", true),
        // A block comment open at the end: the lexer bails, so it is logic.
        ("a(); /* x /* y */ b();\n", "a(); b();\n", false),
        // A block comment is one space: a/**/b never reads as ab.
        ("a/**/b", "ab", false),
        ("a/* c */b", "a b", true),
        ("/// one\nfn f() {}\n", "/// two\nfn f() {}\n", false),
        ("//! one\n", "//! two\n", false),
        ("/** one */\nfn f() {}\n", "/** two */\nfn f() {}\n", false),
        ("/*! one */\n", "/*! two */\n", false),
        ("let x = 1; // a\n", "let x = 2; // a\n", false),
        (
            "fn f<'a>(x: &'a str) -> &'a str { x } // a\n",
            "fn f<'a>(x: &'a str) -> &'a str { x } // b\n",
            true,
        ),
        (r#"let s = "/* not */";"#, r#"let s = "";"#, false),
        (r#"let s = "a\" // b";"#, r#"let s = "a\" // c";"#, false),
        (
            "let s = \"x\n// y\n\";\n",
            "let s = \"x\n// z\n\";\n",
            false,
        ),
        ("let s = \"a  b\";\n", "let s = \"a b\";\n", false),
        ("    a();\n", "a();\n", true),
        ("a  =  b;   \n\n\n", "a = b;\n", true),
        // Spaces fold to one; they never vanish.
        ("a = b;\n", "a=b;\n", false),
        (r"let q = b'\''; // a", r"let q = b'\''; // b", true),
        (
            r"let c = '\u{1F600}'; // a",
            r"let c = '\u{1F600}'; // b",
            true,
        ),
        ("let r#type = 1; // a\n", "let r#type = 1; // b\n", true),
    ];

    const PYTHON: [(&str, &str, bool); 22] = [
        ("x = 1  # a\n", "x = 1  # b\n", true),
        ("x = 1  # a\n", "x = 2  # a\n", false),
        ("s = \"# not\"\n", "s = \"# no\"\n", false),
        (
            "s = \"\"\"\n# not a comment\n\"\"\"\n",
            "s = \"\"\"\n# changed\n\"\"\"\n",
            false,
        ),
        // Python reads the indent.
        ("if a:\n    b()\n", "if a:\n  b()\n", false),
        // Spaces at the end of a line inside a long string are its content.
        ("s = \"\"\"a  \nb\"\"\"\n", "s = \"\"\"a\nb\"\"\"\n", false),
        (
            "def f():\n    \"\"\"One.\"\"\"\n",
            "def f():\n    \"\"\"Two.\"\"\"\n",
            false,
        ),
        ("import os  # noqa: F401\n", "import os  # F401\n", false),
        ("x = f()  # type: int\n", "x = f()  # int\n", false),
        (
            "if a:  # pragma: no cover\n    b()\n",
            "if a:\n    b()\n",
            false,
        ),
        (
            "#!/usr/bin/env python3\nx = 1\n",
            "#!/usr/bin/python3\nx = 1\n",
            false,
        ),
        (
            "# -*- coding: utf-8 -*-\nx = 1\n",
            "# -*- coding: latin-1 -*-\nx = 1\n",
            false,
        ),
        // A field that holds a quote or a # is not modelled: the lexer bails.
        (
            "x = f\"{a['#']}\"  # c\n",
            "x = f\"{a['#']}\"  # d\n",
            false,
        ),
        ("x = f\"{a} # x\"  # c\n", "x = f\"{a} # x\"  # d\n", true),
        ("a = 1\n\nb = 2\n", "a = 1\nb = 2\n", true),
        ("x = 1 + \\\n    2  # c\n", "x = 1 + \\\n    2  # d\n", true),
        ("x = 1 + \\ \n    2\n", "x = 1 + \\\n    2\n", false),
        // In a raw string a backslash still keeps the quote after it.
        (r##"s = r"\"# x"  # c"##, r##"s = r"\"# x"  # d"##, true),
        ("s = \"abc\n", "s = \"abd\n", false),
        (
            "def f():\n    # a\n    return 1\n",
            "def f():\n    return 1\n",
            true,
        ),
        ("x = rb'#'  # a\n", "x = rb'#'  # b\n", true),
        ("x = F'{a}'  # a\n", "x = F'{a}'  # b\n", true),
    ];

    const TOML: [(&str, &str, bool); 8] = [
        ("a = 1 # x\n", "a = 1 # y\n", true),
        ("a = \"# x\"\n", "a = \"# y\"\n", false),
        ("a = '''\n# x\n'''\n", "a = '''\n# y\n'''\n", false),
        // A long string's close may carry two more quotes: five in a row close it.
        (
            "a = \"\"\"x\"\"\"\"\" # c\n",
            "a = \"\"\"x\"\"\"\"\" # d\n",
            true,
        ),
        // Six in a row is no TOML: the lexer bails, even on equal bytes.
        (
            "a = \"\"\"x\"\"\"\"\"\"\n",
            "a = \"\"\"x\"\"\"\"\"\"\n",
            false,
        ),
        ("a = 1\n", "a = 2\n", false),
        ("[t]\n# c\nk = 'v' # d\n", "[t]\nk = 'v'\n", true),
        ("a = \"x\\\"# y\"\n", "a = \"x\\\"# z\"\n", false),
    ];

    #[test]
    fn a_rust_comment_changes_no_logic_and_a_string_or_doc_comment_does() {
        judge("src/a.rs", &RUST);
    }

    #[test]
    fn a_python_comment_changes_no_logic_and_a_directive_indent_or_string_does() {
        judge("tools/a.py", &PYTHON);
    }

    #[test]
    fn a_toml_comment_changes_no_logic_and_a_string_does() {
        judge("Cargo.toml", &TOML);
    }

    #[test]
    fn a_file_the_lexer_does_not_model_is_logic() {
        for path in ["README.md", "a.RS", "x.rs/y", "Makefile"] {
            assert!(!same_logic(path, b"a\n", b"a\n"), "{path}");
        }
        assert!(!same_logic("a.rs", &[0xff], &[0xff]));
        assert!(!same_logic("a.rs", b"a\0", b"a\0"));
        assert_eq!(Lang::of("a/b.pyi"), Some(Lang::Python));
        assert_eq!(Lang::of("dir.rs/a.toml"), Some(Lang::Toml));
    }

    /// S9: only a modified regular file with one mode on both sides may be comment-only.
    #[test]
    fn a_raw_record_names_blobs_only_for_a_modified_regular_file() {
        let (a, b) = (
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        );
        let record = |old: &str, new: &str, status: &str| format!(":{old} {new} {a} {b} {status}");
        let ids = Some((a.to_owned(), b.to_owned()));
        assert_eq!(raw_blobs(record("100644", "100644", "M").as_bytes()), ids);
        assert_eq!(raw_blobs(record("100755", "100755", "M").as_bytes()), ids);
        assert_eq!(raw_blobs(record("100644", "100755", "M").as_bytes()), None);
        assert_eq!(raw_blobs(record("120000", "120000", "M").as_bytes()), None);
        assert_eq!(raw_blobs(record("160000", "160000", "M").as_bytes()), None);
        assert_eq!(raw_blobs(record("100644", "120000", "T").as_bytes()), None);
        assert_eq!(raw_blobs(record("000000", "100644", "A").as_bytes()), None);
        assert_eq!(raw_blobs(record("100644", "000000", "D").as_bytes()), None);
        assert_eq!(
            raw_blobs(format!("100644 100644 {a} {b} M").as_bytes()),
            None
        );
        assert_eq!(
            raw_blobs(format!(":100644 100644 {a} {b} M x").as_bytes()),
            None
        );
    }

    #[test]
    fn the_form_folds_spaces_in_code_and_keeps_a_python_indent() {
        let rust = blind(Lang::Rust, b"a /* x */ b  // c\n\n  d();\n").unwrap();
        assert_eq!(rust, "a b\nd();\n");
        let python = blind(Lang::Python, b"if a:\n    b()  # c\n\n").unwrap();
        assert_eq!(python, "if a:\n    b()\n");
    }

    const SAMPLE_RS: &str = r##"//! Kept.
use std::fmt; // a note
/// Kept too.
fn f<'a>(x: &'a str) -> char {
    let s = r#"// in a raw string"#; /* a /* nested */ block */
    let c = '"';
    if x.is_empty() { 'x' } else { c } // end
}
"##;

    const SAMPLE_PY: &str = r#"#!/usr/bin/env python3
import os  # noqa: F401
def f(a):
    """A docstring # not a comment."""
    s = f"{a} # literal"  # a note
    return s + 'x'  # b
"#;

    const SAMPLE_TOML: &str = r#"[t] # a
k = "v # in a string" # b
m = '''
# kept
'''
"#;

    const SAMPLES: [(&str, Lang, &str); 3] = [
        ("a.rs", Lang::Rust, SAMPLE_RS),
        ("a.py", Lang::Python, SAMPLE_PY),
        ("a.toml", Lang::Toml, SAMPLE_TOML),
    ];

    /// Every code position of each sample: one token inserted there changes the form. A position
    /// inside a dropped comment is skipped, and so is the end of a line comment: a token there
    /// joins the comment.
    #[test]
    fn a_token_inserted_in_code_or_a_string_changes_the_form() {
        for (path, lang, sample) in SAMPLES {
            let spans = parts(lang, sample).unwrap();
            let dropped = |at: usize| {
                spans.iter().any(|(range, part)| match part {
                    Part::Line => range.start < at && at <= range.end,
                    Part::Block => range.start < at && at < range.end,
                    Part::Code | Part::Kept => false,
                })
            };
            for at in (0..=sample.len()).filter(|&at| !dropped(at)) {
                let new = format!("{}Z{}", &sample[..at], &sample[at..]);
                assert!(
                    !same_logic(path, sample.as_bytes(), new.as_bytes()),
                    "{path}: a Z at byte {at} read as a comment"
                );
            }
        }
    }

    #[test]
    fn each_sample_without_its_dropped_comments_has_the_same_logic() {
        for (path, lang, sample) in SAMPLES {
            let spans = parts(lang, sample).unwrap();
            let bare: String = spans
                .iter()
                .filter(|(_, part)| *part != Part::Line)
                .map(|(range, part)| {
                    if *part == Part::Block {
                        " "
                    } else {
                        &sample[range.clone()]
                    }
                })
                .collect();
            assert_ne!(bare, sample, "{path}: the sample holds a dropped comment");
            assert!(
                same_logic(path, sample.as_bytes(), bare.as_bytes()),
                "{path}"
            );
        }
    }
}
