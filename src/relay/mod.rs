//! G1073 (BACKLOG 505): the relay. A machine whose store names an origin that does not answer
//! writes its push to the origin's hosted remote as a request under [`names::RELAY`]; the
//! origin's serve applies the request to itself as one atomic push and answers it under
//! [`names::RELAY_DONE`], so the origin stays the one authority while the machine cannot reach
//! it. A serve says that it applies requests by [`names::RELAY_SERVED`] on its hosted remote,
//! and only while [`RELAY_KEY`] is not `false`.
//!
//! A request is a commit of the empty tree whose parents are the new commits it writes, so a
//! push of it carries their objects, and whose message is a [`Request`]; its id is the commit's
//! id. An answer is a commit of the empty tree whose first parent is its request and whose message
//! is an [`Answer`]. The origin itself takes no push of a relay name or a mark from anyone but its
//! own serve: [`judge_names`] refuses each one but an answer to a request the origin holds.

use std::path::Path;

use serde_json::{Value, json};

use crate::git::Git;
use crate::hook::is_zero;
use crate::names;

pub mod client;

/// The config key that turns the relay off on an origin: `false`. Any other value, or none,
/// leaves it on.
pub const RELAY_KEY: &str = "bay.relay";
/// The schema of a request's message ([`Request`]).
pub const REQUEST_SCHEMA: &str = "bay.relay/1";
/// The schema of an answer's message ([`Answer`]).
pub const ANSWER_SCHEMA: &str = "bay.relay-answer/1";
/// The config key for how long, in seconds, an origin keeps an answer whose request is gone: a
/// day and an hour unless set (G1129).
pub const KEEP_KEY: &str = "bay.relayKeepS";

/// Whether the serve of the origin at `git` applies relay requests ([`RELAY_KEY`]).
#[must_use]
pub fn on(git: &Git) -> bool {
    !matches!(git.config_get(RELAY_KEY), Ok(Some(value)) if value.trim() == "false")
}

/// One write a request asks for: `name` to `new`, empty to delete it. `old` is the lease the
/// machine pushed with: `Some` takes the write only while `name` holds that value, empty for no
/// ref; `None` takes it whatever `name` holds, as a fast-forward unless `force`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Write {
    pub name: String,
    pub old: Option<String>,
    pub new: String,
    pub force: bool,
}

/// The writes a machine asks its origin to make, all or none. `made` says which machine made
/// the request and when, `<machine> <unix ns>`, so no two requests share an id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub writes: Vec<Write>,
    pub made: String,
}

impl Request {
    /// The message of the request's commit.
    #[must_use]
    pub fn message(&self) -> String {
        let writes: Vec<Value> = self
            .writes
            .iter()
            .map(|write| {
                json!({
                    "name": write.name,
                    "old": write.old,
                    "new": write.new,
                    "force": write.force,
                })
            })
            .collect();
        json!({"schema": REQUEST_SCHEMA, "writes": writes, "made": self.made}).to_string()
    }

    /// The request a commit's `message` holds.
    ///
    /// # Errors
    ///
    /// The message is no request, or a write names a ref no client writes: a relay name, an
    /// origin's mark, or a name outside `refs/`.
    pub fn read(message: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(message.trim())
            .map_err(|error| format!("the request is no JSON: {error}"))?;
        if value["schema"] != REQUEST_SCHEMA {
            return Err(format!("the request's schema is not {REQUEST_SCHEMA}"));
        }
        let listed = value["writes"].as_array().map_or(&[][..], Vec::as_slice);
        let mut writes = Vec::with_capacity(listed.len());
        for write in listed {
            let (Some(name), Some(new)) = (write["name"].as_str(), write["new"].as_str()) else {
                return Err("a write lacks its name or new".to_owned());
            };
            let old = match write.get("old") {
                Some(Value::Null) => None,
                Some(Value::String(old)) => Some(old.clone()),
                _ => return Err(format!("the write of {name} lacks its lease")),
            };
            let Some(force) = write["force"].as_bool() else {
                return Err(format!(
                    "the write of {name} does not say whether it forces"
                ));
            };
            if !name.starts_with("refs/")
                || !ref_format(name)
                || names::relay_name(name)
                || name.starts_with(names::ORIGIN_MARKS)
            {
                return Err(format!("{name} is no ref a client writes"));
            }
            if !old
                .iter()
                .map(String::as_str)
                .chain([new])
                .all(|oid| oid.bytes().all(|byte| byte.is_ascii_hexdigit()))
            {
                return Err(format!("the write of {name} names no object id"));
            }
            writes.push(Write {
                name: name.to_owned(),
                old,
                new: new.to_owned(),
                force,
            });
        }
        if writes.is_empty() {
            return Err("the request lists no writes".to_owned());
        }
        let Some(made) = value["made"].as_str() else {
            return Err("the request does not say who made it".to_owned());
        };
        Ok(Self {
            writes,
            made: made.to_owned(),
        })
    }
}

/// The origin's answer to a request: whether it took the writes and, when it refused them, each
/// refused ref with Git's summary and what the origin's hook said, word for word.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub taken: bool,
    pub rejected: Vec<(String, String)>,
    pub said: Vec<String>,
}

impl Answer {
    /// The message of the answer's commit.
    #[must_use]
    pub fn message(&self) -> String {
        json!({
            "schema": ANSWER_SCHEMA,
            "taken": self.taken,
            "rejected": self.rejected,
            "said": self.said,
        })
        .to_string()
    }

    /// The answer a commit's `message` holds.
    ///
    /// # Errors
    ///
    /// The message is no answer.
    pub fn read(message: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(message.trim())
            .map_err(|error| format!("the answer is no JSON: {error}"))?;
        if value["schema"] != ANSWER_SCHEMA {
            return Err(format!("the answer's schema is not {ANSWER_SCHEMA}"));
        }
        let Some(taken) = value["taken"].as_bool() else {
            return Err("the answer does not say whether it was taken".to_owned());
        };
        let strings = |item: &Value| -> Option<Vec<String>> {
            item.as_array()?
                .iter()
                .map(|line| line.as_str().map(str::to_owned))
                .collect()
        };
        let rejected = value["rejected"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|pair| match strings(pair)?.as_slice() {
                [name, why] => Some((name.clone(), why.clone())),
                _ => None,
            })
            .collect();
        let said = strings(&value["said"]).unwrap_or_default();
        Ok(Self {
            taken,
            rejected,
            said,
        })
    }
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
    if !is_zero(old) || is_zero(new) {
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
#[must_use]
pub fn request_of(name: &str) -> Option<(String, &str)> {
    let rest = name.strip_prefix(names::RELAY_DONE)?;
    let (machine, id) = rest.rsplit_once('/')?;
    if machine.is_empty() || id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some((format!("{}{rest}", names::RELAY), id))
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

/// Whether git takes `name` as the name of a ref (`git check-ref-format`): a request that names
/// one it does not take could never be applied, so it is refused.
fn ref_format(name: &str) -> bool {
    !name.contains("..")
        && !name.contains("@{")
        && !name.contains("//")
        && !name.ends_with('/')
        && !name.ends_with('.')
        && !name
            .chars()
            .any(|c| c.is_ascii_control() || " ~^:?*[\\".contains(c))
        && name
            .split('/')
            .all(|part| !part.starts_with('.') && part.strip_suffix(".lock").is_none())
}

#[cfg(test)]
mod tests {
    use super::{Answer, Request, Write, request_of};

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
    fn a_request_reads_back_as_written() {
        let request = Request {
            writes: vec![
                Write {
                    name: "refs/bay/changes/abcd2345".to_owned(),
                    old: Some(String::new()),
                    new: "0123abcd".to_owned(),
                    force: false,
                },
                Write {
                    name: "refs/heads/topic".to_owned(),
                    old: Some("0123abcd".to_owned()),
                    new: String::new(),
                    force: false,
                },
                Write {
                    name: "refs/heads/main".to_owned(),
                    old: None,
                    new: "4567cdef".to_owned(),
                    force: true,
                },
            ],
            made: "laptop-a 1765000000000000000".to_owned(),
        };
        assert_eq!(Request::read(&request.message()), Ok(request));
    }

    #[test]
    fn a_request_that_writes_a_relay_name_a_mark_or_no_id_is_no_request() {
        for (name, new) in [
            ("refs/bay-relay-done/laptop-a/0123abcd", "0123abcd"),
            ("refs/bay-origin/relay", "0123abcd"),
            ("refs/bay-origin/stray/0123abcd", "0123abcd"),
            ("HEAD", "0123abcd"),
            ("refs/heads/topic", "not-an-id"),
            // A name git does not take could never be applied.
            ("refs/heads/a..b", "0123abcd"),
            ("refs/heads/a b", "0123abcd"),
            ("refs/heads/topic.lock", "0123abcd"),
            ("refs/heads/.hidden", "0123abcd"),
            ("refs/heads/topic/", "0123abcd"),
        ] {
            let request = Request {
                writes: vec![Write {
                    name: name.to_owned(),
                    old: None,
                    new: new.to_owned(),
                    force: false,
                }],
                made: "laptop-a 1".to_owned(),
            };
            assert!(Request::read(&request.message()).is_err(), "{name} {new}");
        }
        assert!(Request::read(r#"{"schema":"bay.relay/1","writes":[]}"#).is_err());
        // A write says its lease, null for none, and whether it forces.
        for write in [
            r#"{"name":"refs/heads/topic","new":"0123abcd","force":false}"#,
            r#"{"name":"refs/heads/topic","old":"","new":"0123abcd"}"#,
            r#"{"name":"refs/heads/topic","old":"","new":"0123abcd","force":"yes"}"#,
            r#"{"name":"refs/heads/topic","old":"not-an-id","new":"0123abcd","force":false}"#,
        ] {
            let message =
                format!(r#"{{"schema":"bay.relay/1","writes":[{write}],"made":"laptop-a 1"}}"#);
            assert!(Request::read(&message).is_err(), "{write}");
        }
        // A request says who made it.
        let unmade = r#"{"schema":"bay.relay/1","writes":[{"name":"refs/heads/topic","old":null,"new":"0123abcd","force":false}]}"#;
        assert!(Request::read(unmade).is_err());
        assert!(Request::read(&unmade.replace("]}", r#"],"made":"laptop-a 1"}"#)).is_ok());
        assert!(Request::read("a person's words").is_err());
    }

    #[test]
    fn an_answer_reads_back_as_written() {
        let answer = Answer {
            taken: false,
            rejected: vec![(
                "refs/bay/queue/07".to_owned(),
                "[rejected] (stale info)".to_owned(),
            )],
            said: vec!["bay: the change is not yours".to_owned()],
        };
        assert_eq!(Answer::read(&answer.message()), Ok(answer));
        let taken = Answer {
            taken: true,
            ..Answer::default()
        };
        assert_eq!(Answer::read(&taken.message()), Ok(taken));
    }
}
