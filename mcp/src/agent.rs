//! The agent tools: Managed Agents sessions started, watched, read and
//! continued by running the `ask-claude` binary, the one implementation of
//! those API calls. This module is what the server decides before it runs
//! anything (is this a session id, is this budget allowed) and how it runs
//! it; the tools themselves are in main.rs.
//!
//! Everything that reaches the binary's command line from a call is either
//! checked here or placed after `--`, and the command is an argv array,
//! never a shell string. The key and the agent ids are the server's own
//! environment, inherited by the child; a call cannot supply them.

use std::ffi::OsString;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

/// The most one `agent_start` may ask for when the server's environment
/// sets no ceiling: the binary's own default budget.
pub const DEFAULT_CEILING: u64 = 100;

/// The variable that sets the ceiling, in whole cents.
pub const CEILING_VAR: &str = "ASK_CLAUDE_MCP_MAX_BUDGET";

/// A whole session id, or why not. A prefix is the terminal's convenience
/// and is refused: a call names exactly the session it means. The shape is
/// the binary's own (`sesn_` and letters, digits, `_` or `-`), so nothing
/// that passes can be read as one of its flags or as a path.
pub fn session(id: &str) -> Result<&str, String> {
    let ok = id.strip_prefix("sesn_").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    });
    if ok {
        Ok(id)
    } else {
        Err(format!(
            "session must be a whole session id (sesn_ and letters, digits, _ or -), got: {id:?}"
        ))
    }
}

/// The ceiling the server's environment sets, [`DEFAULT_CEILING`] when it
/// sets none. A value that is not whole cents is an error, not "no
/// ceiling": a typo must not lift the limit.
pub fn ceiling(set: Option<&str>) -> Result<u64, String> {
    match set {
        None => Ok(DEFAULT_CEILING),
        Some(value) => value
            .parse::<u64>()
            .ok()
            .filter(|_| value.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| format!("{CEILING_VAR} must be whole cents, got: {value:?}")),
    }
}

/// The budget a start may run with: at least 1 cent, since the binary reads
/// 0 as no cap at all, and at most the ceiling.
pub fn budget(cents: i64, ceiling: u64) -> Result<u64, String> {
    match u64::try_from(cents) {
        Ok(0) | Err(_) => Err(format!(
            "budget_cents must be at least 1 (0 would remove the cap), got: {cents}"
        )),
        Ok(cents) if cents > ceiling => Err(format!(
            "budget_cents {cents} is above this server's ceiling of {ceiling} cents ({CEILING_VAR})"
        )),
        Ok(cents) => Ok(cents),
    }
}

/// A prompt, or why not: an empty one would start a session with nothing to
/// do, or open the binary's chat on a stdin nobody writes to.
pub fn prompt(text: &str) -> Result<&str, String> {
    if text.is_empty() {
        Err("prompt is empty".into())
    } else {
        Ok(text)
    }
}

/// The binary the tools run: `ASK_CLAUDE_BIN`, or `ask-claude` on PATH.
pub fn binary(set: Option<OsString>) -> OsString {
    set.filter(|bin| !bin.is_empty())
        .unwrap_or_else(|| "ask-claude".into())
}

/// What a run of the binary printed, and whether it exited 0.
pub struct Ran {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Ran {
    /// Why a run failed, for the model to read: what the binary said on
    /// stderr, which is where it names an API error or a refusal.
    pub fn why(&self) -> String {
        let said = self.stderr.trim();
        if said.is_empty() {
            "ask-claude failed and said nothing".into()
        } else {
            said.to_string()
        }
    }
}

/// Run the binary with `args` and wait for it. Stdin is empty, so a tool
/// confirmation is denied and nothing waits on a terminal. `Err` is a
/// binary that could not be started.
pub fn run(bin: &OsString, args: &[&str]) -> Result<Ran, String> {
    let output = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", bin.to_string_lossy()))?;
    Ok(Ran {
        ok: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// The variable that names the repository every start mounts.
pub const REPO_VAR: &str = "ASK_CLAUDE_MCP_REPO";

/// `agent --detach --budget <cents> [--repo <repo>] -- <prompt>`. The
/// repository is the server's (`ASK_CLAUDE_MCP_REPO`), never a call's: the
/// skills in its root `.claude/skills` are instructions to the agent. An
/// empty one is none.
pub fn start_args<'a>(cents: &'a str, repo: Option<&'a str>, prompt: &'a str) -> Vec<&'a str> {
    let mut args = vec!["agent", "--detach", "--budget", cents];
    if let Some(repo) = repo.filter(|repo| !repo.is_empty()) {
        args.extend(["--repo", repo]);
    }
    args.extend(["--", prompt]);
    args
}

/// `agent resume <session> -- <prompt>`.
pub fn resume_args<'a>(session: &'a str, prompt: &'a str) -> [&'a str; 5] {
    ["agent", "resume", session, "--", prompt]
}

/// The row of `agent list` for one session: the list prints
/// `id  status  cost  title`, two spaces apart, newest first.
pub fn row(list: &str, session: &str) -> Option<Value> {
    list.lines().find_map(|line| {
        let mut fields = line.splitn(4, "  ");
        (fields.next()? == session).then(|| {
            json!({
                "session": session,
                "status": fields.next().unwrap_or_default(),
                "cost": fields.next().unwrap_or_default(),
                "title": fields.next().unwrap_or_default(),
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_id_is_whole_and_cannot_be_a_flag_or_a_path() {
        assert_eq!(session("sesn_FIXTURE01"), Ok("sesn_FIXTURE01"));
        for bad in [
            "",
            "sesn_",
            "FIXTURE01",
            "--force",
            "sesn_a b",
            "sesn_a/../b",
        ] {
            assert!(session(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_ceiling_is_the_environments_or_the_default_and_never_a_typo() {
        assert_eq!(ceiling(None), Ok(DEFAULT_CEILING));
        assert_eq!(ceiling(Some("250")), Ok(250));
        for bad in ["", "abc", "1.5", "-5", "+5"] {
            assert!(ceiling(Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_start_names_the_repository_before_the_prompt_or_not_at_all() {
        assert_eq!(
            start_args("50", Some("owner/name"), "--repo x"),
            [
                "agent",
                "--detach",
                "--budget",
                "50",
                "--repo",
                "owner/name",
                "--",
                "--repo x"
            ]
        );
        for none in [None, Some("")] {
            assert_eq!(
                start_args("50", none, "ping"),
                ["agent", "--detach", "--budget", "50", "--", "ping"]
            );
        }
    }

    #[test]
    fn a_budget_is_from_one_cent_to_the_ceiling() {
        assert_eq!(budget(1, 100), Ok(1));
        assert_eq!(budget(100, 100), Ok(100));
        for bad in [0, -1, 101] {
            assert!(budget(bad, 100).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_row_is_found_by_its_whole_id_and_keeps_a_title_with_spaces() {
        let list = "sesn_A1  idle  $0.00  first\nsesn_A  running  $1.25  a  wide  title\n";
        assert_eq!(
            row(list, "sesn_A"),
            Some(
                json!({"session": "sesn_A", "status": "running", "cost": "$1.25",
                        "title": "a  wide  title"})
            )
        );
        assert_eq!(row(list, "sesn_B"), None);
    }
}
