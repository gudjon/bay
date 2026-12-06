//! G1073 (BACKLOG 505): the relay. A machine whose store names an origin that does not answer
//! writes its push to the origin's hosted remote as a request under [`names::RELAY`]; the
//! origin's serve applies the request to itself as one atomic push and answers it under
//! [`names::RELAY_DONE`], so the origin stays the one authority while the machine cannot reach
//! it. A serve says that it applies requests by [`names::RELAY_SERVED`] on its hosted remote,
//! and only while [`RELAY_KEY`] is not `false`.
//!
//! The origin itself takes no push of a relay name or a mark from anyone but its own serve:
//! [`judge_names`] refuses each one but an answer to a request the origin holds.

use std::path::Path;

use crate::git::Git;
use crate::names;

/// The config key that turns the relay off on an origin: `false`. Any other value, or none,
/// leaves it on.
pub const RELAY_KEY: &str = "bay.relay";

/// Whether the serve of the origin at `git` applies relay requests ([`RELAY_KEY`]).
#[must_use]
pub fn on(git: &Git) -> bool {
    !matches!(git.config_get(RELAY_KEY), Ok(Some(value)) if value.trim() == "false")
}

/// G1073 (BACKLOG 505 R4): judges the relay names and marks in the pre-receive `input` of the
/// host at `dir`. A host that is no origin takes them as any other name; an origin takes only
/// the create of an answer [`names::RELAY_DONE`]`<machine>/<id>` whose request
/// [`names::RELAY`]`<machine>/<id>` it holds at `<id>` and whose first parent is that request.
///
/// # Errors
///
/// The push writes a relay name or a mark the origin's own serve did not write, or Git or the
/// origin's config could not be read: the whole push is refused.
pub fn judge_names(git: &Git, dir: &Path, input: &str) -> Result<(), String> {
    let named: Vec<(&str, &str, &str)> = input
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let old = words.next()?;
            let new = words.next()?;
            let name = words.next()?;
            (names::relay_name(name) || name.starts_with(names::ORIGIN_MARKS))
                .then_some((old, new, name))
        })
        .collect();
    if named.is_empty() || crate::origin::upstream(git, dir)?.is_none() {
        return Ok(());
    }
    for (old, new, name) in named {
        judge_answer(git, old, new, name)?;
    }
    Ok(())
}

fn judge_answer(git: &Git, old: &str, new: &str, name: &str) -> Result<(), String> {
    let refused = |why: &str| {
        Err(format!(
            "bay origin: {name} is written only by the origin's own serve: {why}"
        ))
    };
    let Some((request, id)) = request_of(name) else {
        return refused("it is no answer of the relay");
    };
    if !zero(old) || zero(new) {
        return refused("an answer is only created");
    }
    if rev_parse(git, &request)?.as_deref() != Some(id) {
        return refused("the origin holds no such request");
    }
    if rev_parse(git, &format!("{new}^1"))?.as_deref() != Some(id) {
        return refused("the first parent of an answer is its request");
    }
    Ok(())
}

/// The request an answer `name` answers, and the request's id: `None` for a name that is no
/// answer [`names::RELAY_DONE`]`<machine>/<id>`.
fn request_of(name: &str) -> Option<(String, &str)> {
    let rest = name.strip_prefix(names::RELAY_DONE)?;
    let (machine, id) = rest.rsplit_once('/')?;
    if machine.is_empty() || id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some((format!("{}{rest}", names::RELAY), id))
}

/// Whether `oid` is the zero id Git names a missing ref by.
fn zero(oid: &str) -> bool {
    oid.bytes().all(|byte| byte == b'0')
}

/// The object `what` names, `None` when it names none.
fn rev_parse(git: &Git, what: &str) -> Result<Option<String>, String> {
    match git.run_status(&["rev-parse", "--verify", "--quiet", what]) {
        Ok((0, value, _)) => Ok(Some(value.trim().to_owned())),
        Ok((1, _, _)) => Ok(None),
        Ok((code, _, stderr)) => Err(format!(
            "bay origin: git rev-parse {what} exited {code}: {stderr}"
        )),
        Err(error) => Err(error.message()),
    }
}

#[cfg(test)]
mod tests {
    use super::{request_of, zero};

    #[test]
    fn an_answer_names_its_request() {
        let id = "0123456789abcdef0123456789abcdef01234567";
        let answer = format!("refs/bay-relay-done/laptop-a/{id}");
        assert_eq!(
            request_of(&answer),
            Some((format!("refs/bay-relay/laptop-a/{id}"), id))
        );
    }

    #[test]
    fn a_name_that_is_no_answer_names_no_request() {
        for name in [
            "refs/bay-relay/laptop-a/0123abcd",
            "refs/bay-relay-done/0123abcd",
            "refs/bay-relay-done/laptop-a/",
            "refs/bay-relay-done/laptop-a/not-an-id",
            "refs/bay-relay-seen/laptop-a/0123abcd",
            "refs/heads/main",
        ] {
            assert_eq!(request_of(name), None, "{name}");
        }
    }

    #[test]
    fn only_the_zero_id_names_a_missing_ref() {
        assert!(zero("0000000000000000000000000000000000000000"));
        assert!(!zero("0000000000000000000000000000000000000001"));
    }
}
